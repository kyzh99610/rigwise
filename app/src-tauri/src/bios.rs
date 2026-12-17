//! BIOS check for the 驱动更新 page: the BIOS this PC runs (SMBIOS type 0), the maker's newest
//! BIOS where the maker publishes it in a form a program may read, and the model's own BIOS
//! download page. Read-only: RigWise never downloads or flashes a BIOS, the button only opens the
//! maker's page in the browser.
//!
//! Newest version: ASUS only, through the JSON API its own support site uses
//! (`/support/api/product.asmx/GetPDBIOS`; laptops and desktop boards alike, `Status` FAIL for a
//! model it doesn't know). MSI and Gigabyte answer programs with "Access Denied" (bot protection,
//! checked 2026-12-17), and RigWise doesn't get around that: there the card shows the age and
//! opens the maker's site.

use crate::{drivers, hw, i18n, util};
use serde::Serialize;
use std::time::Duration;

#[derive(Serialize, Clone, Debug, Default)]
pub struct BiosStatus {
    /// maker as the firmware names it
    pub maker: String,
    /// the model the lookup and the page use (board product, or the system model of a brand PC)
    pub model: String,
    pub installed: String,
    /// YYYY-MM-DD, "" when the firmware leaves it out
    pub installed_date: String,
    /// whole years since `installed_date`
    pub years: u32,
    pub latest: String,
    pub latest_date: String,
    /// the maker's own word for the newest one ("推荐", "Recommended"), "" when none
    pub severity: String,
    pub update_available: bool,
    /// how to install the newest one (translated), when it is newer
    pub how: String,
    /// the model's BIOS download page, or the maker's support site
    pub url: String,
    /// `url` is this model's own BIOS page
    pub exact: bool,
    /// the model to type into the site's search box when `url` isn't the model's own page
    pub search: String,
    /// why the newest version is unknown, or that this one is the newest (translated)
    pub note: String,
}

/// One BIOS file ASUS lists for a model.
#[derive(Clone, Debug, PartialEq)]
struct AsusBios {
    version: String,
    date: String,
    severity: String,
    /// a Windows updater ("BIOS Update(Windows)"); otherwise a file for EZ Flash
    windows: bool,
}

pub fn check() -> BiosStatus {
    let f = hw::firmware_ids();
    let mut s = BiosStatus { installed: f.bios_version.clone(), installed_date: smbios_date(&f.bios_date), ..Default::default() };
    s.years = years_since(&s.installed_date, &chrono::Local::now().format("%Y-%m-%d").to_string());
    let makers = format!("{} {}", f.board_maker, f.system_maker).to_lowercase();
    let site = drivers::board_link(&f.board_maker, &f.system_maker);
    let brand_pc = site.as_ref().is_some_and(|x| x.2);
    let pick = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { a.to_string() };
    (s.maker, s.model) = if brand_pc {
        (pick(&f.system_maker, &f.board_maker), pick(&f.system_product, &f.board_product))
    } else {
        (pick(&f.board_maker, &f.system_maker), pick(&f.board_product, &f.system_product))
    };
    if makers.contains("asus") {
        asus(&mut s, &f);
    }
    if s.url.is_empty() {
        match &site {
            Some((_, url, _)) => {
                s.url = (*url).to_string();
                s.search = s.model.clone();
            }
            None => s.note = tr!("认不出主板厂商，请到主板或整机厂商的官网按型号找 BIOS"),
        }
        if s.note.is_empty() {
            s.note = if makers.contains("micro-star") || makers.contains("msi") || makers.contains("gigabyte") {
                tr!("{maker} 的网站不让程序查询版本，最新 BIOS 请在官网上看", maker = s.maker)
            } else if brand_pc {
                tr!("品牌机的 BIOS 常由厂商软件或 Windows 更新推送；最新版本请在官网按型号核对")
            } else {
                tr!("这个厂商没有可以自动查询的 BIOS 版本信息，最新版本请在官网上看")
            };
        }
    }
    let latest = if s.latest.is_empty() { tr!("不知道") } else { format!("{} ({})", s.latest, s.latest_date) };
    util::log(&tr!("BIOS：{maker} {model} 现在是 {installed}（{date}），官网最新：{latest}", maker = s.maker, model = s.model, installed = s.installed, date = s.installed_date, latest));
    s
}

