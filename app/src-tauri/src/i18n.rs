//! Translations. The source language is Simplified Chinese: user-visible text is written in Chinese in
//! the code and wrapped in `tr!("…")`, and that Chinese text is the lookup key into
//! `app/src/locales/<code>.json` (`{ "<Chinese>": "<translation>" }`). The frontend uses the same files
//! (through `get_translations`), so a string reads the same on both sides.
//!
//! Placeholders are named: `tr!("找到 {n} 个更新", n = list.len())`, or `tr!("保存失败：{e}", e)` to
//! use a variable of the same name. `{x:.1}` sets the number of decimals. In a translation,
//! `{n|update|updates}` picks a plural form by the language's rule (Russian has three forms).
//! `tk!("…")` only marks text for the extractor (it stays Chinese); translate it where it is shown
//! with `i18n::t(&s)`. Run `npm run i18n` in `app\` to list untranslated text.
//!
//! Lookup order: the chosen language, then English, then the Chinese source.

use serde::Serialize;
use std::collections::HashMap;
use std::fmt::{Display, Write as _};
use std::sync::{OnceLock, RwLock};

/// Translate a literal, with optional named placeholders. See the module docs.
macro_rules! tr {
    ($s:literal) => { $crate::i18n::t($s) };
    ($s:literal, $($k:ident $(= $v:expr)?),+ $(,)?) => {
        $crate::i18n::t_args($s, &[$((stringify!($k), &$crate::__tr_val!($k $(= $v)?) as &dyn ::std::fmt::Display)),+])
    };
}

/// Mark a literal for translation without translating it here (`i18n::t(&s)` where it is shown).
#[allow(unused_macros)]
macro_rules! tk {
    ($s:literal) => { $s };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __tr_val {
    ($k:ident) => { $k };
    ($k:ident = $v:expr) => { $v };
}

/// Languages offered in 设置, in display order: (code, native name, embedded translation file).
pub const LANGS: &[(&str, &str, &str)] = &[
    ("zh-CN", "简体中文", ""),
    ("zh-TW", "繁體中文", include_str!("../../src/locales/zh-TW.json")),
    ("en", "English", include_str!("../../src/locales/en.json")),
    ("ja", "日本語", include_str!("../../src/locales/ja.json")),
    ("ko", "한국어", include_str!("../../src/locales/ko.json")),
    ("de", "Deutsch", include_str!("../../src/locales/de.json")),
    ("fr", "Français", include_str!("../../src/locales/fr.json")),
    ("es", "Español", include_str!("../../src/locales/es.json")),
    ("pt-BR", "Português (Brasil)", include_str!("../../src/locales/pt-BR.json")),
    ("ru", "Русский", include_str!("../../src/locales/ru.json")),
];

pub const SOURCE: &str = "zh-CN";

static CURRENT: RwLock<&'static str> = RwLock::new(SOURCE);
static DICTS: OnceLock<HashMap<&'static str, HashMap<String, String>>> = OnceLock::new();

fn dicts() -> &'static HashMap<&'static str, HashMap<String, String>> {
    DICTS.get_or_init(|| {
        LANGS
            .iter()
            .filter(|(_, _, json)| !json.is_empty())
            .map(|(code, _, json)| {
                let mut m: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
                m.retain(|_, v| !v.is_empty());
                (*code, m)
            })
            .collect()
    })
}

/// The language text is shown in right now.
pub fn current() -> &'static str {
    *CURRENT.read().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn lookup(lang: &str, key: &str) -> Option<&'static str> {
    if lang == SOURCE {
        return None;
    }
    let d = dicts();
    d.get(lang).and_then(|m| m.get(key)).or_else(|| d.get("en").and_then(|m| m.get(key))).map(|s| s.as_str())
}

/// Translate text (a key written in Chinese). Unknown text comes back unchanged.
pub fn t(key: &str) -> String {
    let lang = current();
    // a key without placeholders can still contain plural forms in a translation: render it
    match lookup(lang, key) {
        Some(s) if s.contains('{') => render(lang, s, &[]),
        Some(s) => s.to_string(),
        None => unescape_braces(key),
    }
}

/// Translate text with named placeholders.
pub fn t_args(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let lang = current();
    render(lang, lookup(lang, key).unwrap_or(key), args)
}

fn unescape_braces(s: &str) -> String {
    if s.contains("{{") || s.contains("}}") {
        s.replace("{{", "{").replace("}}", "}")
    } else {
        s.to_string()
    }
}

