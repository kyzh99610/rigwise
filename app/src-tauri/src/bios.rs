//! BIOS / UEFI firmware for the BIOS card on 驱动更新 and the rows on 硬件信息: what this PC runs,
//! which published security fixes its BIOS has, what Windows recorded about firmware updates, and
//! the maker's newest BIOS where the maker publishes it in a form a program may read. Everything
//! here only reads: RigWise never downloads or flashes firmware (the board's own tool does it from
//! a USB stick: M-Flash, EZ Flash, Q-Flash, Instant Flash; the button only opens the maker's page).
//!
//! Security fixes (`firmware`, offline, part of the hardware scan): AMD's client bulletins name, per
//! processor family, the Platform Initialization firmware (AGESA, e.g. ComboAM5PI 1.2.0.3) that
//! carries each fix and the date AMD released it to board makers. Many AMD boards write their AGESA
//! into the SMBIOS strings ("AGESA!V9 ComboAm5PI 1.3.0.1d" in type 40 on the MSI B850M POWER,
//! `hw::Board.agesa`), so a BIOS is compared by version where AMD lists its branch, and otherwise by
//! date: a BIOS dated before AMD released a fix can't contain it. Sources, read on amd.com
//! 2026-12-17: AMD-SB-7014 "SMM Lock Bypass" (revised 2024-11-07) and AMD-SB-7033 "AMD CPU Microcode
//! Signature Verification Vulnerability" (revised 2025-06-03), client desktop and mobile tables;
//! server, HEDT, workstation and embedded parts are left out. Laptop and brand-PC firmware is often
//! in the Microsoft Update Catalog: `catdrv::firmware_offer`.
//!
//! Newest version (`check`, network, beside the Windows Update search): ASUS only, through the JSON
//! API its own support site uses (`/support/api/product.asmx/GetPDBIOS`; laptops and desktop boards
//! alike, `Status` FAIL for a model it doesn't know). MSI and Gigabyte answer programs with "Access
//! Denied" (bot protection, checked 2026-12-17), and RigWise doesn't get around that: there the card
//! shows the age, the comparison by date and opens the maker's site.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::hw::{Board, Cpu, Sm};
use crate::{drivers, hw, util};

// ------------------------------------------------------------------ the maker's newest BIOS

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
    /// a test version the maker lists that is newer than both the newest official one and the
    /// installed one (ASUS only; "" when none). Shown, never recommended: `update_available`,
    /// `latest` and `current` are about official versions
    pub beta: String,
    pub beta_date: String,
    /// the AGESA its release notes name, "" when none
    pub beta_agesa: String,
    pub update_available: bool,
    /// the installed BIOS is the maker's newest (versions compared)
    pub current: bool,
    /// how to install the newest one (translated), when it is newer
    pub how: String,
    /// the model's BIOS download page, or the maker's support site
    pub url: String,
    /// `url` is this model's own BIOS page
    pub exact: bool,
    /// the model to type into the site's search box when `url` isn't the model's own page
    pub search: String,
    /// the maker's site was asked and gave no answer: whether a newer BIOS exists isn't known
    pub lookup_failed: bool,
    /// why the newest version is unknown, or that this one is the newest (translated); "" when
    /// the maker publishes no version a program may read (the card explains that itself)
    pub note: String,
    /// the AGESA the maker's release notes give the installed BIOS ("ComboAM5PI 1.3.0.1b", ASUS
    /// only), and the BIOS version whose notes named it; empty when the notes name none
    pub agesa_noted: String,
    pub agesa_noted_since: String,
}

/// One BIOS file ASUS lists for a model.
#[derive(Clone, Debug, PartialEq)]
struct AsusBios {
    version: String,
    date: String,
    severity: String,
    /// a Windows updater ("BIOS Update(Windows)"); otherwise a file for EZ Flash
    windows: bool,
    /// ASUS marks it "Beta Version" on its page (`IsRelease` "0")
    beta: bool,
    /// ASUS's release notes for this version, tags removed, one line per `<br>`
    notes: String,
}

pub fn check() -> BiosStatus {
    let f = hw::firmware_ids();
    let mut s = BiosStatus { installed: f.bios_version.clone(), installed_date: smbios_date(&f.bios_date), ..Default::default() };
    s.years = years_since(&s.installed_date, &chrono::Local::now().format("%Y-%m-%d").to_string());
    let makers = format!("{} {}", f.board_maker, f.system_maker).to_lowercase();
    let site = drivers::board_link(&f.board_maker, &f.system_maker, &f.board_product, &f.system_product);
    let brand_pc = drivers::brand_pc_maker(&f.board_maker, &f.system_maker);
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
            Some((_, url, search)) => {
                // the ASUS model page opens on its driver tab; the BIOS tab is next to it
                s.url = url.replace("/helpdesk_download/", "/helpdesk_bios/");
                s.search = search.clone();
                // a project code the maker's page doesn't use (Minisforum "DRFXI" = BD790i)
                if !search.is_empty() && !s.model.contains(search.as_str()) {
                    s.model = format!("{search} ({})", s.model);
                }
            }
            None => s.note = tr!("认不出主板厂商，请到主板或整机厂商的官网按型号找 BIOS"),
        }
    }
    let latest = if s.latest.is_empty() { tr!("不知道") } else { format!("{} ({})", s.latest, s.latest_date) };
    util::log(&tr!("BIOS：{maker} {model} 现在是 {installed}（{date}），官网最新：{latest}", maker = s.maker, model = s.model, installed = s.installed, date = s.installed_date, latest));
    if s.lookup_failed {
        util::log(&s.note);
    }
    s
}

fn asus(s: &mut BiosStatus, f: &hw::FirmwareIds) {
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
        match asus_lookup(&m) {
            Ok(list) if !list.is_empty() => {
                s.model = m;
                // the global site, as for every other maker link (drivers::board_link): the window's
                // language says nothing about where the user lives; it lists the same BIOS versions
                // as asus.com.cn (ROG STRIX Z690-A GAMING WIFI D4: 4701 / 4601 / 4505, 2026-12-17)
                s.url = format!("https://www.asus.com/supportonly/{}/helpdesk_bios/", drivers::url_encode(&s.model.to_lowercase()));
                s.exact = true;
                compare(s, &list);
                // ASUS writes no AGESA string where Windows can read it (ROG CROSSHAIR X670E EXTREME,
                // BIOS 3902, 2026-12-20), but its notes name each AGESA update
                if let Some((pi, since)) = asus_agesa(&list, &f.bios_version) {
                    save_asus_noted(&AsusNoted { product: f.board_product.trim().into(), bios: f.bios_version.trim().into(), agesa: pi.clone(), since: since.clone() });
                    (s.agesa_noted, s.agesa_noted_since) = (pi, since);
                }
                return;
            }
            Ok(_) => continue,
            Err(e) => {
                s.lookup_failed = true;
                s.note = e;
                return;
            }
        }
    }
}

/// Newest official version of `list` against the installed one; fills latest, beta, how and note.
fn compare(s: &mut BiosStatus, list: &[AsusBios]) {
    let have = ver_num(&s.installed);
    let best = list.iter().filter(|b| !b.beta).max_by_key(|b| (ver_num(&b.version).unwrap_or(0), b.windows));
    // a test version older than an official one has been replaced by it
    let past = have.max(best.and_then(|b| ver_num(&b.version)));
    if let Some(t) = list.iter().filter(|b| b.beta && ver_num(&b.version) > past).max_by_key(|b| ver_num(&b.version)) {
        s.beta = t.version.clone();
        s.beta_date = t.date.clone();
        s.beta_agesa = agesa_update(&t.notes).flatten().unwrap_or_default();
    }
    let Some(best) = best else { return };
    s.latest = best.version.clone();
    s.latest_date = best.date.clone();
    s.severity = best.severity.clone();
    let windows = list.iter().any(|b| b.windows && !b.beta && b.version == best.version);
    match (have, ver_num(&best.version)) {
        (Some(have), Some(new)) if new > have => {
            s.update_available = true;
            s.how = if windows {
                tr!("华硕提供在 Windows 里运行的 BIOS 更新程序：插着电源运行，更新时别关机。")
            } else {
                tr!("这一版只有 EZ Flash 文件：解压到 FAT32 格式的 U 盘，开机进 BIOS（华硕笔记本按 F2，台式机按 Del），用 EZ Flash 从 U 盘更新。插着电源，更新时别关机。")
            };
        }
        // newer than everything listed: a test version, or one the PC came with
        (Some(have), Some(new)) if have > new && !list.iter().any(|b| ver_num(&b.version) == Some(have)) => {
            s.note = tr!("现在的 BIOS {have} 不在华硕官网的列表里，版本号比列出的最新版 {new} 还高，可能是测试版", have = s.installed, new = best.version);
        }
        (Some(_), Some(_)) => {
            s.current = true;
            s.note = if list.iter().any(|b| b.beta && ver_num(&b.version) == have) {
                tr!("现在装的是华硕的测试版，比最新的正式版 {latest} 还新", latest = best.version)
            } else {
                tr!("已经是华硕官网最新的 BIOS")
            };
        }
        _ => s.note = tr!("认不出版本号（现在 {have}，官网 {new}），请自己对照", have = s.installed, new = best.version),
    }
}

