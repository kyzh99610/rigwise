//! Updating Microsoft Office with the products, languages and apps it has now.
//!
//! winget updates Office (package Microsoft.Office) by running Microsoft's setup.exe with one general
//! configuration for everybody (https://aka.ms/fhlwingetconfig): the product O365ProPlusRetail in
//! Windows' display languages, without Groove and Lync. Microsoft's rule for an Office that is already
//! there: "If the configuration file lists all languages already installed on the device, its
//! ExcludeApp setting overrides any previous ExcludeApp settings." So an update brings back every app
//! the user had taken out, on any PC whose Office has no language beyond Windows' own, removes OneDrive
//! for Business (Groove) and Skype for Business (Lync) where they are used, and names a product that
//! the PC may not have (Microsoft 365 Family, Visio).
//!
//! RigWise therefore runs the same checked setup.exe with a configuration made from what Office itself
//! has registered under HKLM: every product with its languages and its ExcludedApps. No Channel (then
//! the setup keeps the installed one) and no Version (the newest one).

use std::path::{Path, PathBuf};

use winreg::RegKey;
use winreg::enums::*;

use crate::apps::reg_str;

/// winget's package for Office.
pub const WINGET_ID: &str = "Microsoft.Office";

const ROOT: &str = r"SOFTWARE\Microsoft\Office\ClickToRun";

/// The apps a configuration can leave out: ExcludeApp ID, the name shown, and the program file in
/// root\Office16 ("" for those that install outside Office's folder).
const APPS: &[(&str, &str, &str)] = &[
    ("Access", "Access", "MSACCESS.EXE"),
    ("Excel", "Excel", "EXCEL.EXE"),
    ("Groove", "OneDrive for Business", "GROOVE.EXE"),
    ("Lync", "Skype for Business", "LYNC.EXE"),
    ("OneDrive", "OneDrive", ""),
    ("OneNote", "OneNote", "ONENOTE.EXE"),
    ("Outlook", "Outlook (classic)", "OUTLOOK.EXE"),
    ("OutlookForWindows", "Outlook (new)", ""),
    ("PowerPoint", "PowerPoint", "POWERPNT.EXE"),
    ("Publisher", "Publisher", "MSPUB.EXE"),
    ("Teams", "Teams", ""),
    ("Word", "Word", "WINWORD.EXE"),
];

#[derive(Clone, Debug, Default, PartialEq)]
struct Product {
    id: String,
    languages: Vec<String>,
    /// ExcludeApp IDs, spelled as Microsoft lists them.
    excluded: Vec<String>,
}

/// The Click-to-Run Office on this PC.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Office {
    /// "64" / "32", "" when Office names another platform
    edition: &'static str,
    folder: PathBuf,
    products: Vec<Product>,
}

/// Product, language and app IDs go into an XML file: letters, digits and hyphens only.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn list(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for x in s.split(',').map(str::trim).filter(|x| plain(x)) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(x)) {
            out.push(x.to_string());
        }
    }
    out
}

/// The ID as Microsoft spells it; Office registers it in lower case. One that isn't in the table was
/// valid for the setup that wrote it, so it stays.
fn app_id(s: &str) -> String {
    APPS.iter().find(|a| a.0.eq_ignore_ascii_case(s)).map_or_else(|| s.to_string(), |a| a.0.to_string())
}

/// What Office has registered, None without a Click-to-Run Office (an MSI one, or none).
pub fn installed() -> Option<Office> {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(ROOT, KEY_READ | KEY_WOW64_64KEY).ok()?;
    let conf = root.open_subkey("Configuration").ok()?;
    let ids = root.open_subkey("ProductReleaseIDs").ok();
    // languages: ProductReleaseIDs\<ActiveConfiguration>\<product>.16\<language>
    let active = ids.as_ref().and_then(|k| k.open_subkey(reg_str(k, "ActiveConfiguration")).ok());
    let languages = |product: &str| -> Vec<String> {
        let Some(k) = &active else { return vec![] };
        let name = crate::util::sub_keys(k).into_iter().find(|n| n.rsplit_once('.').is_some_and(|(p, _)| p.eq_ignore_ascii_case(product)));
        let Some(p) = name.and_then(|n| k.open_subkey(n).ok()) else { return vec![] };
        // x-none: the part every language shares
        crate::util::sub_keys(&p).into_iter().filter(|l| plain(l) && !l.eq_ignore_ascii_case("x-none")).collect()
    };
    let products: Vec<Product> = list(&reg_str(&conf, "ProductReleaseIds"))
        .into_iter()
        .map(|id| Product {
            languages: languages(&id),
            excluded: list(&reg_str(&conf, &format!("{id}.ExcludedApps"))).iter().map(|a| app_id(a)).collect(),
            id,
        })
        .collect();
    let edition = match reg_str(&conf, "Platform").as_str() {
        "x64" => "64",
        "x86" => "32",
        _ => "",
    };
    (!products.is_empty()).then(|| Office { edition, folder: PathBuf::from(reg_str(&conf, "InstallationPath")), products })
}