/// Plural category index for `{n|a|b|c}`: 0 = one, 1 = few (Russian) or other, 2 = many.
fn plural_index(lang: &str, n: f64) -> usize {
    let whole = n.fract() == 0.0;
    let i = n.abs() as u64;
    match lang {
        "ja" | "ko" | "zh-CN" | "zh-TW" => 0,
        "fr" | "pt-BR" => usize::from(!(whole && i <= 1)),
        "ru" => {
            if !whole {
                1
            } else if i % 10 == 1 && i % 100 != 11 {
                0
            } else if (2..=4).contains(&(i % 10)) && !(12..=14).contains(&(i % 100)) {
                1
            } else {
                2
            }
        }
        _ => usize::from(!(whole && i == 1)),
    }
}

/// Index of the '}' that closes the '{' at the start of `s`, counting nested braces.
fn closing_brace(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A plural's forms, split at the '|' that are not inside a nested placeholder.
fn split_forms(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (vec![], 0usize, 0);
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Fill `{name}`, `{name:.N}` and `{name|form|form…}` from `args` (a form may hold placeholders); `{{` / `}}` are literal braces.
fn render(lang: &str, tpl: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut rest = tpl;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with('}') {
            out.push('}');
            rest = &tail[1..];
            continue;
        }
        // the matching '}': a plural form may hold placeholders of its own, as in {n|once|{n} times}
        let Some(end) = closing_brace(tail) else {
            out.push_str(tail);
            return out;
        };
        let inner = &tail[1..end];
        rest = &tail[end + 1..];
        let (name, spec) = match inner.find([':', '|', '{']) {
            Some(p) => (&inner[..p], &inner[p..]),
            None => (inner, ""),
        };
        let Some((_, v)) = args.iter().find(|(k, _)| *k == name).filter(|_| !spec.starts_with('{')) else {
            // not a placeholder we know: keep it as written
            out.push('{');
            out.push_str(inner);
            out.push('}');
            continue;
        };
        if let Some(forms) = spec.strip_prefix('|') {
            let forms = split_forms(forms);
            let n: f64 = v.to_string().trim().parse().unwrap_or(0.0);
            let idx = plural_index(lang, n).min(forms.len().saturating_sub(1));
            out.push_str(&render(lang, forms[idx], args));
        } else if let Some(p) = spec.strip_prefix(":.").and_then(|p| p.parse::<usize>().ok()) {
            let _ = write!(out, "{:.*}", p, v);
        } else {
            let _ = write!(out, "{v}");
        }
    }
    out.push_str(rest);
    out
}

// ------------------------------------------------------------------ choosing the language

/// Map a Windows / BCP-47 language name (zh-CN, zh-Hant-TW, pt-PT, en-GB, …) to a language we have.
pub fn supported(tag: &str) -> Option<&'static str> {
    let t = tag.trim().replace('_', "-").to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if t.starts_with("zh") {
        let trad = t.contains("hant") || t.ends_with("-tw") || t.ends_with("-hk") || t.ends_with("-mo");
        return Some(if trad { "zh-TW" } else { "zh-CN" });
    }
    let primary = t.split('-').next().unwrap_or("");
    if primary == "pt" {
        return Some("pt-BR");
    }
    LANGS.iter().map(|(c, _, _)| *c).find(|c| *c == primary)
}

/// Windows' display languages, most preferred first (e.g. ["zh-CN", "en-US"]).
pub fn windows_languages() -> Vec<String> {
    use windows::core::PWSTR;
    use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
    let mut count = 0u32;
    let mut len = 0u32;
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len).is_err() || len == 0 {
            return vec![];
        }
        let mut buf = vec![0u16; len as usize];
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(buf.as_mut_ptr())), &mut len).is_err() {
            return vec![];
        }
        buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// The language that "跟随系统" means on this PC: the first Windows display language we have, else English.
pub fn system_language() -> &'static str {
    windows_languages().iter().find_map(|l| supported(l)).unwrap_or("en")
}

/// What a setting value means: "system" (or empty) follows Windows; anything else is a language code.
pub fn resolve(setting: &str) -> &'static str {
    match setting {
        "" | "system" => system_language(),
        s => supported(s).unwrap_or_else(system_language),
    }
}

/// Switch the language used from now on.
pub fn apply(setting: &str) {
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = resolve(setting);
}

/// Where the installer keeps the language it was run in (NSIS's MUI_LANGDLL_REGISTRY_*, Tauri's template).
const INSTALLER_KEY: &str = r"Software\RigWise contributors\RigWise";
const INSTALLER_VALUE: &str = "Installer Language";

/// Our language for an NSIS language id.
fn from_installer_id(id: u32) -> &'static str {
    match id {
        2052 | 4100 => "zh-CN",
        1028 | 3076 | 5124 => "zh-TW",
        1041 => "ja",
        1042 => "ko",
        1031 => "de",
        1036 => "fr",
        1034 | 3082 => "es",
        1046 | 2070 => "pt-BR",
        1049 => "ru",
        _ => "en",
    }
}