fn asus(s: &mut BiosStatus, f: &hw::FirmwareIds) {
    let cn = i18n::current() == "zh-CN";
    // the board product names the model on laptops ("G513QY") and boards ("ROG STRIX Z690-A
    // GAMING WIFI D4"); laptop BIOS versions start with it ("G513QY.331"), and the system model
    // carries it after an underscore ("ROG Strix G513QY_G513QY")
    let mut tries: Vec<String> = Vec::new();
    for m in [
        f.board_product.clone(),
        f.bios_version.split_once('.').map(|x| x.0.to_string()).unwrap_or_default(),
        f.system_product.rsplit('_').next().unwrap_or_default().to_string(),
    ] {
        let m = m.trim().to_string();
        if !m.is_empty() && !tries.iter().any(|t| t.eq_ignore_ascii_case(&m)) {
            tries.push(m);
        }
    }
    for m in tries {
        match asus_lookup(&m, cn) {
            Ok(list) if !list.is_empty() => {
                s.model = m;
                s.url = format!(
                    "https://www.asus.com{}/supportonly/{}/helpdesk_bios/",
                    if cn { ".cn" } else { "" },
                    drivers::url_encode(&s.model.to_lowercase())
                );
                s.exact = true;
                compare(s, &list);
                return;
            }
            Ok(_) => continue,
            Err(e) => {
                s.note = e;
                return;
            }
        }
    }
}

/// Newest of `list` against the installed version; fills latest, how and note.
fn compare(s: &mut BiosStatus, list: &[AsusBios]) {
    let Some(best) = list.iter().max_by_key(|b| (ver_num(&b.version).unwrap_or(0), b.windows)) else { return };
    s.latest = best.version.clone();
    s.latest_date = best.date.clone();
    s.severity = best.severity.clone();
    let windows = list.iter().any(|b| b.windows && b.version == best.version);
    match (ver_num(&s.installed), ver_num(&best.version)) {
        (Some(have), Some(new)) if new > have => {
            s.update_available = true;
            s.how = if windows {
                tr!("华硕提供在 Windows 里运行的 BIOS 更新程序：插着电源运行，更新时别关机。")
            } else {
                tr!("这一版只有 EZ Flash 文件：解压到 FAT32 格式的 U 盘，开机进 BIOS（华硕笔记本按 F2，台式机按 Del），用 EZ Flash 从 U 盘更新。插着电源，更新时别关机。")
            };
        }
        (Some(_), Some(_)) => s.note = tr!("已经是华硕官网最新的 BIOS"),
        _ => s.note = tr!("认不出版本号（现在 {have}，官网 {new}），请自己对照", have = s.installed, new = best.version),
    }
}

/// ASUS's BIOS list for `model`: empty when ASUS doesn't know the model or lists no BIOS for it.
fn asus_lookup(model: &str, cn: bool) -> Result<Vec<AsusBios>, String> {
    let url = format!(
        "https://www.asus.com{}/support/api/product.asmx/GetPDBIOS?website={}&model={}&pdhashedid=&cpu=",
        if cn { ".cn" } else { "" },
        if cn { "cn" } else { "global" },
        drivers::url_encode(model)
    );
    let v = drivers::http()
        .and_then(|c| c.get(&url).timeout(Duration::from_secs(20)).send().and_then(|r| r.json::<serde_json::Value>()).map_err(|e| e.to_string()))
        .map_err(|e| tr!("没连上华硕官网查 BIOS：{e}", e))?;
    Ok(parse_asus(&v))
}

fn parse_asus(v: &serde_json::Value) -> Vec<AsusBios> {
    if v["Status"].as_str() != Some("SUCCESS") {
        return vec![];
    }
    let mut out = Vec::new();
    for cat in v["Result"]["Obj"].as_array().into_iter().flatten() {
        let name = cat["Name"].as_str().unwrap_or("").to_lowercase();
        // "BIOS" and "BIOS Update(Windows)"; not "BIOS-Utilities" (EZ Flash and other tools)
        if !name.contains("bios") || name.contains("util") {
            continue;
        }
        for f in cat["Files"].as_array().into_iter().flatten() {
            let version = f["Version"].as_str().unwrap_or("").trim().to_string();
            if version.is_empty() || f["IsRelease"].as_str().is_some_and(|r| r != "1") {
                continue;
            }
            out.push(AsusBios {
                version,
                date: f["ReleaseDate"].as_str().unwrap_or("").trim().replace('/', "-"),
                severity: f["severityContentWording"].as_str().unwrap_or("").trim().to_string(),
                windows: name.contains("windows"),
            });
        }
    }
    out
}