/// How an Office update goes in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    /// the setup with a configuration of ours
    Own,
    /// winget's general configuration, which is what is installed
    Winget,
    /// not at all: the general configuration would change what is installed
    Refuse,
}

impl Office {
    /// `fits`: winget's package is still the setup that takes a configuration. Without that, or without
    /// the admin-only folder, only winget's general configuration is left.
    pub fn how(&self, admin: bool, fits: bool) -> How {
        match (admin && fits, self.winget_changes()) {
            (true, _) => How::Own,
            (_, false) => How::Winget,
            _ => How::Refuse,
        }
    }

    /// The setup's configuration for an update that changes nothing but the version.
    fn config(&self) -> String {
        let mut x = String::from("<Configuration>\r\n");
        x += &if self.edition.is_empty() { "  <Add>\r\n".to_string() } else { format!("  <Add OfficeClientEdition=\"{}\">\r\n", self.edition) };
        for p in &self.products {
            x += &format!("    <Product ID=\"{}\">\r\n", p.id);
            // all of them, so that the ExcludeApp list below counts as it stands
            for l in &p.languages {
                x += &format!("      <Language ID=\"{l}\" />\r\n");
            }
            if p.languages.is_empty() {
                x += "      <Language ID=\"MatchInstalled\" />\r\n";
            }
            for a in &p.excluded {
                x += &format!("      <ExcludeApp ID=\"{a}\" />\r\n");
            }
            x += "    </Product>\r\n";
        }
        x + "  </Add>\r\n  <Display Level=\"None\" />\r\n</Configuration>\r\n"
    }

    /// Makes the checked setup ready to run with this configuration, written beside it: its file and
    /// its arguments. The setup gets its own name back, because it splits its command line at every
    /// space, quotes or not: as winget's "Microsoft 365 Apps for enterprise_….exe" it took "365" for
    /// the configuration's path and stopped with "We couldn't find the specified configuration file",
    /// error 0-2048 (G513QY, 2026-12-26, setup 16.0.20527.20150).
    pub fn ready(&self, setup: &Path, dir: &Path) -> std::io::Result<(PathBuf, String)> {
        let config = dir.join("office.xml");
        std::fs::write(&config, self.config())?;
        let exe = dir.join("setup.exe");
        std::fs::rename(setup, &exe)?;
        Ok((exe, format!("/configure \"{}\"", config.display())))
    }

    /// Microsoft's general configuration, which winget uses, would change what is installed.
    pub fn winget_changes(&self) -> bool {
        let same = |p: &Product| p.id.eq_ignore_ascii_case("O365ProPlusRetail") && p.excluded.len() == 2 && ["Groove", "Lync"].iter().all(|a| p.excluded.iter().any(|e| e == a));
        self.products.len() != 1 || !same(&self.products[0])
    }