/// ASUS's BIOS list for `model`: empty when ASUS doesn't know the model or lists no BIOS for it.
/// Asked a second time when the first request fails: it goes out while every other start-up scan is
/// online too, and one lost request hid the newer BIOS of the 13900KS until the next scan (2026-12-23).
fn asus_lookup(model: &str) -> Result<Vec<AsusBios>, String> {
    let url = format!("https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model={}&pdhashedid=&cpu=", drivers::url_encode(model));
    let client = drivers::http()?;
    let ask = || client.get(&url).timeout(Duration::from_secs(20)).send().and_then(|r| r.json::<serde_json::Value>());
    let v = ask()
        .or_else(|_| {
            std::thread::sleep(Duration::from_secs(2));
            ask()
        })
        .map_err(|e| tr!("没连上华硕官网查 BIOS：{e}", e = drivers::web_error(e)))?;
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
            if version.is_empty() {
                continue;
            }
            out.push(AsusBios {
                version,
                date: f["ReleaseDate"].as_str().unwrap_or("").trim().replace('/', "-"),
                severity: f["severityContentWording"].as_str().unwrap_or("").trim().to_string(),
                windows: name.contains("windows"),
                beta: f["IsRelease"].as_str().is_some_and(|r| r != "1"),
                notes: notes_text(f["Description"].as_str().unwrap_or("")),
            });
        }
    }
    out
}

/// ASUS's HTML release notes as plain text: every tag (`<br>` mostly) ends a line.
fn notes_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push('\n');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// The AGESA a release note says the BIOS was updated to (tests' shorthand for `agesa_update`).
#[cfg(test)]
fn agesa_in_notes(notes: &str) -> Option<String> {
    agesa_update(notes).flatten()
}

/// What a release note says about the AGESA: "Updated AGESA to ComboAM5 PI 1.3.0.1f PatchA" →
/// `Some(Some("ComboAM5PI 1.3.0.1f"))`. Only a line that names an AGESA update counts: ASUS appends
/// "Starting from AGESA ComboAM5 PI 1.3.0.0, ECC-UDIMM memory speed will be limited …" to the notes
/// of older BIOS versions too (ROG CROSSHAIR X670E EXTREME 3205 / 1.2.0.3f, read 2026-12-20). A
/// patch on top ("Patch A") is left out: the version it patches is what AMD's bulletins compare.
/// `Some(None)`: the AGESA changed to something AMD lists no version for (a pre-release, "ComboAM5
/// PI_Pre1.3.0.0", or a version without its program), so older notes no longer tell what runs;
/// `None`: no AGESA update in these notes.
fn agesa_update(notes: &str) -> Option<Option<String>> {
    let mut changed = false;
    for line in notes.split(['\n', '|']) {
        let low = line.to_ascii_lowercase();
        if !low.contains("agesa") || !low.contains("updat") || low.contains("starting from") {
            continue;
        }
        changed = true;
        let words: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == '_').filter(|w| !w.is_empty()).collect();
        for (i, w) in words.iter().enumerate() {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            // "ComboAM5 PI 1.3.0.1b", "ComboAm5PI 1.3.0.1b", "Combo AM5 PI 1.2.0.2a" (ASUS 2023–2024)
            let clean = |j: usize| words[j].trim_matches(|c: char| !c.is_ascii_alphanumeric());
            let (prog, at) = if w.eq_ignore_ascii_case("pi") {
                match i.checked_sub(1) {
                    Some(j) => (clean(j).to_string(), j),
                    None => continue,
                }
            } else if w.len() > 2 && w.to_ascii_lowercase().ends_with("pi") {
                (w[..w.len() - 2].to_string(), i)
            } else {
                continue;
            };
            if prog.is_empty() || ["agesa", "to", "amd", "version"].iter().any(|x| prog.eq_ignore_ascii_case(x)) {
                continue;
            }
            let prog = match at.checked_sub(1).map(clean) {
                Some(c) if c.eq_ignore_ascii_case("combo") => format!("Combo{prog}"),
                _ => prog,
            };
            let Some(ver) = words.get(i + 1).map(|v| v.trim_end_matches(['.', ',', ';', ')', ':'])) else { continue };
            if pi_version(ver).is_some() {
                // ASUS writes AM4's second program "ComboV2PI" or just "V2 PI"
                let prog = if matches!(prog.to_ascii_lowercase().as_str(), "combov2" | "v2") { "ComboAM4v2".to_string() } else { prog };
                return Some(Some(format!("{prog}PI {ver}")));
            }
        }
    }
    changed.then_some(None)
}

/// The AGESA ASUS's notes give the installed BIOS: its own note, else the latest older version's
/// note that named one (a later BIOS keeps the AGESA its notes don't change), as (PI, from version).
/// None when the list doesn't hold the installed version: an older BIOS may lie past the oldest
/// listed one, and nothing then says which notes are missing.
fn asus_agesa(list: &[AsusBios], installed: &str) -> Option<(String, String)> {
    let have = ver_num(installed)?;
    if !list.iter().any(|b| ver_num(&b.version) == Some(have)) {
        return None;
    }
    // a test version's notes speak for itself only: an official one needn't carry what it tried
    let mut older: Vec<&AsusBios> = list.iter().filter(|b| ver_num(&b.version).is_some_and(|v| v == have || (v < have && !b.beta))).collect();
    older.sort_by_key(|b| std::cmp::Reverse(ver_num(&b.version)));
    // the newest note that changed the AGESA decides, also when it names no usable version
    let pi = older.iter().find_map(|b| agesa_update(&b.notes).map(|pi| pi.map(|pi| (pi, b.version.clone()))))?;
    pi
}

/// What ASUS's notes said about the running BIOS (`asus-agesa.json` in `util::private_dir()`), so
/// the hardware read, which runs offline, can judge AMD's fixes by that version.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct AsusNoted {
    product: String,
    bios: String,
    agesa: String,
    since: String,
}

const ASUS_FILE: &str = "asus-agesa.json";

fn asus_noted_path() -> Option<std::path::PathBuf> {
    // unit tests judge by the arguments alone
    if cfg!(test) {
        return None;
    }
    util::private_dir().map(|d| d.join(ASUS_FILE))
}

fn save_asus_noted(n: &AsusNoted) {
    let Some(p) = asus_noted_path() else { return };
    if std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<AsusNoted>(&b).ok()).as_ref() == Some(n) {
        return;
    }
    if let Ok(text) = serde_json::to_vec_pretty(n) {
        let _ = util::write_atomic(&p, text);
    }
}

/// ASUS's noted AGESA for this very board and BIOS version, as (PI, since, maker).
fn asus_noted(board: &Board) -> Option<(String, String, String)> {
    let n: AsusNoted = serde_json::from_slice(&std::fs::read(asus_noted_path()?).ok()?).ok()?;
    asus_noted_for(&n, board)
}

fn asus_noted_for(n: &AsusNoted, board: &Board) -> Option<(String, String, String)> {
    let same = board.maker.to_ascii_lowercase().contains("asus") && n.product.trim() == board.product.trim() && n.bios.trim() == board.bios_version.trim();
    (same && !n.agesa.is_empty()).then(|| (n.agesa.clone(), n.since.clone(), "ASUS".to_string()))
}

/// The number in a BIOS version of ASUS's two forms: "G513QY.331" → 331, "4701" → 4701, "0407" →
/// 407. None for any other: a NUC's "RVMTL357.0047.2025.0113.1435" ends in the time it was built.
fn ver_num(v: &str) -> Option<u32> {
    let p: Vec<&str> = v.trim().split('.').map(str::trim).collect();
    let n = match p[..] {
        [n] => n,
        [model, n] if model.chars().any(|c| c.is_ascii_alphabetic()) => n,
        _ => return None,
    };
    n.parse().ok()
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

// ------------------------------------------------------------------ fixes, ESRT, what this PC runs

/// One firmware version that carries a fix, as the bulletin names it.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct FixedIn {
    /// "ComboAM5PI 1.2.0.3", "微码 0x12F"
    pub what: String,
    /// when AMD released it to board makers (YYYY-MM-DD), empty when the source gives none
    pub date: String,
}

/// A published security or stability fix this processor needs from the BIOS.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Fix {
    /// the bulletin ("AMD-SB-7014"), or "INTEL-VMIN" for Intel's 13th/14th-gen microcode fix
    pub id: String,
    /// short name (translated)
    pub name: String,
    pub cve: String,
    /// "high" | "medium": the maker's own rating
    pub severity: String,
    /// the firmware versions that fix it for this processor
    pub fixed_in: Vec<FixedIn>,
    /// "fixed" | "missing" | "unknown"
    pub state: String,
    /// how that was decided (translated)
    pub why: String,
    /// the bulletin, empty when there is no single page for it
    pub url: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Firmware {
    /// BIOS release date as YYYY-MM-DD (SMBIOS writes MM/DD/YYYY), empty when unknown
    pub date: String,
    /// whole days since that date, -1 when unknown
    pub age_days: i64,
    pub fixes: Vec<Fix>,
    /// the system firmware's GUID in the ESRT (lower case, no braces): Windows Update and the
    /// Microsoft Update Catalog know this PC's BIOS by it; empty without an ESRT
    pub esrt_guid: String,
    /// the ESRT firmware version: a number the maker picks for each BIOS, 0 when there is none
    pub esrt_version: u32,
    /// the last firmware update Windows tried did not work: why (translated); otherwise empty
    pub last_attempt: String,
    /// the board's own BIOS flash tool (desktop boards of the big four makers), otherwise empty
    pub flash_tool: String,
    /// the maker's support site
    pub site_label: String,
    pub site_url: String,
    /// what to type into that site's search box: the board, or the PC model for brand PCs
    pub model: String,
    /// a brand PC (Dell, Lenovo, HP): its BIOS comes from the PC maker, like a laptop's
    pub brand_pc: bool,
    /// the AGESA the maker's BIOS release notes name for this BIOS ("DragonRangeFL1 1.0.0.3h"),
    /// when the BIOS itself writes none where Windows can read it (`NOTED_AGESA`); otherwise empty
    pub agesa_noted: String,
    /// where that comes from (translated); empty with `agesa_noted`
    pub agesa_noted_by: String,
}

