//! Reads YAML into a small tree, for winget's manifests. Until 2026-12-29 this was serde_yaml, which
//! nobody maintains any more and which runs a C library translated line by line (unsafe-libyaml);
//! saphyr-parser is maintained and has no unsafe code of its own.
//!
//! Scalars stay the text they are in the file: `PackageVersion: 1.10` is "1.10", where a number would
//! read "1.1". Nothing is guessed: a key that is there twice, an alias or a second document is an error
//! (winget's manifests have none of them).

use saphyr_parser::{Event, Parser, ScalarStyle};
use std::ops::Index;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Yaml {
    /// nothing after the colon, `null` or `~`; also what isn't there at all
    #[default]
    Null,
    Text(String),
    List(Vec<Yaml>),
    Map(Vec<(String, Yaml)>),
}

static NULL: Yaml = Yaml::Null;
/// A manifest is four levels deep; the limit keeps a broken file from filling the stack.
const DEPTH: usize = 64;

impl Yaml {
    pub fn parse(text: &str) -> Result<Yaml, String> {
        // what is open: a list, or a map with the key whose value comes next
        let mut open: Vec<(Yaml, Option<String>)> = vec![];
        let mut root = None;
        for e in Parser::new_from_str(text.strip_prefix('\u{feff}').unwrap_or(text)) {
            let (event, at) = e.map_err(|e| e.to_string())?;
            let line = at.start.line();
            let done = match event {
                Event::Scalar(s, style, _, tag) => {
                    let plain = style == ScalarStyle::Plain && tag.is_none();
                    if plain && matches!(&*s, "" | "~" | "null" | "Null" | "NULL") { Yaml::Null } else { Yaml::Text(s.into_owned()) }
                }
                Event::SequenceStart(..) | Event::MappingStart(..) if open.len() >= DEPTH => return Err(format!("line {line}: nested too deeply")),
                Event::SequenceStart(..) => {
                    open.push((Yaml::List(vec![]), None));
                    continue;
                }
                Event::MappingStart(..) => {
                    open.push((Yaml::Map(vec![]), None));
                    continue;
                }
                Event::SequenceEnd | Event::MappingEnd => match open.pop() {
                    Some((y, _)) => y,
                    None => return Err(format!("line {line}")),
                },
                Event::Alias(_) => return Err(format!("line {line}: alias")),
                Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentStart(_) | Event::DocumentEnd => continue,
            };
            match open.last_mut() {
                None if root.is_some() => return Err(format!("line {line}: a second document")),
                None => root = Some(done),
                Some((Yaml::List(l), _)) => l.push(done),
                Some((Yaml::Map(m), key)) => match key.take() {
                    Some(k) if m.iter().any(|(x, _)| *x == k) => return Err(format!("line {line}: {k} is there twice")),
                    Some(k) => m.push((k, done)),
                    None => match done {
                        Yaml::Text(k) => *key = Some(k),
                        Yaml::Null => *key = Some(String::new()),
                        _ => return Err(format!("line {line}: a key that isn't text")),
                    },
                },
                Some(_) => return Err(format!("line {line}")),
            }
        }
        Ok(root.unwrap_or_default())
    }

    /// The text of a scalar, "" for anything else.
    pub fn text(&self) -> &str {
        match self {
            Yaml::Text(s) => s,
            _ => "",
        }
    }

    pub fn items(&self) -> &[Yaml] {
        match self {
            Yaml::List(l) => l,
            _ => &[],
        }
    }

    pub fn is_null(&self) -> bool {
        *self == Yaml::Null
    }

    /// A whole number, decimal or 0x….
    pub fn int(&self) -> Option<i64> {
        let s = self.text();
        match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(h) => i64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    }
}

/// What a map has under `key`; `Null` when it isn't there or this is no map.
impl Index<&str> for Yaml {
    type Output = Yaml;
    fn index(&self, key: &str) -> &Yaml {
        match self {
            Yaml::Map(m) => m.iter().find(|(k, _)| k == key).map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest() {
        let y = Yaml::parse(
            "# Created with a tool\n# yaml-language-server: $schema=https://aka.ms/x.json\n\nPackageIdentifier: A.B\nPackageVersion: 1.10\nInstallerType: exe\nInstallerSwitches:\n  Silent: /S /D=\"C:\\a b\"\n  Custom: '/x ''y'''\nInstallerSuccessCodes:\n- 3010\n- -5\n- 0x10\nScope:\nInstallers:\n- Architecture: x64\n  InstallerUrl: https://a.example/x_1.10.exe?a=b#c # comment\n  InstallerSha256: 0012345678901234567890123456789012345678901234567890123456789E10\n- {Architecture: x86, NestedInstallerFiles: [{RelativeFilePath: a.exe}]}\nReleaseNotes: |-\n  one: two\n  - three\nManifestVersion: 1.10.0\n...\n",
        )
        .unwrap();
        assert_eq!(y["PackageVersion"].text(), "1.10");
        assert_eq!(y["InstallerSwitches"]["Silent"].text(), "/S /D=\"C:\\a b\"");
        assert_eq!(y["InstallerSwitches"]["Custom"].text(), "/x 'y'");
        assert_eq!(y["InstallerSuccessCodes"].items().iter().map(Yaml::int).collect::<Vec<_>>(), [Some(3010), Some(-5), Some(16)]);
        assert!(y["Scope"].is_null() && y["NotThere"]["Neither"].is_null() && y["PackageVersion"]["x"].is_null());
        let i = y["Installers"].items();
        assert_eq!(i[0]["InstallerUrl"].text(), "https://a.example/x_1.10.exe?a=b#c");
        assert_eq!(i[0]["InstallerSha256"].text().len(), 64);
        assert_eq!(i[1]["NestedInstallerFiles"].items()[0]["RelativeFilePath"].text(), "a.exe");
        assert_eq!(y["ReleaseNotes"].text(), "one: two\n- three");
        assert_eq!(y["ManifestVersion"].text(), "1.10.0");
    }

    #[test]
    fn nothing_is_guessed() {
        for bad in ["a: 1\na: 2\n", "a: &x 1\nb: *x\n", "a: 1\n---\nb: 2\n", "not: [yaml", "a: \"open", "? [k]\n: v\n", "a:\n  b: 1\n c: 2\n"] {
            assert!(Yaml::parse(bad).is_err(), "{bad:?} → {:?}", Yaml::parse(bad));
        }
        assert!(Yaml::parse(&"[".repeat(5000)).is_err());
        assert_eq!(Yaml::parse(""), Ok(Yaml::Null));
        // quoted: text, whatever it looks like
        let y = Yaml::parse("a: \"\"\nb: 'null'\nc: ~\nd: yes\n").unwrap();
        assert_eq!((&y["a"], y["b"].text(), y["c"].is_null(), y["d"].text()), (&Yaml::Text(String::new()), "null", true, "yes"));
        assert_eq!(Yaml::parse("\u{feff}a: b\r\nc: d\r\n").unwrap()["c"].text(), "d");
    }
}