    /// The apps left out and really not there, by the name shown. Not Groove and Lync, which
    /// Microsoft's own configuration leaves out, and not the ones outside Office's folder.
    pub fn removed(&self) -> Vec<&'static str> {
        let out = |id: &str| self.products.iter().any(|p| p.excluded.iter().any(|e| e == id));
        APPS.iter().filter(|a| !matches!(a.0, "Groove" | "Lync") && !a.2.is_empty() && out(a.0) && !self.has(a.2)).map(|a| a.1).collect()
    }

    /// Those of `names` (from `removed`) that are there now.
    pub fn back(&self, names: &[&'static str]) -> Vec<&'static str> {
        APPS.iter().filter(|a| names.contains(&a.1) && self.has(a.2)).map(|a| a.1).collect()
    }

    fn has(&self, exe: &str) -> bool {
        self.folder.join(r"root\Office16").join(exe).is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(id: &str, languages: &[&str], excluded: &str) -> Product {
        Product { id: id.into(), languages: languages.iter().map(|l| l.to_string()).collect(), excluded: list(excluded).iter().map(|a| app_id(a)).collect() }
    }

    fn office(products: Vec<Product>) -> Office {
        Office { edition: "64", folder: PathBuf::new(), products }
    }

    /// The G513QY after Outlook was taken out (2026-12-26): what Office had registered.
    #[test]
    fn keeps_what_was_taken_out() {
        let o = office(vec![product("O365ProPlusRetail", &["en-us", "zh-cn"], "groove,lync,outlook,outlookforwindows,onedrive,teams")]);
        let x = o.config();
        for id in ["Groove", "Lync", "Outlook", "OutlookForWindows", "OneDrive", "Teams"] {
            assert_eq!(x.matches(&format!("<ExcludeApp ID=\"{id}\" />")).count(), 1, "{id}\n{x}");
        }
        assert!(x.contains("<Add OfficeClientEdition=\"64\">") && x.contains("<Language ID=\"en-us\" />") && x.contains("<Language ID=\"zh-cn\" />"));
        assert!(!x.contains("Channel") && !x.contains("Version") && !x.contains("MatchInstalled") && !x.contains("RemoveMSI"));
        assert!(o.winget_changes());
    }

    #[test]
    fn every_product_keeps_its_own_list() {
        let o = office(vec![product("O365HomePremRetail", &["de-de"], ""), product("VisioProRetail", &[], "groove,onedrive")]);
        let x = o.config();
        let (home, visio) = x.split_once("</Product>").unwrap();
        assert!(home.contains("O365HomePremRetail") && home.contains("de-de") && !home.contains("ExcludeApp"));
        assert!(visio.contains("VisioProRetail") && visio.contains("MatchInstalled") && visio.contains("\"Groove\"") && visio.contains("\"OneDrive\""));
        assert!(!x.contains("O365ProPlusRetail"));
        assert!(o.winget_changes());
    }

    /// What winget's own configuration sets up needs no other one.
    #[test]
    fn general_configuration_fits() {
        assert!(!office(vec![product("O365ProPlusRetail", &["en-us"], "groove,lync")]).winget_changes());
        // OneDrive for Business and Skype for Business in use: winget's would remove them
        assert!(office(vec![product("O365ProPlusRetail", &["en-us"], "")]).winget_changes());
        assert!(office(vec![product("O365ProPlusRetail", &["en-us"], "groove,access")]).winget_changes());
    }

    /// Elevated too, an update that can't take our configuration must not fall back to winget's.
    #[test]
    fn never_falls_back_to_a_configuration_that_changes_office() {
        let own = office(vec![product("O365ProPlusRetail", &["en-us"], "groove,lync,outlook")]);
        assert_eq!([(true, true), (true, false), (false, true), (false, false)].map(|(a, f)| own.how(a, f)), [How::Own, How::Refuse, How::Refuse, How::Refuse]);
        let general = office(vec![product("O365ProPlusRetail", &["en-us"], "groove,lync")]);
        assert_eq!([(true, true), (true, false), (false, true)].map(|(a, f)| general.how(a, f)), [How::Own, How::Winget, How::Winget]);
    }

    #[test]
    fn only_plain_ids_go_into_the_file() {
        assert_eq!(list(" groove, lync,,Lync,a\"/><b,x y"), ["groove", "lync"]);
        assert_eq!((app_id("outlookforwindows"), app_id("bing")), ("OutlookForWindows".into(), "bing".into()));
    }

    #[test]
    fn setup_runs_under_a_name_without_spaces() {
        let dir = std::env::temp_dir().join(format!("rw-office-setup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = office(vec![product("O365ProPlusRetail", &["en-us"], "groove,lync,outlook")]);
        for name in ["Microsoft 365 Apps for enterprise_16.0.20527.20150_Machine_X86_exe_en-US.exe", "setup.exe"] {
            std::fs::write(dir.join(name), b"x").unwrap();
            let (exe, args) = o.ready(&dir.join(name), &dir).unwrap();
            assert_eq!(exe, dir.join("setup.exe"));
            assert!(exe.is_file());
            assert_eq!(args, format!("/configure \"{}\"", dir.join("office.xml").display()));
            assert_eq!(std::fs::read_to_string(dir.join("office.xml")).unwrap(), o.config());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tells_an_app_that_came_back() {
        let dir = std::env::temp_dir().join(format!("rw-office-{}", std::process::id()));
        let apps = dir.join(r"root\Office16");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("MSPUB.EXE"), b"x").unwrap();
        // Publisher is left out on paper but still there: not something an update could bring back
        let o = Office { folder: dir.clone(), ..office(vec![product("O365ProPlusRetail", &["en-us"], "groove,lync,outlook,teams,publisher")]) };
        let gone = o.removed();
        assert_eq!(gone, ["Outlook (classic)"]);
        assert!(o.back(&gone).is_empty());
        std::fs::write(apps.join("OUTLOOK.EXE"), b"x").unwrap();
        assert_eq!(o.back(&gone), ["Outlook (classic)"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cargo test --lib live_office -- --ignored --nocapture (reads only)
    #[test]
    #[ignore]
    fn live_office() {
        match installed() {
            Some(o) => println!("{o:#?}\nwinget's own configuration would change it: {}\nleft out: {:?}\n{}", o.winget_changes(), o.removed(), o.config()),
            None => println!("no Click-to-Run Office"),
        }
    }
}