// ------------------------------------------------------------------ AMD's bulletins

struct Pi {
    program: &'static str,
    version: &'static str,
    date: &'static str,
}

const fn pi(program: &'static str, version: &'static str, date: &'static str) -> Pi {
    Pi { program, version, date }
}

/// Processors by CPUID (family, model), desktop or mobile, and the firmware that fixes them.
struct Row {
    cpus: &'static [(u32, u32)],
    mobile: bool,
    pis: &'static [Pi],
}

struct Bulletin {
    id: &'static str,
    name: &'static str,
    cve: &'static str,
    severity: &'static str,
    rows: &'static [Row],
}

// CPUID models as `hw::codename` names them
const PINNACLE: &[(u32, u32)] = &[(0x17, 0x08)];
const RAVEN: &[(u32, u32)] = &[(0x17, 0x11)];
const PICASSO: &[(u32, u32)] = &[(0x17, 0x18)];
const RENOIR: &[(u32, u32)] = &[(0x17, 0x60)];
const LUCIENNE: &[(u32, u32)] = &[(0x17, 0x68)];
const MATISSE: &[(u32, u32)] = &[(0x17, 0x71)];
const MENDOCINO: &[(u32, u32)] = &[(0x17, 0xA0)];
const VERMEER: &[(u32, u32)] = &[(0x19, 0x21)];
/// Barcelo is the same die
const CEZANNE: &[(u32, u32)] = &[(0x19, 0x50)];
const REMBRANDT: &[(u32, u32)] = &[(0x19, 0x44)];
/// mobile: Dragon Range
const RAPHAEL: &[(u32, u32)] = &[(0x19, 0x61)];
/// Phoenix, Hawk Point and Phoenix 2 (8500G / 8300G, 7545U): AMD lists the 8000G and 7040 / 8040
/// series, which are built on all three
const PHOENIX: &[(u32, u32)] = &[(0x19, 0x74), (0x19, 0x75), (0x19, 0x78)];
/// mobile: Fire Range (9000HX)
const GRANITE: &[(u32, u32)] = &[(0x1A, 0x44)];
const STRIX: &[(u32, u32)] = &[(0x1A, 0x24)];
const STRIX_HALO: &[(u32, u32)] = &[(0x1A, 0x70)];