/// The number in a BIOS version: "G513QY.331" → 331, "4701" → 4701, "0407" → 407.
fn ver_num(v: &str) -> Option<u32> {
    v.trim().rsplit('.').next()?.trim().parse().ok()
}

/// SMBIOS dates are MM/DD/YYYY (two-digit years from very old firmware are 19xx).
fn smbios_date(d: &str) -> String {
    let p: Vec<&str> = d.trim().split('/').collect();
    let [m, day, y] = p[..] else { return String::new() };
    let (Ok(m), Ok(day), Ok(mut y)) = (m.parse::<u32>(), day.parse::<u32>(), y.parse::<u32>()) else { return String::new() };
    if y < 100 {
        y += 1900;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return String::new();
    }
    format!("{y:04}-{m:02}-{day:02}")
}

/// Whole years from `from` to `today` (both YYYY-MM-DD).
fn years_since(from: &str, today: &str) -> u32 {
    let parse = |d: &str| -> Option<(i32, u32)> {
        let (y, rest) = d.split_once('-')?;
        Some((y.parse().ok()?, rest.replace('-', "").parse().ok()?))
    };
    match (parse(from), parse(today)) {
        (Some((y0, md0)), Some((y1, md1))) => (y1 - y0 - i32::from(md1 < md0)).max(0) as u32,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_dates_and_ages() {
        assert_eq!(ver_num("G513QY.331"), Some(331));
        assert_eq!(ver_num("4701"), Some(4701));
        assert_eq!(ver_num("0407"), Some(407));
        assert_eq!(ver_num("1.12.0"), Some(0));
        assert_eq!(ver_num("F12a"), None);
        assert_eq!(smbios_date("02/23/2023"), "2023-02-23");
        assert_eq!(smbios_date("13/01/2023"), "");
        assert_eq!(smbios_date(""), "");
        assert_eq!(years_since("2023-02-23", "2026-12-17"), 3);
        assert_eq!(years_since("2023-12-18", "2026-12-17"), 2);
        assert_eq!(years_since("", "2026-12-17"), 0);
    }

    /// ASUS's answer for the G513QY on 2026-12-17 (shortened): 331 runs, 335 is EZ Flash only.
    #[test]
    fn asus_answer_for_the_g513qy() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"Result":{"Count":5,"Obj":[
              {"Name":"BIOS Update(Windows)","Files":[{"Version":"331","ReleaseDate":"2023/04/28","IsRelease":"1","severityContentWording":""},
                                                    {"Version":"320","ReleaseDate":"2022/10/28","IsRelease":"1","severityContentWording":""}]},
              {"Name":"BIOS","Files":[{"Version":"335","ReleaseDate":"2025/12/24","IsRelease":"1","severityContentWording":"Recommended"},
                                      {"Version":"331","ReleaseDate":"2023/04/28","IsRelease":"1","severityContentWording":""}]},
              {"Name":"BIOS-Utilities","Files":[{"Version":"V3.0.0","ReleaseDate":"2021/01/01","IsRelease":"1"}]}]},
             "Status":"SUCCESS","Message":"SUCCESS"}"#,
        )
        .unwrap();
        let list = parse_asus(&v);
        assert_eq!(list.len(), 4);
        let mut s = BiosStatus { installed: "G513QY.331".into(), ..Default::default() };
        compare(&mut s, &list);
        assert!(s.update_available);
        assert_eq!((s.latest.as_str(), s.latest_date.as_str(), s.severity.as_str()), ("335", "2025-12-24", "Recommended"));
        assert!(s.how.contains("EZ Flash"), "{}", s.how);

        let mut s = BiosStatus { installed: "G513QY.335".into(), ..Default::default() };
        compare(&mut s, &list);
        assert!(!s.update_available && s.how.is_empty() && !s.note.is_empty());

        // an older one that has a Windows updater
        let mut s = BiosStatus { installed: "G513QY.320".into(), ..Default::default() };
        compare(&mut s, &list[..1]);
        assert!(s.update_available && s.latest == "331" && !s.how.contains("EZ Flash"));

        let fail: serde_json::Value = serde_json::from_str(r#"{"Result":null,"Status":"FAIL","Message":"FAIL"}"#).unwrap();
        assert!(parse_asus(&fail).is_empty());
    }

    #[test]
    #[ignore]
    /// Network, read-only: what the BIOS card shows on this PC.
    fn live_bios() {
        println!("{:#?}", check());
    }
}