/// The NSIS language id of one of our languages (the installer offers the same ten).
fn installer_id(lang: &str) -> u32 {
    match lang {
        "zh-CN" => 2052,
        "zh-TW" => 1028,
        "ja" => 1041,
        "ko" => 1042,
        "de" => 1031,
        "fr" => 1036,
        "es" => 1034,
        "pt-BR" => 1046,
        "ru" => 1049,
        _ => 1033,
    }
}

/// NSIS language id the installer saved (HKCU\Software\RigWise contributors\RigWise, "Installer Language").
fn installer_language() -> Option<&'static str> {
    use winreg::enums::HKEY_CURRENT_USER;
    let k = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey(INSTALLER_KEY).ok()?;
    saved_installer_id(&k).map(from_installer_id)
}

fn saved_installer_id(k: &winreg::RegKey) -> Option<u32> {
    k.get_value::<String, _>(INSTALLER_VALUE).ok()?.trim().parse().ok()
}

/// Before the self-update runs the installer: if the installer has no language saved, save the one
/// this window shows. Tauri's installer asks for a language even in passive mode (`/P`) when none is
/// saved, and only an installer that reached its last page saves one, so after a silent install
/// (`/S`, as scripts and package managers run it) the update waited on that question, with RigWise
/// already closed (checked on the 9700X workstation and the AERO 15, 2026-12-16: 0.7.5 installed with
/// /S, the update to 0.7.6 stood at "Installer Language" until someone clicked OK). An existing
/// choice is kept.
pub fn keep_installer_language() {
    use winreg::enums::HKEY_CURRENT_USER;
    let Ok((k, _)) = winreg::RegKey::predef(HKEY_CURRENT_USER).create_subkey(INSTALLER_KEY) else { return };
    keep_language_in(&k, installer_id(current()));
}

/// Store NSIS language id `id` in `k` as the installer's language (a string, as NSIS writes it),
/// unless a language id is saved there already (an empty or unreadable value counts as none).
fn keep_language_in(k: &winreg::RegKey, id: u32) {
    if saved_installer_id(k).is_none() {
        let _ = k.set_value(INSTALLER_VALUE, &id.to_string());
    }
}

/// Someone used RigWise (or KaiUpdater) on this PC before languages existed: they read the app in Chinese.
fn used_before() -> bool {
    let d = crate::util::data_dir();
    let has_files = |p: std::path::PathBuf| std::fs::read_dir(p).map(|mut r| r.next().is_some()).unwrap_or(false);
    d.join("settings.json").exists() || has_files(d.join("logs")) || has_files(d.join("backups")) || crate::util::local_base().join(crate::util::OLD_NAME).exists()
}

/// Called once at start-up: pick the language. Earlier (Chinese-only) versions keep Chinese after the
/// update, so nobody's app switches language by surprise. On a new install the installer's language
/// choice counts (like Steam); if it is just the Windows language, keep following Windows.
pub fn init() {
    let mut s = crate::settings::load();
    if s.language.is_empty() {
        s.language = if used_before() {
            SOURCE.to_string()
        } else {
            match installer_language() {
                Some(l) if l != system_language() => l.to_string(),
                _ => "system".into(),
            }
        };
        let _ = crate::settings::save(&s);
    }
    apply(&s.language);
}

#[derive(Serialize)]
pub struct LangInfo {
    /// the saved choice: "system" or a code
    pub setting: String,
    /// the language in use now
    pub current: String,
    /// what "follow Windows" resolves to
    pub system: String,
    /// (code, native name)
    pub languages: Vec<(String, String)>,
}

pub fn info() -> LangInfo {
    LangInfo {
        setting: crate::settings::load().language,
        current: current().into(),
        system: system_language().into(),
        languages: LANGS.iter().map(|(c, n, _)| (c.to_string(), n.to_string())).collect(),
    }
}