/// Versions as AMD writes them, with the casing of the last part fixed where the page mixes it
/// ("1.2.0.cb" = 1.2.0.Cb, "1.0.0ba" = 1.0.0.Ba, "1.0.0.3e." = 1.0.0.3e).
const BULLETINS: &[Bulletin] = &[
    Bulletin {
        id: "AMD-SB-7014",
        name: tk!("SMM 锁绕过（Sinkclose）"),
        cve: "CVE-2023-31315",
        severity: "high",
        rows: &[
            Row { cpus: MATISSE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cc", "2024-08-16"), pi("ComboAM4PI", "1.0.0.Ba", "2024-08-16")] },
            Row { cpus: VERMEER, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: PICASSO, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: CEZANNE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: RAPHAEL, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.1", "2024-08-07")] },
            Row { cpus: RAVEN, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: PINNACLE, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: RENOIR, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: PHOENIX, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.1", "2024-08-07")] },
            Row { cpus: PICASSO, mobile: true, pis: &[pi("PicassoPI-FP5", "1.0.1.2", "2024-08-06")] },
            Row { cpus: RENOIR, mobile: true, pis: &[pi("RenoirPI-FP6", "1.0.0.E", "2024-08-07")] },
            Row { cpus: LUCIENNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1", "2024-07-31")] },
            Row { cpus: CEZANNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1", "2024-07-31")] },
            Row { cpus: MENDOCINO, mobile: true, pis: &[pi("MendocinoPI-FT6", "1.0.0.7", "2024-08-01")] },
            Row { cpus: REMBRANDT, mobile: true, pis: &[pi("RembrandtPI-FP7", "1.0.0.B", "2024-07-03")] },
            Row { cpus: PHOENIX, mobile: true, pis: &[pi("PhoenixPI-FP8-FP7", "1.1.0.3", "2024-07-18")] },
            Row { cpus: RAPHAEL, mobile: true, pis: &[pi("DragonRangeFL1", "1.0.0.3e", "2024-07-31")] },
        ],
    },
    Bulletin {
        id: "AMD-SB-7033",
        name: tk!("微码签名校验漏洞（EntrySign）"),
        cve: "CVE-2024-36347",
        severity: "medium",
        rows: &[
            Row { cpus: VERMEER, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: CEZANNE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.EX", "2025-01-22")] },
            Row { cpus: MATISSE, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.D", "2025-01-14"), pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: PICASSO, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.D", "2025-01-14"), pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row {
                cpus: RAPHAEL,
                mobile: false,
                pis: &[pi("ComboAM5PI", "1.0.0.A", "2025-01-07"), pi("ComboAM5PI", "1.1.0.3c", "2025-01-27"), pi("ComboAM5PI", "1.2.0.3", "2025-01-08")],
            },
            Row { cpus: RENOIR, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: PHOENIX, mobile: false, pis: &[pi("ComboAM5PI", "1.1.0.3c", "2025-01-27"), pi("ComboAM5PI", "1.2.0.3", "2025-01-08")] },
            Row { cpus: GRANITE, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.3c", "2025-03-27")] },
            Row { cpus: PICASSO, mobile: true, pis: &[pi("PicassoPI-FP5", "1.0.1.2b", "2025-02-17")] },
            Row { cpus: RENOIR, mobile: true, pis: &[pi("RenoirPI-FP6", "1.0.0.Eb", "2025-01-14")] },
            Row { cpus: LUCIENNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1b", "2024-12-27")] },
            Row { cpus: CEZANNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1b", "2024-12-27")] },
            Row { cpus: MENDOCINO, mobile: true, pis: &[pi("MendocinoPI-FT6", "1.0.0.7b", "2025-01-07")] },
            Row { cpus: REMBRANDT, mobile: true, pis: &[pi("RembrandtPI-FP7", "1.0.0.Bb", "2024-12-26")] },
            Row { cpus: PHOENIX, mobile: true, pis: &[pi("PhoenixPI-FP8-FP7", "1.2.0.0", "2024-12-16")] },
            Row { cpus: RAPHAEL, mobile: true, pis: &[pi("DragonRangeFL1", "1.0.0.3g", "2024-12-18")] },
            Row { cpus: STRIX, mobile: true, pis: &[pi("StrixKrackenPI-FP8", "1.1.0.0b", "2025-03-26")] },
            Row { cpus: STRIX_HALO, mobile: true, pis: &[pi("StrixHaloPI-FP11", "1.0.0.1", "2025-03-20")] },
            Row { cpus: GRANITE, mobile: true, pis: &[pi("FireRangeFL1PI", "1.0.0.0a", "2025-04-23")] },
        ],
    },
];

/// One spelling for a PI program: AMD and board makers write "ComboAm5PI" / "ComboAM5PI" and
/// "Picasso-FP5" / "PicassoPI-FP5". Lower case, letters and digits, every "pi" dropped (also inside
/// "picasso", which is harmless because both sides go through this).
fn program_key(p: &str) -> String {
    p.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().replace("pi", "")
}

/// "1.2.0.3c" -> ([1, 2, 0], 3, "c"): the branch, then one hex digit and an optional patch suffix
/// ("1.2.0.Cc", "1.0.0.Ba", "1.2.0.EX"). After 1.2.0.F AMD went on with 1.2.0.10 (2025-10), .11,
/// .12 …, so two decimal digits are one hex number. None for anything else.
fn pi_version(v: &str) -> Option<([u32; 3], u32, String)> {
    let p: Vec<&str> = v.trim().trim_end_matches('.').split('.').collect();
    if p.len() != 4 {
        return None;
    }
    let branch = [p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?];
    let len = if p[3].len() > 1 && p[3].bytes().take(2).all(|b| b.is_ascii_digit()) { 2 } else { 1 };
    let digit = u32::from_str_radix(p[3].get(..len)?, 16).ok()?;
    let patch = p[3][len..].to_ascii_lowercase();
    patch.chars().all(|c| c.is_ascii_alphabetic()).then_some((branch, digit, patch))
}

/// SMBIOS "09/03/2026" (or already "2026-09-03") -> a date.
pub fn bios_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    // chrono's %Y takes "26" as the year 26: two-digit years go through known::bios_date
    match crate::known::bios_date(s) {
        Some((y, m, d)) => NaiveDate::from_ymd_opt(y as i32, m, d),
        None => NaiveDate::parse_from_str(s, "%Y-%m-%d").ok(),
    }
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// AGESA versions a maker's own BIOS release notes name, for boards whose BIOS writes none where
/// Windows can read it (SMBIOS, ACPI): the fixes are then judged by that version instead of by
/// date. Only from the maker's notes, never guessed; `steps` newest first: from BIOS version on, PI.
struct NotedAgesa {
    /// lower-case parts of the SMBIOS baseboard maker, any one matches
    makers: &'static [&'static str],
    /// SMBIOS baseboard product, exactly
    product: &'static str,
    /// the maker's name as the window shows it
    maker: &'static str,
    program: &'static str,
    steps: &'static [(&'static str, &'static str)],
}

const NOTED_AGESA: &[NotedAgesa] = &[
    // Minisforum BD790i (project code DRFXI): Release_Note.txt in Minisforum's DRFXI_1.17_260828A.7z
    // (read 2026-12-18) lists every BIOS from 0.02 to 1.17 and a PI update only at 1.06
    // ("Update PI1.0.0.3d") and 1.13 ("Update PI 1.0.0.3h", 2025-09-28); the BIOS reports no AGESA
    // string, and the image keeps it compressed (no plain "AGESA!V9" in DRFXI.BIN)
    NotedAgesa { makers: &["meigao", "minisforum", "micro computer (hk)"], product: "DRFXI", maker: "Minisforum", program: "DragonRangeFL1", steps: &[("1.13", "1.0.0.3h"), ("1.06", "1.0.0.3d")] },
];

/// "1.15" -> [1, 15]; None unless every part is a number.
fn bios_number(v: &str) -> Option<Vec<u32>> {
    v.trim().split('.').map(|p| p.parse().ok()).collect()
}

/// The AGESA this board's BIOS carries by its maker's release notes: (PI string, BIOS version it
/// came with, maker). From `NOTED_AGESA`, else from what ASUS's BIOS list said about this very BIOS
/// at the last driver scan (`asus_noted`). None for other boards, unknown BIOS versions and ones
/// older than every step.
fn noted_agesa(board: &Board) -> Option<(String, String, String)> {
    noted_agesa_static(board).or_else(|| asus_noted(board))
}

fn noted_agesa_static(board: &Board) -> Option<(String, String, String)> {
    let maker = board.maker.to_ascii_lowercase();
    let n = NOTED_AGESA.iter().find(|n| board.product.trim() == n.product && n.makers.iter().any(|m| maker.contains(m)))?;
    let have = bios_number(&board.bios_version)?;
    n.steps.iter().find(|(from, _)| bios_number(from).is_some_and(|f| have >= f)).map(|(from, pi)| (format!("{} {}", n.program, pi), from.to_string(), n.maker.to_string()))
}

/// Does this BIOS have the fix? `agesa` is `Board.agesa` ("ComboAm5PI 1.3.0.1d", may be empty).
/// By version when the BIOS's AGESA belongs to a branch AMD lists, or to a newer branch than all of
/// them (and the BIOS is no older than the fix); otherwise by date, where only "older than the fix"
/// is certain. `seen` is the earliest BIOS this PC ran with the same AGESA string (`agesa_seen`):
/// when that one predates the fix, a newer BIOS that kept the AGESA version lacks it too.
fn judge(pis: &[Pi], agesa: &str, bios: Option<NaiveDate>, seen: Option<&Seen>) -> (&'static str, String) {
    let earliest = pis.iter().filter_map(|p| date(p.date)).min();
    // an earlier BIOS with this very AGESA version: the AMD code in it is at least that old
    let first = seen.filter(|_| !agesa.trim().is_empty()).and_then(|s| date(&s.date).map(|d| (d, s))).filter(|(d, _)| bios.is_none_or(|b| *d < b));
    let dated = match (bios, first) {
        (Some(b), Some((f, _))) => Some(b.min(f)),
        (b, f) => b.or(f.map(|(d, _)| d)),
    };
    if let Some((prog, ver)) = agesa.trim().rsplit_once(' ') {
        if let Some(have) = pi_version(ver) {
            let same: Vec<(&Pi, ([u32; 3], u32, String))> = pis.iter().filter(|p| program_key(p.program) == program_key(prog)).filter_map(|p| pi_version(p.version).map(|v| (p, v))).collect();
            if let Some((p, fix)) = same.iter().find(|(_, v)| v.0 == have.0) {
                let ok = (have.0, have.1, &have.2).cmp(&(fix.0, fix.1, &fix.2)) != Ordering::Less;
                return if ok {
                    ("fixed", tr!("AGESA {have} 不低于 AMD 的修复版 {fix}", have = ver, fix = p.version))
                } else {
                    ("missing", tr!("AGESA {have} 低于 AMD 的修复版 {fix}", have = ver, fix = p.version))
                };
            }
            if !same.is_empty() && same.iter().all(|(_, v)| v.0 < have.0) && dated.zip(earliest).is_some_and(|(b, e)| b >= e) {
                return ("fixed", tr!("AGESA {have} 是 AMD 修复版之后的新分支", have = ver));
            }
        }
    }
    if let (Some((f, s)), Some(e)) = (first, earliest) {
        if f < e {
            let (agesa, date, bios, fixed) = (agesa.trim(), f.format("%Y-%m-%d"), &s.bios, e.format("%Y-%m-%d"));
            return ("missing", tr!("AGESA {agesa} 早在 {date} 的 BIOS {bios} 里就有了，那时 AMD 还没发布修复（{fixed}）。这个 BIOS 没换 AGESA 版本，所以也没有这个修复", agesa, date, bios, fixed));
        }
    }
    match (bios, earliest) {
        (Some(b), Some(e)) if b < e => ("missing", tr!("BIOS 日期 {bios} 早于 AMD 发布修复的日期 {fixed}", bios = b.format("%Y-%m-%d"), fixed = e.format("%Y-%m-%d"))),
        (Some(_), Some(_)) if agesa.trim().is_empty() => ("unknown", tr!("BIOS 晚于 AMD 发布修复的日期，但它没有写出 AGESA 版本，没法确认是否已包含")),
        (Some(_), Some(_)) => ("unknown", tr!("AGESA {agesa} 不在 AMD 列出的修复版本里，BIOS 又晚于修复发布的日期，没法确认", agesa = agesa.trim())),
        _ => ("unknown", tr!("BIOS 没有写日期，没法对照")),
    }
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

// ------------------------------------------------------------------ AGESA versions this PC ran
//
// One AGESA version string is one release of AMD's firmware code. Board and laptop makers often
// ship later BIOS versions without a newer AGESA (the G513QY's BIOS 331 of 2023-02 and 335 of
// 2025-12 both carry CezannePI-FP6 1.0.0.3c, read from ASUS's two image files), and such a BIOS
// is dated after AMD's fix without containing it, so the date alone can only say "can't confirm".
// `agesa-seen.json` remembers, per AGESA string, the oldest BIOS this PC ran it with; a BIOS that
// kept a version which already ran before AMD released a fix lacks that fix too. It only works on
// PCs whose BIOS names its AGESA (MSI's SMBIOS type 40 and others); that G513QY names none in
// SMBIOS, ACPI tables or UEFI variables. In `util::private_dir()`: an elevated run trusts only its
// admin-only copy.

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// the BIOS date, YYYY-MM-DD
    pub date: String,
    /// that BIOS's version string
    pub bios: String,
}

const SEEN_FILE: &str = "agesa-seen.json";

fn load_seen(p: &Path) -> BTreeMap<String, Seen> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Note this BIOS under its AGESA string when it is the oldest one seen with it.
fn remember_in(p: &Path, agesa: &str, bios: &str, date: Option<NaiveDate>) {
    let (key, Some(date)) = (agesa.trim(), date) else { return };
    if key.is_empty() {
        return;
    }
    let mut all = load_seen(p);
    let day = date.format("%Y-%m-%d").to_string();
    // the dates are YYYY-MM-DD, so they sort as text
    if all.get(key).is_some_and(|s| s.date <= day) {
        return;
    }
    all.insert(key.to_string(), Seen { date: day, bios: bios.trim().to_string() });
    if let Ok(text) = serde_json::to_vec_pretty(&all) {
        // a freeze must not leave it zero-filled
        let _ = util::write_atomic(p, text);
    }
}

fn seen_path() -> Option<std::path::PathBuf> {
    // unit tests judge by the arguments alone, never by what this PC has seen
    if cfg!(test) {
        return None;
    }
    util::private_dir().map(|d| d.join(SEEN_FILE))
}

/// The oldest BIOS this PC ran with this AGESA version.
fn agesa_seen(agesa: &str) -> Option<Seen> {
    load_seen(&seen_path()?).remove(agesa.trim())
}

/// The fixes this processor needs from its BIOS, and whether this BIOS has them.
pub fn fixes(cpu: &Cpu, board: &Board) -> Vec<Fix> {
    fixes_seen(cpu, board, agesa_seen(&board.agesa).as_ref())
}

fn fixes_seen(cpu: &Cpu, board: &Board, seen: Option<&Seen>) -> Vec<Fix> {
    let mut out = Vec::new();
    let bios = bios_date(&board.bios_date);
    if cpu.vendor.contains("AMD") {
        let noted = if board.agesa.trim().is_empty() { noted_agesa(board).map(|n| n.0) } else { None };
        let agesa = noted.as_deref().unwrap_or(&board.agesa);
        for b in BULLETINS {
            let Some(row) = b.rows.iter().find(|r| r.mobile == cpu.mobile && r.cpus.contains(&(cpu.family, cpu.model))) else { continue };
            let (state, why) = judge(row.pis, agesa, bios, seen);
            out.push(Fix {
                id: b.id.into(),
                name: crate::i18n::t(b.name),
                cve: b.cve.into(),
                severity: b.severity.into(),
                fixed_in: row.pis.iter().map(|p| FixedIn { what: format!("{} {}", p.program, p.version), date: p.date.into() }).collect(),
                state: state.into(),
                why,
                url: format!("https://www.amd.com/en/resources/product-security/bulletin/{}.html", b.id.to_ascii_lowercase()),
            });
        }
    }
    // Intel 13th/14th-gen desktop (Raptor Lake die): the Vmin-shift fix is microcode in the BIOS,
    // 0x12B and then 0x12F (the same facts as the tip in tips.rs)
    if cpu.vendor.contains("Intel") && cpu.family == 6 && cpu.model == 0xB7 && !cpu.mobile {
        let (state, why) = match hex(&cpu.microcode) {
            Some(v) if v >= 0x12F => ("fixed", tr!("微码 {mc} 已包含 Intel 的修复", mc = cpu.microcode)),
            Some(_) => ("missing", tr!("微码 {mc} 低于 Intel 的修复版 0x12F", mc = cpu.microcode)),
            None => ("unknown", tr!("读不到微码版本")),
        };
        out.push(Fix {
            id: "INTEL-VMIN".into(),
            name: tr!("13/14 代酷睿电压过高损坏（Vmin Shift）"),
            cve: String::new(),
            severity: "high".into(),
            fixed_in: vec![FixedIn { what: tr!("微码 {mc}", mc = "0x12F"), date: String::new() }],
            state: state.into(),
            why,
            url: String::new(),
        });
    }
    if cpu.vendor.contains("Intel") {
        // the newest microcode Intel has published for this CPU (tips.rs's table): only a BIOS
        // brings it, and board makers' notes rarely say so
        if let (Some(running), Some((new, y, m))) = (hex(&cpu.microcode), crate::tips::newest_intel_microcode(cpu.family, cpu.model, cpu.stepping)) {
            let (state, why) = if running >= new {
                ("fixed", tr!("微码 {mc} 不低于 Intel 发布的最新版", mc = cpu.microcode))
            } else {
                ("missing", tr!("这台电脑的微码是 {mc}", mc = cpu.microcode))
            };
            out.push(Fix {
                id: "INTEL-UCODE".into(),
                name: tr!("Intel 最新微码里的安全和稳定性修复"),
                cve: String::new(),
                severity: String::new(),
                fixed_in: vec![FixedIn { what: tr!("微码 {mc}", mc = format!("0x{new:X}")), date: format!("{y}-{m:02}") }],
                state: state.into(),
                why,
                url: "https://github.com/intel/Intel-Linux-Processor-Microcode-Data-Files/blob/main/releasenote.md".into(),
            });
        }
        // Intel's ME 16.1 advisories (600 / 700 series chipsets, known.rs's table): fixed by the
        // board maker's BIOS or ME update; every one needs local admin rights first, so no rating
        if let Some(patch) = crate::known::csme_161_patch(&board.me_version) {
            for &(fix, adv, date) in crate::known::CSME_161 {
                let (state, why) = if patch >= fix {
                    ("fixed", tr!("ME 固件 {v} 已包含", v = board.me_version.trim()))
                } else {
                    ("missing", tr!("ME 固件是 {v}：修复随主板厂商的 BIOS 或 ME 更新工具提供", v = board.me_version.trim()))
                };
                out.push(Fix {
                    id: adv.into(),
                    name: tr!("Intel 管理引擎（ME）固件安全漏洞"),
                    cve: String::new(),
                    severity: String::new(),
                    fixed_in: vec![FixedIn { what: format!("ME 16.1.{fix}"), date: date.into() }],
                    state: state.into(),
                    why,
                    url: format!("https://www.intel.com/content/www/us/en/security-center/advisory/{}.html", adv.to_ascii_lowercase()),
                });
            }
        }
    }
    out
}

// ------------------------------------------------------------------ Windows' firmware records

/// The system firmware's entry in the EFI System Resource Table, as Windows copies it to the
/// registry (`HKLM\HARDWARE\UEFI\ESRT\{guid}`, Type 1 = system firmware). Readable without admin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Esrt {
    /// lower case, no braces
    pub guid: String,
    pub version: u32,
    pub lowest: u32,
    pub last_version: u32,
    pub last_status: u32,
}

impl Esrt {
    /// Does the GUID name this firmware? Some boards leave it all zeros: the ASRock X870E Taichi OCF
    /// (BIOS 1.03, 2026-12-20) lists its system firmware as {00000000-0000-0000-0000-000000000000},
    /// and so does a CHUWI tablet's capsule in the Update Catalog, which a search by that GUID found
    /// and compared with the ASRock BIOS as if it were this PC's.
    pub fn names_firmware(&self) -> bool {
        self.guid.len() == 36 && self.guid.chars().any(|c| c.is_ascii_hexdigit() && c != '0')
    }
}

pub fn esrt_system() -> Option<Esrt> {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\UEFI\ESRT").ok()?;
    for name in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey(&name) else { continue };
        let get = |n: &str| k.get_value::<u32, _>(n).unwrap_or(0);
        if get("Type") != 1 {
            continue;
        }
        let guid = name.trim_matches(['{', '}']).to_ascii_lowercase();
        if guid.len() != 36 {
            continue;
        }
        return Some(Esrt { guid, version: get("Version"), lowest: get("LowestSupportedVersion"), last_version: get("LastAttemptVersion"), last_status: get("LastAttemptStatus") });
    }
    None
}

/// UEFI's LAST_ATTEMPT_STATUS codes, as the user can act on them.
fn attempt_text(e: &Esrt) -> String {
    // Windows keeps the last attempt's status until the next capsule update: a BIOS that is now at
    // or past the version that failed (flashed later, by Windows or by hand) settled it
    if e.last_status == 0 || (e.last_version != 0 && e.version >= e.last_version) {
        return String::new();
    }
    let why = match e.last_status {
        1 => tr!("固件没有接受这次更新"),
        2 => tr!("固件的空间或内存不够"),
        3 => tr!("版本不对（比现在的旧，或者不适用于这台电脑）"),
        4 => tr!("更新文件的格式不对"),
        5 => tr!("签名校验没有通过"),
        6 => tr!("更新时没插电源"),
        7 => tr!("电池电量不够"),
        s => tr!("状态码 {s}", s),
    };
    tr!("Windows 上次更新 BIOS（固件版本 {v}）没有成功：{why}", v = e.last_version, why)
}

/// The board maker's own BIOS flash tool (in the BIOS setup, from a FAT32 USB stick).
fn flash_tool(board: &Board) -> &'static str {
    if board.laptop {
        return "";
    }
    let m = board.maker.to_ascii_lowercase();
    if m.contains("micro-star") || m.contains("msi") {
        "M-Flash"
    } else if m.contains("asus") {
        "EZ Flash"
    } else if m.contains("gigabyte") {
        "Q-Flash"
    } else if m.contains("asrock") {
        "Instant Flash"
    } else {
        ""
    }
}

pub fn firmware(cpu: &Cpu, board: &Board, sm: &[Sm]) -> Firmware {
    let d = bios_date(&board.bios_date);
    if cpu.vendor.contains("AMD") {
        if let Some(p) = seen_path() {
            remember_in(&p, &board.agesa, &board.bios_version, d);
        }
    }
    let esrt = esrt_system().unwrap_or_default();
    let (sys_maker, sys_model) = crate::hw::system_id(sm);
    let brand_pc = crate::drivers::brand_pc_maker(&board.maker, &sys_maker);
    let (site_label, site_url, model) = match crate::drivers::board_link(&board.maker, &sys_maker, &board.product, &sys_model) {
        // the model the maker's page knows: the board product, or the name for a project code (Minisforum)
        Some((label, url, search)) => (label, url.replace("/helpdesk_download/", "/helpdesk_bios/"), if brand_pc { sys_model } else if search.is_empty() { board.product.clone() } else { search }),
        None => Default::default(),
    };
    Firmware {
        date: d.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
        age_days: d.map(|d| (chrono::Local::now().date_naive() - d).num_days().max(0)).unwrap_or(-1),
        fixes: fixes(cpu, board),
        last_attempt: attempt_text(&esrt),
        esrt_guid: esrt.guid,
        esrt_version: esrt.version,
        flash_tool: flash_tool(board).into(),
        site_label,
        site_url,
        model,
        brand_pc,
        ..noted_fields(cpu, board)
    }
}

fn noted_fields(cpu: &Cpu, board: &Board) -> Firmware {
    match noted_agesa(board).filter(|_| cpu.vendor.contains("AMD") && board.agesa.trim().is_empty()) {
        Some((pi, since, maker)) => Firmware {
            agesa_noted_by: tr!("这块主板的 BIOS 不写出 AGESA 版本。按 {maker} 的 BIOS 更新说明，BIOS {since} 起带 {pi}，上面的对照按这个版本判断。", maker = maker.as_str(), since = since.as_str(), pi = pi.as_str()),
            agesa_noted: pi,
            ..Default::default()
        },
        None => Firmware::default(),
    }
}

/// After a driver scan learnt the running BIOS's AGESA from the maker's notes (`asus-agesa.json`):
/// the fixes and the noted AGESA of an earlier hardware read judged again. True when that changed.
pub fn refresh_noted(cpu: &Cpu, board: &Board, f: &mut Firmware) -> bool {
    let n = noted_fields(cpu, board);
    if n.agesa_noted == f.agesa_noted {
        return false;
    }
    f.fixes = fixes(cpu, board);
    f.agesa_noted = n.agesa_noted;
    f.agesa_noted_by = n.agesa_noted_by;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amd(family: u32, model: u32, mobile: bool) -> Cpu {
        Cpu { vendor: "AuthenticAMD".into(), family, model, mobile, ..Default::default() }
    }

    fn board(agesa: &str, date: &str) -> Board {
        Board { agesa: agesa.into(), bios_date: date.into(), ..Default::default() }
    }

    fn states(f: &[Fix]) -> Vec<(&str, &str)> {
        f.iter().map(|x| (x.id.as_str(), x.state.as_str())).collect()
    }

    #[test]
    fn minisforum_notes_name_the_agesa() {
        let b = |v: &str| Board { maker: "Meigao Innovation Technology (Shen Zhen) Co., Ltd".into(), product: "DRFXI".into(), bios_version: v.into(), bios_date: "01/05/2026".into(), ..Default::default() };
        let cpu = amd(0x19, 0x61, true);
        assert_eq!(noted_agesa(&b("1.15")).map(|n| (n.0, n.1)), Some(("DragonRangeFL1 1.0.0.3h".to_string(), "1.13".to_string())));
        assert_eq!(noted_agesa(&b("1.12")).map(|n| n.0), Some("DragonRangeFL1 1.0.0.3d".to_string()));
        assert_eq!(noted_agesa(&b("1.05")), None);
        assert_eq!(noted_agesa(&b("1.0")), None);
        // BIOS 1.15 carries PI 1.0.0.3h: both Dragon Range fixes (3e, 3g) by version, not "can't confirm"
        let f = fixes_seen(&cpu, &b("1.15"), None);
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|x| x.state == "fixed"), "{f:?}");
        // 1.12 kept 1.0.0.3d from 1.06 although it is dated after AMD's Sinkclose fix
        let mut old = b("1.12");
        old.bios_date = "02/13/2025".into();
        assert!(fixes_seen(&cpu, &old, None).iter().all(|x| x.state == "missing"));
        // a BIOS that names its own AGESA wins, and other boards get nothing
        let mut own = b("1.15");
        own.agesa = "DragonRangeFL1 1.0.0.3d".into();
        assert!(fixes_seen(&cpu, &own, None).iter().all(|x| x.state == "missing"));
        let other = Board { maker: "ASUSTeK COMPUTER INC.".into(), product: "DRFXI".into(), bios_version: "1.15".into(), ..Default::default() };
        assert_eq!(noted_agesa(&other), None);
    }

    #[test]
    fn an_all_zero_esrt_guid_names_no_firmware() {
        let e = |g: &str| Esrt { guid: g.into(), version: 62, ..Default::default() };
        // ASRock X870E Taichi OCF, BIOS 1.03 (2026-12-20)
        assert!(!e("00000000-0000-0000-0000-000000000000").names_firmware());
        assert!(!e("").names_firmware());
        // MSI MS-15M4 laptop firmware
        assert!(e("1822d7f8-1a2b-4c3d-8e9f-0123456789ab").names_firmware());
    }

    #[test]
    fn agesa_from_smbios() {
        // MSI B850M POWER, SMBIOS type 40 (2026-12-17)
        assert_eq!(crate::hw::agesa_text("AGESA!V9 ComboAm5PI 1.3.0.1d").as_deref(), Some("ComboAm5PI 1.3.0.1d"));
        assert_eq!(crate::hw::agesa_text("AGESA V9 CezannePI-FP6 1.0.1.1").as_deref(), Some("CezannePI-FP6 1.0.1.1"));
        assert_eq!(crate::hw::agesa_text("AGESA!V9 ComboAm4v2PI 1.2.0.Cc").as_deref(), Some("ComboAm4v2PI 1.2.0.Cc"));
        assert_eq!(crate::hw::agesa_text("To be filled by O.E.M."), None);
        assert_eq!(crate::hw::agesa_text("AGESA!V9"), None);
    }

    #[test]
    fn pi_versions_and_programs() {
        assert_eq!(pi_version("1.2.0.3c"), Some(([1, 2, 0], 3, "c".into())));
        assert_eq!(pi_version("1.2.0.Cc"), Some(([1, 2, 0], 12, "c".into())));
        assert_eq!(pi_version("1.0.0.3e."), Some(([1, 0, 0], 3, "e".into())));
        assert_eq!(pi_version("1.2.0"), None);
        assert!(pi_version("1.2.0.9") < pi_version("1.2.0.A"));
        assert!(pi_version("1.2.0.3") < pi_version("1.2.0.3c"));
        // past F
        assert_eq!(pi_version("1.2.0.12"), Some(([1, 2, 0], 0x12, "".into())));
        assert_eq!(pi_version("1.2.0.10a"), Some(([1, 2, 0], 0x10, "a".into())));
        assert!(pi_version("1.2.0.F") < pi_version("1.2.0.10") && pi_version("1.2.0.10") < pi_version("1.2.0.13"));
        assert_eq!((pi_version("1.2.0.100"), pi_version("1.2.0."), pi_version("1.2.0.é")), (None, None, None));
        let am4 = [pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")];
        assert_eq!(judge(&am4, "ComboAm4v2PI 1.2.0.12", date("2026-08-27"), None).0, "fixed");
        assert_eq!(program_key("ComboAm5PI"), program_key("ComboAM5PI"));
        assert_eq!(program_key("Picasso-FP5"), program_key("PicassoPI-FP5"));
        assert_ne!(program_key("ComboAM4PI"), program_key("ComboAM4v2PI"));
    }

    #[test]
    fn this_8700g() {
        // Ryzen 7 8700G (Phoenix, family 19h model 75h) on the MSI B850M POWER, BIOS 1.A3A
        let f = fixes(&amd(0x19, 0x75, false), &board("ComboAm5PI 1.3.0.1d", "09/03/2026"));
        assert_eq!(states(&f), [("AMD-SB-7014", "fixed"), ("AMD-SB-7033", "fixed")]);
        assert!(f[0].why.contains("1.3.0.1d"), "{}", f[0].why);
        assert_eq!(f[1].fixed_in.len(), 2);
    }

    #[test]
    fn same_branch_is_compared_by_version() {
        let phoenix = amd(0x19, 0x75, false);
        // 1.2.0.0 is below both fixes on its branch
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.2.0.0", "06/01/2024"))), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        // 1.2.0.2b: Sinkclose fixed (1.2.0.1), EntrySign not yet (1.2.0.3), whatever the date says
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.2.0.2b", "12/20/2024"))), [("AMD-SB-7014", "fixed"), ("AMD-SB-7033", "missing")]);
        // the 1.1.0 branch: EntrySign's 1.1.0.3c is listed; Sinkclose names only 1.2.0.1, so the
        // date decides, and a 2025 BIOS can't be called fixed or missing
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.1.0.3c", "02/10/2025"))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "fixed")]);
    }

    #[test]
    fn newer_branch_needs_a_date_after_the_fix() {
        let granite = amd(0x1A, 0x44, false);
        assert_eq!(states(&fixes(&granite, &board("ComboAm5PI 1.3.0.0", "05/01/2025"))), [("AMD-SB-7033", "fixed")]);
        // a newer branch but a BIOS from before the fix: not trusted
        assert_eq!(states(&fixes(&granite, &board("ComboAm5PI 1.3.0.0", "01/01/2025"))), [("AMD-SB-7033", "missing")]);
        // a later BIOS that kept an AGESA this PC already ran before the fix: not trusted either
        let seen = Seen { date: "2024-12-01".into(), bios: "1.A0".into() };
        assert_eq!(states(&fixes_seen(&granite, &board("ComboAm5PI 1.3.0.0", "05/01/2025"), Some(&seen))), [("AMD-SB-7033", "missing")]);
    }

    #[test]
    fn a_kept_agesa_keeps_the_missing_fix() {
        // ROG Strix G513QY (Ryzen 9 5980HX): BIOS 335 of 2025-12-24 still carries the AGESA that 331
        // of 2023-02-24 had, older than both of AMD's fixes for Cezanne FP6
        let cezanne = amd(0x19, 0x50, true);
        let b335 = board("CezannePI-FP6 1.0.0.3c", "12/24/2025");
        // by its date alone the newer BIOS can't be judged
        assert_eq!(states(&fixes_seen(&cezanne, &b335, None)), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
        let seen = Seen { date: "2023-02-24".into(), bios: "G513QY.331".into() };
        let f = fixes_seen(&cezanne, &b335, Some(&seen));
        assert_eq!(states(&f), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        assert!(f[0].why.contains("1.0.0.3c") && f[0].why.contains("G513QY.331") && f[0].why.contains("2023-02-24"), "{}", f[0].why);
        // first seen with this very BIOS, or only after the fix: nothing more is known
        let same = Seen { date: "2025-12-24".into(), bios: "G513QY.335".into() };
        assert_eq!(states(&fixes_seen(&cezanne, &b335, Some(&same))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
        let later = Seen { date: "2025-03-01".into(), bios: "G513QY.333".into() };
        assert_eq!(states(&fixes_seen(&cezanne, &b335, Some(&later))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
        // the AGESA version itself still decides on a branch AMD lists
        let phoenix = amd(0x19, 0x75, false);
        let f = fixes_seen(&phoenix, &board("ComboAm5PI 1.2.0.2b", "03/01/2025"), Some(&Seen { date: "2024-01-01".into(), bios: "x".into() }));
        assert_eq!(states(&f), [("AMD-SB-7014", "fixed"), ("AMD-SB-7033", "missing")]);
    }

    #[test]
    fn remembers_the_oldest_bios_per_agesa() {
        let p = std::env::temp_dir().join(format!("rigwise-agesa-seen-{}-{}.json", std::process::id(), chrono::Utc::now().timestamp_micros()));
        let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
        remember_in(&p, "CezannePI-FP6 1.0.0.3c", "G513QY.331", day("2023-02-24"));
        // a later BIOS with the same AGESA doesn't replace the older one, an older one does
        remember_in(&p, "CezannePI-FP6 1.0.0.3c", "G513QY.335", day("2025-12-24"));
        assert_eq!(load_seen(&p).get("CezannePI-FP6 1.0.0.3c"), Some(&Seen { date: "2023-02-24".into(), bios: "G513QY.331".into() }));
        remember_in(&p, " CezannePI-FP6 1.0.0.3c ", "G513QY.318", day("2022-06-01"));
        assert_eq!(load_seen(&p).get("CezannePI-FP6 1.0.0.3c").map(|s| s.bios.as_str()), Some("G513QY.318"));
        // nothing to remember without an AGESA string or a date
        remember_in(&p, "", "X", day("2020-01-01"));
        remember_in(&p, "ComboAm5PI 1.3.0.1d", "1.A3A", None);
        assert_eq!(load_seen(&p).len(), 1);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn by_date_without_agesa() {
        // Raphael desktop, an old BIOS that names no AGESA
        assert_eq!(states(&fixes(&amd(0x19, 0x61, false), &board("", "10/01/2023"))), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        // the same die in a laptop is Dragon Range, with its own firmware
        let f = fixes(&amd(0x19, 0x61, true), &board("", "08/15/2024"));
        assert_eq!(states(&f), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "missing")]);
        assert_eq!(f[0].fixed_in[0].what, "DragonRangeFL1 1.0.0.3e");
        // Ryzen 9 5980HX laptop (Cezanne FP6): a December 2024 BIOS is after Sinkclose, before EntrySign
        assert_eq!(states(&fixes(&amd(0x19, 0x50, true), &board("", "12/01/2024"))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "missing")]);
        // no date at all
        assert_eq!(states(&fixes(&amd(0x19, 0x21, false), &board("", ""))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
    }

    #[test]
    fn only_the_same_program_is_compared() {
        // Matisse on a ComboAM4v2PI board: compared with that program's fix (1.2.0.Cc), not ComboAM4PI's
        let f = fixes(&amd(0x17, 0x71, false), &board("ComboAM4v2PI 1.2.0.B", "03/01/2024"));
        assert_eq!(states(&f), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        assert!(f[0].why.contains("1.2.0.Cc"), "{}", f[0].why);
        // Vermeer's fixes are all ComboAM4v2PI: a ComboAM4PI BIOS goes by its date
        let f = fixes(&amd(0x19, 0x21, false), &board("ComboAM4PI 1.0.0.9", "03/01/2025"));
        assert_eq!(states(&f), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
    }

    #[test]
    fn intel_and_unknown_processors() {
        let mut i = Cpu { vendor: "GenuineIntel".into(), family: 6, model: 0xB7, microcode: "0x12B".into(), ..Default::default() };
        assert_eq!(states(&fixes(&i, &board("", "01/01/2025"))), [("INTEL-VMIN", "missing")]);
        i.microcode = "0x12F".into();
        assert_eq!(states(&fixes(&i, &board("", "01/01/2025"))), [("INTEL-VMIN", "fixed")]);
        i.mobile = true;
        assert!(fixes(&i, &board("", "01/01/2025")).is_empty());
        // the 13900KS: B0 stepping 1, microcode 0x12F, ME 16.1.38.2676 (ASUS BIOS 4505)
        let ks = Cpu { vendor: "GenuineIntel".into(), family: 6, model: 0xB7, stepping: 1, microcode: "0x12F".into(), ..Default::default() };
        let mut b = board("", "11/29/2025");
        b.me_version = "16.1.38.2676".into();
        let f = fixes(&ks, &b);
        assert_eq!(states(&f), [("INTEL-VMIN", "fixed"), ("INTEL-UCODE", "missing"), ("INTEL-SA-01280", "fixed"), ("INTEL-SA-01315", "missing"), ("INTEL-SA-01372", "missing")]);
        assert_eq!(f[1].fixed_in[0].what, "微码 0x137");
        assert_eq!(f[4].fixed_in[0].what, "ME 16.1.42");
        // ASUS 4601 / 4701 carry ME 16.1.40.2765; no ME 16.1 (or none readable): no ME rows
        b.me_version = "16.1.40.2765".into();
        assert_eq!(states(&fixes(&ks, &b))[3..], [("INTEL-SA-01315", "fixed"), ("INTEL-SA-01372", "missing")]);
        b.me_version = "15.0.45.2552".into();
        assert_eq!(fixes(&ks, &b).len(), 2);
        b.me_version.clear();
        assert_eq!(fixes(&ks, &b).len(), 2);
        // a model the bulletins don't list
        assert!(fixes(&amd(0x1A, 0x99, false), &board("", "01/01/2025")).is_empty());
    }

    #[test]
    fn esrt_failures_say_why() {
        assert_eq!(attempt_text(&Esrt { last_status: 0, ..Default::default() }), "");
        // a failure that a later flash settled (now at 0x4701, the failed attempt was 0x4601)
        assert_eq!(attempt_text(&Esrt { version: 0x4701, last_version: 0x4601, last_status: 1, ..Default::default() }), "");
        let t = attempt_text(&Esrt { last_version: 402, last_status: 6, ..Default::default() });
        assert!(t.contains("402") && t.contains("没插电源"), "{t}");
    }

    #[test]
    fn dates() {
        assert_eq!(bios_date("09/03/2026"), NaiveDate::from_ymd_opt(2026, 9, 3));
        assert_eq!(bios_date("2026-09-03"), NaiveDate::from_ymd_opt(2026, 9, 3));
        assert_eq!(bios_date(""), None);
    }

    #[test]
    fn versions_dates_and_ages() {
        assert_eq!(ver_num("G513QY.331"), Some(331));
        assert_eq!(ver_num("4701"), Some(4701));
        assert_eq!(ver_num("0407"), Some(407));
        assert_eq!(ver_num("1.12.0"), None);
        assert_eq!(ver_num("1.15"), None);
        // a NUC's: 1435 is the time it was built
        assert_eq!(ver_num("RVMTL357.0047.2025.0113.1435"), None);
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
        assert!(!s.update_available && s.current && s.how.is_empty() && !s.note.is_empty());

        // a test BIOS above everything listed: neither behind nor "the newest"
        let mut s = BiosStatus { installed: "G513QY.336".into(), ..Default::default() };
        compare(&mut s, &list);
        assert!(!s.update_available && !s.current && s.note.contains("G513QY.336") && s.note.contains("335"), "{}", s.note);
        // a NUC's version can't be read as a number
        let mut s = BiosStatus { installed: "RVMTL357.0047.2025.0113.1435".into(), ..Default::default() };
        compare(&mut s, &list);
        assert!(!s.update_available && !s.current && !s.note.is_empty());

        // an older one that has a Windows updater
        let mut s = BiosStatus { installed: "G513QY.320".into(), ..Default::default() };
        compare(&mut s, &list[..1]);
        assert!(s.update_available && s.latest == "331" && !s.how.contains("EZ Flash"));

        let fail: serde_json::Value = serde_json::from_str(r#"{"Result":null,"Status":"FAIL","Message":"FAIL"}"#).unwrap();
        assert!(parse_asus(&fail).is_empty());
    }

    /// ASUS's answer for the ROG STRIX B650E-I GAMING WIFI on 2026-12-22 (shortened): 4017 and 3886
    /// are "Beta Version" there. A test version is shown, never offered as the update.
    #[test]
    fn asus_test_versions() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"Result":{"Obj":[{"Name":"BIOS","Files":[
              {"Version":"4017","ReleaseDate":"2026/12/10","IsRelease":"0","Description":"\"Updated AGESA to ComboAM5 PI 1.3.0.1f PatchA for stability and compatibility improvements. <br/>Before running"},
              {"Version":"4005","ReleaseDate":"2026/10/27","IsRelease":"1","Description":"\"1. Update to AGESA ComboAM5 PI 1.3.0.1d.<br/>2. Enhanced memory performance"},
              {"Version":"3886","ReleaseDate":"2026/07/02","IsRelease":"0","Description":"\"Updated AGESA ComboAM5 PI 1.3.0.1b Patch A to support TSME"},
              {"Version":"3881","ReleaseDate":"2026/06/29","IsRelease":"1","Description":"\"1.Improved system stability."},
              {"Version":"3602","ReleaseDate":"2025/11/20","IsRelease":"1","Description":"1.Update AGESA ComboAM5 PI 1.2.7.0."}]}]},"Status":"SUCCESS"}"#,
        )
        .unwrap();
        let list = parse_asus(&v);
        let run = |installed: &str, list: &[AsusBios]| {
            let mut s = BiosStatus { installed: installed.into(), ..Default::default() };
            compare(&mut s, list);
            s
        };
        let s = run("3602", &list);
        assert!(s.update_available && !s.current);
        assert_eq!((s.latest.as_str(), s.beta.as_str(), s.beta_date.as_str(), s.beta_agesa.as_str()), ("4005", "4017", "2026-12-10", "ComboAM5PI 1.3.0.1f"));
        let s = run("4005", &list);
        assert!(s.current && !s.update_available && s.beta == "4017");
        // the test version runs: nothing newer, and it isn't called the newest official one
        let s = run("4017", &list);
        assert!(s.current && !s.update_available && s.beta.is_empty() && s.note.contains("4005"), "{}", s.note);
        // an old test version is behind the official one like any other
        assert!(run("3886", &list).update_available);
        // the official version that followed replaces a test version
        assert_eq!(run("3602", &list[1..]).beta, "");
        // only a test version listed: shown, with nothing claimed about official ones
        let s = run("3602", &list[..1]);
        assert!(s.beta == "4017" && s.latest.is_empty() && !s.current && !s.update_available);
        // 3886's own notes count while it runs, not for an official version
        assert_eq!(asus_agesa(&list, "3886"), Some(("ComboAM5PI 1.3.0.1b".into(), "3886".into())));
        assert_eq!(asus_agesa(&list, "3881"), Some(("ComboAM5PI 1.2.7.0".into(), "3602".into())));
    }

    /// ASUS's notes for the ROG CROSSHAIR X670E EXTREME (GetPDBIOS, 2026-12-20, shortened): every
    /// AGESA update is named, and the ECC-UDIMM sentence about 1.3.0.0 hangs under older notes too.
    #[test]
    fn asus_notes_name_the_agesa() {
        let ecc = "Starting from AGESA ComboAM5 PI 1.3.0.0, ECC-UDIMM memory speed will be limited to 5200 MT/s when paired with 9000 series CPUs.";
        let file = |v: &str, notes: String| format!(r#"{{"Version":"{v}","ReleaseDate":"2026/01/01","IsRelease":"1","Description":{}}}"#, serde_json::to_string(&notes).unwrap());
        let v: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"Result":{{"Obj":[{{"Name":"BIOS","Files":[{}]}}]}},"Status":"SUCCESS"}}"#,
            [
                file("4104", "\"1.Updated AGESA to ComboAM5 PI 1.3.0.1f PatchA for stability and compatibility improvements.<br><br>Before running the USB BIOS Flashback tool, please rename the BIOS file (CX670EE.CAP) using BIOSRenamer.\"".into()),
                file("4003", "\"1.Update to AGESA ComboAM5 PI 1.3.0.1d.<br>2.Enhanced memory performance.\"".into()),
                file("3902", "\"1. Updated AGESA ComboAM5 PI 1.3.0.1b Patch A to support the GNR Transparent Secure Memory Encryption (TSME) feature.<br>2. Enhanced memory performance, system stability, and compatibility with CXMT memory chips.\"".into()),
                file("3850", "\"1.Improved system stability.\"".into()),
                file("3513", format!("\"1.AGESA updated to ComboAM5 PI_Pre1.3.0.0 for better security.<br>2.Enhanced system performance and stability.\" | {ecc}")),
                file("3205", format!("\"1.Updated AGESA to ComboAM5 PI 1.2.0.3f.<br>2.Enhanced system performance.\" | {ecc}")),
            ]
            .join(",")
        ))
        .unwrap();
        let list = parse_asus(&v);
        assert_eq!(list.len(), 6);
        assert_eq!(asus_agesa(&list, "3902"), Some(("ComboAM5PI 1.3.0.1b".into(), "3902".into())));
        assert_eq!(asus_agesa(&list, "4104"), Some(("ComboAM5PI 1.3.0.1f".into(), "4104".into())));
        // a BIOS whose notes don't change the AGESA keeps the one before, unless that change was
        // to a pre-release (3513), which no bulletin lists: then nothing is known
        assert_eq!(asus_agesa(&list, "3850"), None);
        assert_eq!(asus_agesa(&list, "3513"), None);
        let no_pre: Vec<AsusBios> = list.iter().filter(|b| b.version != "3513").cloned().collect();
        assert_eq!(asus_agesa(&no_pre, "3850"), Some(("ComboAM5PI 1.2.0.3f".into(), "3205".into())));
        // the ECC sentence names no update; a version ASUS doesn't list = nothing known
        assert_eq!(asus_agesa(&list, "3205"), Some(("ComboAM5PI 1.2.0.3f".into(), "3205".into())));
        assert_eq!(asus_agesa(&list, "3801"), None);
        assert_eq!(agesa_in_notes(ecc), None);
        assert_eq!(agesa_in_notes("1.Update AGESA ComboAM5 PI 1.3.0.1."), Some("ComboAM5PI 1.3.0.1".into()));
        assert_eq!(agesa_in_notes("Update AGESA to ComboAm5PI 1.2.0.3c"), Some("ComboAm5PI 1.2.0.3c".into()));
        // ASUS's AM4 boards
        assert_eq!(agesa_in_notes("1. Update AGESA version to ComboV2PI 1.2.0.B"), Some("ComboAM4v2PI 1.2.0.B".into()));
        assert_eq!(agesa_in_notes("Update AGESA to ComboV2 PI 1.2.0.12"), Some("ComboAM4v2PI 1.2.0.12".into()));
        assert_eq!(agesa_in_notes("Updated AMD AM4 AGESA V2 PI 1.2.0.0"), Some("ComboAM4v2PI 1.2.0.0".into()));
        assert_eq!(agesa_in_notes("Update AGESA ComboAM4v2PI 1.2.0.Cb"), Some("ComboAM4v2PI 1.2.0.Cb".into()));
        // ASUS's older wording; a version without its program, or with five parts, says nothing
        assert_eq!(agesa_in_notes("2.Update AGESA Version to Combo AM5 PI 1.2.0.2a: Enhance compatibility"), Some("ComboAM5PI 1.2.0.2a".into()));
        assert_eq!(agesa_update("\"1.Updated AGESA to PI 1.2.0.3a Patch A. Please update the chipset driver"), Some(None));
        assert_eq!(agesa_update("1.Updated with AMD AGESA PI 1.2.0.2."), Some(None));
        assert_eq!(agesa_update("1.Update AGESA version to Combo AM5 PI 1.0.0.7.a"), Some(None));
        assert_eq!(agesa_update("1.Improved system stability."), None);

        // judged by that version: the 9800X3D (Granite Ridge, 1Ah model 44h) on BIOS 3902 of 2026-07-13
        let board = Board { maker: "ASUSTeK COMPUTER INC.".into(), product: "ROG CROSSHAIR X670E EXTREME".into(), bios_version: "3902".into(), bios_date: "07/13/2026".into(), ..Default::default() };
        let noted = AsusNoted { product: board.product.clone(), bios: "3902".into(), agesa: "ComboAM5PI 1.3.0.1b".into(), since: "3902".into() };
        let (pi, since, maker) = asus_noted_for(&noted, &board).unwrap();
        assert_eq!((pi.as_str(), since.as_str(), maker.as_str()), ("ComboAM5PI 1.3.0.1b", "3902", "ASUS"));
        let (state, why) = judge(&[Pi { program: "ComboAM5PI", version: "1.2.0.3c", date: "2025-03-27" }], &pi, bios_date(&board.bios_date), None);
        assert_eq!(state, "fixed", "{why}");
        // another BIOS version or board: not used
        assert!(asus_noted_for(&noted, &Board { bios_version: "4104".into(), ..board.clone() }).is_none());
        assert!(asus_noted_for(&noted, &Board { maker: "Micro-Star International Co., Ltd.".into(), ..board }).is_none());
    }
}

#[cfg(test)]
mod live {
    /// Prints what the BIOS card and the tips get on this PC.
    /// `cargo test --lib live_bios -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bios() {
        let sm = crate::hw::smbios();
        let cpu = crate::hw::cpu(&sm);
        let h = crate::hw::info();
        println!("cpu {} family {:#x} model {:#x} mobile {} microcode {}", cpu.name, cpu.family, cpu.model, cpu.mobile, cpu.microcode);
        println!("board {} {} | BIOS {} {} {} | AGESA {:?}", h.board.maker, h.board.product, h.board.bios_vendor, h.board.bios_version, h.board.bios_date, h.board.agesa);
        println!("esrt {:?}", super::esrt_system());
        println!("{:#?}", h.bios);
    }

    /// Network, read-only: the maker's newest BIOS as the card gets it (ASUS only).
    /// `cargo test --lib live_bios_newest -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bios_newest() {
        let s = super::check();
        println!("{s:#?}");
        // what each listed version's notes say about the AGESA (ASUS only)
        if s.exact {
            let list = super::asus_lookup(&s.model).unwrap_or_default();
            for b in &list {
                println!("{:>6} {} windows={} update={:?} carries={:?}", b.version, b.date, b.windows, super::agesa_update(&b.notes), super::asus_agesa(&list, &b.version).map(|x| x.0));
                if std::env::var("RIGWISE_BIOS_NOTES").is_ok() {
                    for l in b.notes.lines().filter(|l| l.to_ascii_lowercase().contains("agesa")) {
                        println!("         | {}", l.trim());
                    }
                }
            }
        }
    }
}