/// The active language's translations for the frontend, English filled in where one is missing.
pub fn translations() -> HashMap<String, String> {
    let lang = current();
    if lang == SOURCE {
        return HashMap::new();
    }
    let d = dicts();
    let mut m = d.get("en").cloned().unwrap_or_default();
    if lang != "en" {
        if let Some(own) = d.get(lang) {
            m.extend(own.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the self-update does before it starts the installer: save the window's language for
    /// the installer when none is saved (HKCU, this account).
    #[test]
    #[ignore]
    fn live_keep_installer_language() {
        println!("before: {:?}", installer_language());
        keep_installer_language();
        println!("after: {:?}", installer_language());
    }

    #[test]
    fn installer_language_is_saved_only_when_missing() {
        use winreg::enums::HKEY_CURRENT_USER;
        // a scratch key, so the real installer setting is never touched
        let path = format!(r"Software\RigWise-test-{}", std::process::id());
        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let (k, _) = hkcu.create_subkey(&path).unwrap();
        let get = || k.get_value::<String, _>(INSTALLER_VALUE).ok();
        // nothing saved (installed with /S): the app's language goes in
        keep_language_in(&k, 2052);
        assert_eq!(get().as_deref(), Some("2052"));
        // a choice made in the installer stays
        keep_language_in(&k, 1033);
        assert_eq!(get().as_deref(), Some("2052"));
        // an empty value counts as none
        k.set_value(INSTALLER_VALUE, &"").unwrap();
        keep_language_in(&k, 1041);
        assert_eq!(get().as_deref(), Some("1041"));
        drop(k);
        hkcu.delete_subkey_all(&path).unwrap();
    }

    #[test]
    fn installer_language_ids_round_trip() {
        for (code, _, _) in LANGS {
            assert_eq!(from_installer_id(installer_id(code)), *code, "{code}");
        }
    }

    #[test]
    fn render_placeholders_and_plurals() {
        let n = 3;
        assert_eq!(render("en", "{n} {n|update|updates}", &[("n", &n)]), "3 updates");
        assert_eq!(render("en", "{n} {n|update|updates}", &[("n", &1)]), "1 update");
        assert_eq!(render("fr", "{n} {n|mise à jour|mises à jour}", &[("n", &0)]), "0 mise à jour");
        let ru = |k: i32| render("ru", "{n|файл|файла|файлов}", &[("n", &k)]);
        assert_eq!((ru(1), ru(3), ru(5), ru(11), ru(22), ru(112)), ("файл".into(), "файла".into(), "файлов".into(), "файлов".into(), "файла".into(), "файлов".into()));
        assert_eq!(render("ja", "{n|件}", &[("n", &5)]), "件");
        assert_eq!(render("en", "{v:.1} GB", &[("v", &2.345f64)]), "2.3 GB");
        assert_eq!(render("en", "{{x}} {unknown} {e}", &[("e", &"err")]), "{x} {unknown} err");
        assert_eq!(render("en", "a } b", &[]), "a } b");
        // a plural form with a placeholder of its own
        let de = |k: i32| render("de", "{n|einmal|{n}-mal} am {t}", &[("n", &k), ("t", &"Mo")]);
        assert_eq!((de(1), de(4)), ("einmal am Mo".into(), "4-mal am Mo".into()));
        let ru = |k: i32| render("ru", "{n|{n} раз|{n} раза|{n} раз}", &[("n", &k)]);
        assert_eq!((ru(1), ru(3), ru(5)), ("1 раз".into(), "3 раза".into(), "5 раз".into()));
        assert_eq!(render("en", "{x{y}} {n|a|b", &[("n", &2)]), "{x{y}} {n|a|b");
    }

    #[test]
    fn language_tags() {
        assert_eq!(supported("zh-CN"), Some("zh-CN"));
        assert_eq!(supported("zh-Hans-SG"), Some("zh-CN"));
        assert_eq!(supported("zh-HK"), Some("zh-TW"));
        assert_eq!(supported("zh-Hant"), Some("zh-TW"));
        assert_eq!(supported("en-GB"), Some("en"));
        assert_eq!(supported("pt-PT"), Some("pt-BR"));
        assert_eq!(supported("de-AT"), Some("de"));
        assert_eq!(supported("ko"), Some("ko"));
        assert_eq!(supported("it-IT"), None);
    }

    fn placeholders(s: &str) -> Vec<String> {
        let mut v = vec![];
        let mut rest = s;
        while let Some(i) = rest.find('{') {
            if rest[i..].starts_with("{{") {
                rest = &rest[i + 2..];
                continue;
            }
            let Some(e) = rest[i..].find('}') else { break };
            let inner = &rest[i + 1..i + e];
            v.push(inner.split([':', '|']).next().unwrap_or("").to_string());
            rest = &rest[i + e + 1..];
        }
        v.sort();
        v.dedup();
        v
    }

    fn tags(s: &str) -> Vec<String> {
        let mut v: Vec<String> = s.match_indices('<').filter_map(|(i, _)| s[i..].find('>').map(|e| s[i..i + e + 1].to_string())).collect();
        v.sort();
        v
    }

    /// Every translation keeps its key's placeholders and HTML tags, and every file parses.
    #[test]
    fn locale_files_consistent() {
        let mut bad = vec![];
        for (code, _, json) in LANGS.iter().filter(|l| !l.2.is_empty()) {
            let m: HashMap<String, String> = serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}.json: {e}"));
            for (k, v) in &m {
                if v.is_empty() {
                    continue;
                }
                if placeholders(k) != placeholders(v) {
                    bad.push(format!("{code}: placeholders differ: {k:?} -> {v:?}"));
                }
                if tags(k) != tags(v) {
                    bad.push(format!("{code}: HTML tags differ: {k:?} -> {v:?}"));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
}
