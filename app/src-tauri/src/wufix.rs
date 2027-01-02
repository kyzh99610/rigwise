//! Smarter Windows Update: failure history with explained error codes, a health check,
//! one-click repairs (reset update components, re-enable services, fix the clock, reset the
//! WinHTTP proxy, clear update policies) and installing an update straight from Microsoft's
//! official Update Catalog with DISM when Windows Update itself keeps failing.

use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use winreg::enums::*;
use winreg::RegKey;

use windows::core::Interface;
use windows::Win32::System::UpdateAgent::*;

use crate::apps::ItemResult;
use crate::defender;
use crate::drivers;
use crate::progress::Reporter;
use crate::repair;
use crate::settings::Settings;
use crate::system;
use crate::util::{self, fmt_size, log, percent_in, sub_dir};
use crate::trust;
use crate::verify::{self, SigState};
use crate::wu;
use crate::wuerr::{self, ErrInfo};

// ------------------------------------------------------------------ history

#[derive(Serialize, Clone, Debug)]
pub struct HistoryItem {
    pub title: String,
    pub kb: String,
    pub date: String,
    pub ok: bool,
    pub result: String,
    pub code: String,
    pub operation: String,
    /// still running or waiting for the restart (`result` is "进行中"): logic uses this, never the text
    #[serde(skip)]
    pub in_progress: bool,
    /// an install, not an uninstall
    #[serde(skip)]
    pub install: bool,
    /// when Windows Update recorded it (Unix seconds, UTC)
    #[serde(skip)]
    pub when: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Failing {
    pub kb: String,
    pub title: String,
    pub date: String,
    pub attempts: u32,
    pub explain: ErrInfo,
    /// a Microsoft Store app (updated through the Store, not with KB packages)
    pub store_app: bool,
    /// Windows' servicing stack took the package after the failure and only waits for a restart to
    /// finish it (Setup log, `cbs_after`): nothing to repair, restart the PC
    pub restart_pending: bool,
    /// Defender's definitions, which Windows updates by itself several times a day
    pub definitions: bool,
    /// a driver, not an update of Windows
    pub driver: bool,
    /// a driver whose install can ask for a restart: Settings may say "Restart required" for it although
    /// Windows Update recorded a failure and its API knows of no restart (`restartAsked` in main.ts)
    pub may_restart: bool,
    /// the device the driver is for, as far as Windows still knows (`name_devices`)
    pub device: Option<FailDevice>,
    /// Windows Update's id of the update
    #[serde(skip)]
    pub id: String,
    /// its history entry names a category, which a driver's never does
    #[serde(skip)]
    pub categorised: bool,
    /// the failure's time (Unix seconds, UTC), to compare with the Setup log
    #[serde(skip)]
    pub when: i64,
}

/// The device a failed driver update is for, and how it does without it.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FailDevice {
    pub name: String,
    /// "absent" (not connected now), "fine" (runs a driver, Windows reports no problem), "trouble"
    /// (Windows reports a problem: `problem`), "unknown" (its state couldn't be read)
    pub state: &'static str,
    /// Windows has a driver for it
    pub has_driver: bool,
    pub problem: String,
}

/// The device a driver for `hwid` belongs to, of all that Windows has a record of. Of several, the one
/// that needs the driver most counts: one with a problem, then a connected one. `problem` gives a
/// connected device's problem code.
fn device_for(devices: &[system::KnownDevice], hwid: &str, problem: impl Fn(&str) -> Option<u32>) -> Option<FailDevice> {
    devices
        .iter()
        .filter(|d| !hwid.is_empty() && d.ids.iter().any(|i| i == hwid))
        .map(|d| {
            let has_driver = !d.infs.is_empty();
            let code = if d.present { problem(&d.id) } else { None };
            let (rank, state) = match code {
                _ if !d.present => (3, "absent"),
                Some(0) if has_driver => (2, "fine"),
                Some(c) if c != 0 && !system::NO_FAULT.contains(&c) => (0, "trouble"),
                _ => (1, "unknown"),
            };
            let problem = if state == "trouble" { system::problem_meaning(code.unwrap_or(0)) } else { String::new() };
            (rank, FailDevice { name: d.name.clone(), state, has_driver, problem })
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, d)| d)
}

/// "Windows 11, version 26H2": a feature update names no KB in the history either. Told by the version
/// alone: Windows translates the word before it ("versión", "версия", "バージョン").
fn is_feature_update(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    t.starts_with("windows 1") && t.as_bytes().windows(4).any(|w| w[0].is_ascii_digit() && w[1].is_ascii_digit() && w[2] == b'h' && matches!(w[3], b'1' | b'2'))
}

/// Whether a failure without a KB is a driver: what the local database says (`wu::local_driver`),
/// else by its history entry. "Windows Subsystem for Linux 3.0.3.0 (x64)" names no KB either, but a
/// category; of 26 such entries on the 9700X (2026-12-25) its two did, and none of the 23 drivers. So do
/// PowerShell's on the 7700X, but not those of .NET there: the title tells them.
fn is_driver(local: Option<&str>, categorised: bool, title: &str) -> bool {
    local.map_or(!categorised && !is_feature_update(title) && !title.contains(".NET"), |h| !h.is_empty())
}

/// The failures that are drivers: which device each is for and how that does, with the advice that fits
/// a driver. The page used to put 重置更新组件 first for a USB network adapter that wasn't even plugged
/// in (13900KS, 2026-12-25). Windows Update's local database knows the hardware ID, also of a device that
/// is gone; where it doesn't, a driver is what has no KB, is no Store app and no feature update, and whose
/// history entry names no category (`is_driver`).
fn name_devices(failing: &mut [Failing]) {
    if failing.iter().all(|f| !f.kb.is_empty() || f.store_app) {
        return;
    }
    let session = wu::session().ok();
    let mut devices: Option<Vec<system::KnownDevice>> = None;
    for f in failing.iter_mut().filter(|f| f.kb.is_empty() && !f.store_app) {
        let local = session.as_ref().and_then(|s| wu::local_driver(s, &f.id));
        f.driver = is_driver(local.as_ref().map(|l| l.0.as_str()), f.categorised, &f.title);
        if !f.driver {
            continue;
        }
        f.explain = wuerr::for_driver(std::mem::take(&mut f.explain));
        if let Some((h, restart)) = local {
            f.may_restart = restart;
            f.device = device_for(devices.get_or_insert_with(system::known_devices), &h, system::device_problem);
        }
    }
}

/// Microsoft's number for Defender's definitions, the same for every version and in every language.
pub const DEFINITIONS_KB: &str = "KB2267602";

/// How far apart Windows Update and Defender may date the same failure. They agree to the second about an
/// update that went in (13900KS, 2026-12-30).
const SAME_FAILURE_SECS: i64 = 600;

/// What Defender's notes say about a definition update that failed at `when`.
#[derive(Debug, PartialEq)]
enum Defs {
    /// its definitions were updated after that, at this time (Unix seconds)
    Updated(i64),
    /// why it failed
    Failed(u32, String),
    Unknown,
}

fn definitions_after(notes: &[defender::DefinitionNote], when: i64) -> Defs {
    if let Some(at) = notes.iter().filter(|n| n.failed.is_none() && n.at > when).map(|n| n.at).max() {
        return Defs::Updated(at);
    }
    let away = |at: i64| (at - when).abs();
    let failures = notes.iter().filter_map(|n| Some((n.at, n.failed.as_ref()?)));
    match failures.filter(|(at, _)| away(*at) <= SAME_FAILURE_SECS).min_by_key(|(at, _)| away(*at)) {
        Some((_, (code, said))) => Defs::Failed(*code, said.clone()),
        None => Defs::Unknown,
    }
}

/// A failed update of Defender's definitions, with the reason from Defender's own log: Windows Update only
/// knows that the installer failed (7700X, 2026-12-30: 0x80070643 there, 0x80070241 in Defender's log).
/// One that Defender has made up for since, wherever it got the definitions from, is over.
fn name_definitions(failing: &mut Vec<Failing>) {
    let Some(first) = failing.iter().filter(|f| f.definitions).map(|f| f.when).min() else { return };
    let notes = defender::definition_notes(first - SAME_FAILURE_SECS);
    failing.retain_mut(|f| {
        if !f.definitions {
            return true;
        }
        let noted = match notes.as_ref().map(|n| definitions_after(n, f.when)) {
            Ok(Defs::Updated(at)) => {
                log(&format!("Windows Update: Defender's definitions failed at {} ({}), but were updated {} s later", f.date, f.explain.code, at - f.when));
                return false;
            }
            Ok(Defs::Failed(code, said)) => Ok(Some((code, said))),
            Ok(Defs::Unknown) => Ok(None),
            Err(e) => Err(e.clone()),
        };
        f.explain = wuerr::for_definitions(std::mem::take(&mut f.explain), noted);
        true
    });
}

/// Why Defender's definitions, installed since `start` (Unix seconds) and refused by Windows Update with
/// `code`, didn't go in. Defender may write it down a moment after Windows Update has answered.
pub fn definitions_reason(code: u32, start: i64) -> String {
    let mut noted = Ok(None);
    for wait in [0, 1, 2] {
        std::thread::sleep(std::time::Duration::from_secs(wait));
        noted = defender::definition_notes(start).map(|n| n.into_iter().filter_map(|n| Some((n.at, n.failed?))).max_by_key(|x| x.0).map(|x| x.1));
        if !matches!(noted, Ok(None)) {
            break;
        }
    }
    wuerr::for_definitions(wuerr::explain(code), noted).meaning
}

/// The history as the Windows Update page shows it.
pub fn page_history() -> WuHistory {
    let mut h = history();
    name_devices(&mut h.failing);
    name_definitions(&mut h.failing);
    h
}

/// "9WZDNCRFJBH4-Microsoft.Windows.Photos" -> Store app
fn is_store_app(title: &str) -> bool {
    let id = title.split('-').next().unwrap_or("");
    id.len() == 12 && id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) && title.len() > 13
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct WuHistory {
    pub items: Vec<HistoryItem>,
    pub failing: Vec<Failing>,
    pub error: String,
}

pub fn kb_of(title: &str) -> String {
    let up = title.to_uppercase();
    let mut i = 0;
    while let Some(p) = up[i..].find("KB") {
        let s = i + p + 2;
        let digits: String = up[s..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 6 {
            return format!("KB{digits}");
        }
        i = s;
    }
    String::new()
}

/// Updates whose newest history entry says "installed, finishes after the restart"
/// (WU_S_UH_INSTALLSTILLPENDING, 0x80242014). Windows Settings lists these as "Pending restart";
/// cumulative updates installed this way are not found by a `RebootRequired=1` search.
/// Only entries from after the current boot: Windows Update never writes a success entry for them
/// once the restart finished the install, so the June cumulative update KB5094126 (installed at the
/// restart of 2026-06-24 per the Setup log, superseded since) stayed "waiting for a restart" on the
/// 9800X3D in December next to 26H2, which really was.
pub fn pending_restart_titles() -> Vec<String> {
    let boot = chrono::Utc::now().timestamp() - (unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000) as i64;
    still_pending(&history().items, boot)
}

fn still_pending(items: &[HistoryItem], boot: i64) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for it in items {
        let key = if it.kb.is_empty() { it.title.clone() } else { it.kb.clone() };
        // a minute of slack: the boot time comes from the tick count, rounded to seconds
        if seen.insert(key) && it.in_progress && it.code == "0x80242014" && it.when >= boot - 60 {
            out.push(it.title.clone());
        }
    }
    out
}

pub fn history() -> WuHistory {
    let mut out = WuHistory::default();
    let s = match wu::session() {
        Ok(s) => s,
        Err(e) => {
            out.error = e;
            return out;
        }
    };
    // (item, hresult, ole date)
    let mut raw: Vec<(HistoryItem, u32, f64)> = Vec::new();
    // by title and time: the update's id, and whether the entry names a category
    let mut extra: std::collections::HashMap<(String, u64), (String, bool)> = std::collections::HashMap::new();
    unsafe {
        let searcher = match s.CreateUpdateSearcher() {
            Ok(x) => x,
            Err(e) => {
                out.error = wu::err(e);
                return out;
            }
        };
        let total = match searcher.GetTotalHistoryCount() {
            Ok(n) => n,
            Err(e) => {
                out.error = wu::err(e);
                return out;
            }
        };
        if total <= 0 {
            return out;
        }
        let coll = match searcher.QueryHistory(0, total.min(300)) {
            Ok(c) => c,
            Err(e) => {
                out.error = wu::err(e);
                return out;
            }
        };
        for i in 0..coll.Count().unwrap_or(0) {
            let Ok(e) = coll.get_Item(i) else { continue };
            let title = e.Title().map(|b| b.to_string()).unwrap_or_default();
            if title.trim().is_empty() {
                continue;
            }
            let rc = e.ResultCode().unwrap_or(orcFailed);
            let hr = e.HResult().unwrap_or(0) as u32;
            let ok = rc == orcSucceeded || rc == orcSucceededWithErrors;
            let in_progress = rc == orcInProgress;
            // the window compares `result` with t("进行中"): keep exactly that key
            let result = if rc == orcSucceeded {
                tr!("成功")
            } else if rc == orcSucceededWithErrors {
                tr!("成功（有警告）")
            } else if rc == orcFailed {
                tr!("失败")
            } else if rc == orcAborted {
                tr!("中止")
            } else if in_progress {
                tr!("进行中")
            } else {
                tr!("未开始")
            };
            let install = !e.Operation().map(|o| o == uoUninstallation).unwrap_or(false);
            let op = if install { tr!("安装") } else { tr!("卸载") };
            let d = e.Date().unwrap_or(0.0);
            let id = e.UpdateIdentity().and_then(|i| i.UpdateID()).map(|b| b.to_string()).unwrap_or_default();
            let categorised = e.cast::<IUpdateHistoryEntry2>().and_then(|x| x.Categories()).and_then(|c| c.Count()).is_ok_and(|n| n > 0);
            extra.insert((title.clone(), d.to_bits()), (id, categorised));
            raw.push((
                HistoryItem {
                    kb: kb_of(&title),
                    title,
                    date: wu::ole_datetime(d),
                    ok,
                    result,
                    code: if hr != 0 && !ok { format!("0x{hr:08X}") } else { String::new() },
                    operation: op,
                    in_progress,
                    install,
                    when: ((d - 25569.0) * 86400.0).round() as i64,
                },
                hr,
                d,
            ));
        }
    }
    raw.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    // failing now = the newest attempt of an update failed, within the last 60 days
    let now_ole = (chrono::Utc::now().timestamp() as f64) / 86400.0 + 25569.0;
    let mut seen: Vec<String> = Vec::new();
    for (it, hr, d) in &raw {
        let key = if it.kb.is_empty() { it.title.clone() } else { it.kb.clone() };
        if seen.contains(&key) {
            continue;
        }
        seen.push(key.clone());
        if it.ok || !it.install || it.in_progress || now_ole - d > 60.0 {
            continue;
        }
        // cancelled attempts are not failures
        if *hr == 0x8024000B || *hr == 0x800704C7 {
            continue;
        }
        let ex = wuerr::explain(if *hr == 0 { 0x80240FFF } else { *hr });
        if ex.family == "na" {
            continue;
        }
        let attempts = raw
            .iter()
            .filter(|(x, _, _)| !x.ok && (if it.kb.is_empty() { x.title == it.title } else { x.kb == it.kb }))
            .count() as u32;
        out.failing.push(Failing {
            kb: it.kb.clone(),
            title: it.title.clone(),
            date: it.date.clone(),
            attempts,
            explain: ex,
            store_app: is_store_app(&it.title),
            restart_pending: false,
            definitions: it.kb == DEFINITIONS_KB,
            driver: false,
            may_restart: false,
            device: None,
            id: extra.get(&(it.title.clone(), d.to_bits())).map(|x| x.0.clone()).unwrap_or_default(),
            categorised: extra.get(&(it.title.clone(), d.to_bits())).is_some_and(|x| x.1),
            when: ((d - 25569.0) * 86400.0).round() as i64,
        });
    }
    // Windows Update may record a failure for a KB that its servicing stack took anyway and finished
    // later: drop those, and say "restart" for the ones that only wait for it.
    if out.failing.iter().any(|f| !f.kb.is_empty() && !f.store_app) {
        if let Some(events) = servicing_log() {
            out.failing.retain_mut(|f| {
                if f.kb.is_empty() || f.store_app {
                    return true;
                }
                match cbs_after(&events, &f.kb, f.when) {
                    Some(Cbs::Installed(at)) => {
                        log(&format!("Windows Update: {} failed at {} ({}), but Windows' servicing stack installed it at {at}", f.kb, f.date, f.explain.code));
                        false
                    }
                    Some(Cbs::NeedsRestart) => {
                        f.restart_pending = true;
                        true
                    }
                    None => true,
                }
            });
        }
    }
    // Windows Update keeps Store-app records forever: drop the ones for apps that are no longer
    // installed, or that were updated after the failure (the Store retried on its own).
    if out.failing.iter().any(|f| f.store_app) {
        if let Some(pkgs) = installed_store_apps() {
            out.failing.retain(|f| !f.store_app || store_failure_current(&f.title, &f.date, &pkgs));
        }
    }
    out.items = raw.into_iter().take(80).map(|x| x.0).collect();
    out
}

/// Current user's Store packages: lowercase name -> when its install folder was created ("YYYY-MM-DD HH:MM").
fn installed_store_apps() -> Option<Vec<(String, String)>> {
    let script = "Get-AppxPackage | ForEach-Object { $t=''; try { $t=(Get-Item -LiteralPath $_.InstallLocation -ErrorAction Stop).CreationTime.ToString('yyyy-MM-dd HH:mm') } catch {}; \"$($_.Name)|$t\" }";
    let o = util::powershell(script, &[], std::time::Duration::from_secs(60)).ok()?;
    if !o.ok() {
        return None;
    }
    Some(
        o.stdout
            .lines()
            .filter_map(|l| l.trim().split_once('|'))
            .map(|(n, t)| (n.to_lowercase(), t.to_string()))
            .collect(),
    )
}

/// Is a Store-app failure from `date` still relevant? Only if the app is installed and has not been
/// reinstalled/updated since then.
fn store_failure_current(title: &str, date: &str, pkgs: &[(String, String)]) -> bool {
    let name = title.split_once('-').map(|x| x.1).unwrap_or(title).trim().to_lowercase();
    let mut found = false;
    for (n, t) in pkgs {
        if *n == name {
            found = true;
            // both to the minute: an app installed in the minute of its failure was installed after it
            // (WebMediaExtensions 42 s and Media Player 27 s later, two 9800X3D PCs, 2026-12-23)
            if !t.is_empty() && t.as_str() >= date {
                return false;
            }
        }
    }
    found
}

/// What Windows' servicing stack (CBS) did with a package after Windows Update recorded a failure.
#[derive(Debug, Clone, PartialEq)]
enum Cbs {
    /// installed, at this local time ("YYYY-MM-DD HH:MM")
    Installed(String),
    /// waits for a restart to become installed
    NeedsRestart,
}

/// One Microsoft-Windows-Servicing event of the Setup log.
#[derive(Debug, Clone, PartialEq)]
struct ServicingEvent {
    id: u32,
    /// Unix seconds, UTC
    time: i64,
    package: String,
    state: u32,
    error: u32,
}

/// CBS's "Installed" state in these events (`IntendedPackageStateTextized` says "Installed").
const CBS_INSTALLED: u32 = 5112;

/// The servicing stack's package changes of the last 61 days (Setup log; read by everyone).
fn servicing_log() -> Option<Vec<ServicingEvent>> {
    let q = "/q:*[System[Provider[@Name='Microsoft-Windows-Servicing'] and (EventID=2 or EventID=4) and TimeCreated[timediff(@SystemTime) <= 5270400000]]]";
    let out = util::run("wevtutil", &["qe", "Setup", q, "/f:xml", "/rd:true", "/c:3000"], std::time::Duration::from_secs(20)).ok()?;
    out.ok().then(|| servicing_events(&out.stdout))
}

/// Events as wevtutil prints them (/f:xml). Event 2 = the package reached `IntendedPackageState`
/// (with `ErrorCode`), event 4 = it needs a restart to get there; these fields don't depend on the
/// display language, unlike the message text.
fn servicing_events(xml: &str) -> Vec<ServicingEvent> {
    let tag = |ev: &str, name: &str| -> Option<String> {
        let open = format!("<{name}>");
        let start = ev.find(&open)? + open.len();
        let len = ev[start..].find(&format!("</{name}>"))?;
        Some(ev[start..start + len].trim().to_string())
    };
    let hex_or_dec = |s: &str| -> Option<u32> {
        match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(h) => u32::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        }
    };
    xml.split("</Event>")
        .filter_map(|ev| {
            let at = ev.find("SystemTime=")? + "SystemTime=".len();
            let quote = ev[at..].chars().next()?;
            let end = ev[at + 1..].find(quote)?;
            let time = chrono::DateTime::parse_from_rfc3339(&ev[at + 1..at + 1 + end]).ok()?.timestamp();
            Some(ServicingEvent {
                id: tag(ev, "EventID")?.parse().ok()?,
                time,
                package: tag(ev, "PackageIdentifier")?,
                state: tag(ev, "IntendedPackageState")?.parse().ok()?,
                error: hex_or_dec(&tag(ev, "ErrorCode")?)?,
            })
        })
        .collect()
}

/// The servicing stack's newest word on `kb` after a failure at `after` (Unix seconds): installed
/// (event 2, Installed, no error) or waiting for a restart (event 4). Anything else (a failure, a
/// removal) leaves Windows Update's failure as it is. Seen on the BD790i (2026-12-18): Windows
/// Update recorded 0x8024202A for the .NET Framework update KB5137282 at 11:56, a second after
/// the servicing stack had staged it; the Setup log then says "a reboot is necessary" (17:12) and
/// "Installed" (17:16, at the restart), and Windows Update's history never got a success entry.
fn cbs_after(events: &[ServicingEvent], kb: &str, after: i64) -> Option<Cbs> {
    let newest = events.iter().filter(|e| e.time >= after && e.package.eq_ignore_ascii_case(kb)).max_by_key(|e| e.time)?;
    match (newest.id, newest.state, newest.error) {
        (2, CBS_INSTALLED, 0) => {
            let local = chrono::DateTime::from_timestamp(newest.time, 0)?.with_timezone(&chrono::Local);
            Some(Cbs::Installed(local.format("%Y-%m-%d %H:%M").to_string()))
        }
        (4, CBS_INSTALLED, _) => Some(Cbs::NeedsRestart),
        _ => None,
    }
}

// ------------------------------------------------------------------ health check

#[derive(Serialize, Clone, Debug)]
pub struct Check {
    pub key: String,
    /// ok | warn | bad | info
    pub level: String,
    pub title: String,
    pub detail: String,
    /// repair action key, "" if none
    pub fix: String,
}

fn check(key: &str, level: &str, title: &str, detail: impl Into<String>, fix: &str) -> Check {
    Check { key: key.into(), level: level.into(), title: title.into(), detail: detail.into(), fix: fix.into() }
}

/// Names of the devices waiting for a restart, each once (a headset is several device nodes with
/// one name), at most three, with "…" when there are more.
fn waiting_names(devs: &[(String, String)]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (_, n) in devs {
        let n = n.trim();
        if !n.is_empty() && !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    }
    if names.len() > 3 {
        names.truncate(3);
        names.push("…".into());
    }
    names
}

/// (service, display name as a translation key, default start type: 2 auto / 3 manual)
const SERVICES: &[(&str, &str, u32)] = &[
    ("wuauserv", tk!("Windows 更新"), 3),
    ("bits", tk!("后台智能传输服务（BITS）"), 3),
    ("cryptsvc", tk!("加密服务"), 2),
    ("TrustedInstaller", tk!("Windows 模块安装程序"), 3),
    ("UsoSvc", tk!("更新编排服务"), 2),
    ("dosvc", tk!("传递优化"), 2),
];

fn service_start(name: &str) -> Option<u32> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(format!(r"SYSTEM\CurrentControlSet\Services\{name}"))
        .ok()?
        .get_value::<u32, _>("Start")
        .ok()
}

fn disabled_services() -> Vec<(&'static str, &'static str, u32)> {
    SERVICES.iter().copied().filter(|(n, _, _)| service_start(n) == Some(4)).collect()
}

fn policy_key() -> Option<RegKey> {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate").ok()
}

/// The machine-wide WinHTTP proxy (what `netsh winhttp show proxy` shows), read through the API so it
/// works in every Windows language. None = direct access.
fn winhttp_proxy() -> Option<String> {
    let (proxy, bypass) = winhttp_proxy_raw()?;
    Some(match (proxy.is_empty(), bypass.is_empty()) {
        (true, _) => tr!("已设置代理"),
        (false, true) => tr!("代理服务器：{proxy}", proxy),
        (false, false) => tr!("代理服务器：{proxy}（不走代理：{bypass}）", proxy, bypass),
    })
}

/// The machine-wide WinHTTP proxy as set (server list, bypass list); None = direct.
fn winhttp_proxy_raw() -> Option<(String, String)> {
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::Networking::WinHttp::{WinHttpGetDefaultProxyConfiguration, WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_PROXY_INFO};
    let mut info = WINHTTP_PROXY_INFO::default();
    unsafe { WinHttpGetDefaultProxyConfiguration(&mut info) }.ok()?;
    let take = |p: windows::core::PWSTR| -> String {
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string() }.unwrap_or_default();
        unsafe {
            let _ = GlobalFree(Some(HGLOBAL(p.0 as _)));
        }
        s
    };
    let proxy = take(info.lpszProxy);
    let bypass = take(info.lpszProxyBypass);
    if info.dwAccessType != WINHTTP_ACCESS_TYPE_NAMED_PROXY {
        return None;
    }
    Some((proxy, bypass))
}

/// The error is about the way to Microsoft's servers (a proxy, DNS, a firewall), not about the
/// servers themselves: only then may the strong repair change the WinHTTP proxy.
fn points_at_network(e: &crate::wuerr::ErrInfo) -> bool {
    e.steps.iter().any(|x| x == "network")
}

/// The command that puts a WinHTTP proxy back (`netsh winhttp set proxy`), for the result and the log.
fn proxy_restore_command(proxy: &str, bypass: &str) -> String {
    if bypass.is_empty() {
        format!("netsh winhttp set proxy proxy-server=\"{proxy}\"")
    } else {
        format!("netsh winhttp set proxy proxy-server=\"{proxy}\" bypass-list=\"{bypass}\"")
    }
}

/// Seconds the PC clock is off, measured against Microsoft's web server. A clock that is years off
/// (an empty CMOS battery) makes the server's certificate invalid, so HTTPS fails before any date
/// arrives: then the same server is asked over plain HTTP. Its date is only compared, never trusted,
/// and it counts only when it explains the failure; otherwise the HTTPS error stands.
fn clock_skew() -> Result<i64, String> {
    match server_skew(&drivers::http()?, MICROSOFT) {
        Ok(s) => Ok(s),
        Err(e) => {
            // no redirect followed: it would lead to HTTPS again
            let plain = reqwest::blocking::Client::builder().redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string());
            plain.and_then(|c| server_skew(&c, "http://www.microsoft.com/")).ok().filter(|s| s.abs() > CLOCK_OFF).ok_or(e)
        }
    }
}

const MICROSOFT: &str = "https://www.microsoft.com/";

/// How often the health check connects. One try says little about a line that loses packets: the
/// 9800X3D + 9070 XT's page said "能连上微软服务器" while most connections there failed (2026-12-23).
const CONNECTIONS: usize = 5;

/// `CONNECTIONS` connections to Microsoft's web server, each a new one, half a second apart: how
/// many got an answer, and how far off the clock is (or why nothing answered).
fn connection() -> (usize, Result<i64, String>) {
    let tries: Vec<_> = (0..CONNECTIONS)
        .map(|i| {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500 * i as u64));
                server_skew(&drivers::http()?, MICROSOFT)
            })
        })
        .collect();
    let got: Vec<i64> = tries.into_iter().filter_map(|t| t.join().ok()?.ok()).collect();
    // none: once more, also over plain HTTP, in case the clock is what makes HTTPS fail
    (got.len(), got.first().copied().map_or_else(clock_skew, Ok))
}

/// The health check's line about the clock and the connection.
fn connection_check(ok: usize, skew: Result<i64, String>) -> Check {
    match skew {
        Ok(s) if s.abs() > CLOCK_OFF => check("time", "bad", &tr!("电脑时间"), clock_text(s), "time"),
        Ok(_) if ok < CONNECTIONS => check(
            "time",
            "warn",
            &tr!("网络不稳定"),
            tr!("连了微软服务器 {n} 次，只连上 {ok} 次。更新可能下到一半就失败：先检查网线、无线信号和路由器，都没问题就联系宽带运营商", n = CONNECTIONS, ok),
            "network",
        ),
        Ok(_) => check("time", "ok", &tr!("电脑时间和网络"), tr!("连了微软服务器 {n} 次，每次都连上了；电脑时间准确", n = CONNECTIONS), ""),
        Err(e) => check("time", "warn", &tr!("网络"), tr!("{e}。检查网络、代理或防火墙", e), "network"),
    }
}

/// A clock this many seconds off is called wrong.
const CLOCK_OFF: i64 = 300;

fn server_skew(c: &reqwest::blocking::Client, url: &str) -> Result<i64, String> {
    let r = c.head(url).timeout(Duration::from_secs(15)).send().map_err(|e| tr!("连不上微软网站：{e}", e = crate::drivers::web_error(e)))?;
    let date = r.headers().get("date").and_then(|v| v.to_str().ok()).ok_or_else(|| tr!("微软网站没返回时间"))?;
    let server = chrono::DateTime::parse_from_rfc2822(&date.replace("GMT", "+0000")).map_err(|e| e.to_string())?;
    Ok(chrono::Utc::now().timestamp() - server.timestamp())
}

fn clock_text(skew: i64) -> String {
    let (min, days) = (skew.abs() / 60, skew.abs() / 86400);
    match (skew > 0, days >= 2) {
        (true, false) => tr!("电脑时间快了 {n} 分钟，会导致安全连接失败（0x80072F8F）", n = min),
        (false, false) => tr!("电脑时间慢了 {n} 分钟，会导致安全连接失败（0x80072F8F）", n = min),
        (true, true) => tr!("电脑时间快了 {n} 天，会导致安全连接失败（0x80072F8F）", n = days),
        (false, true) => tr!("电脑时间慢了 {n} 天，会导致安全连接失败（0x80072F8F）。如果每次开机都这样，多半是主板上的纽扣电池没电了", n = days),
    }
}

pub fn health() -> Vec<Check> {
    let mut v = Vec::new();
    // services
    let dis = disabled_services();
    if dis.is_empty() {
        v.push(check("services", "ok", &tr!("更新相关服务"), tr!("Windows 更新、BITS、加密服务等都没有被禁用"), ""));
    } else {
        let names: Vec<String> = dis.iter().map(|d| crate::i18n::t(d.1)).collect();
        v.push(check(
            "services",
            "bad",
            &tr!("更新相关服务被禁用"),
            tr!("被禁用：{names}。常见于用过“禁止 Windows 更新”的工具，会导致 0x80070422 等错误", names = names.join(tr!("、").as_str())),
            "services",
        ));
    }
    // disk space
    let drive = util::system_drive();
    if let Some((free, total)) = util::free_space(&drive) {
        let gb = free / (1 << 30);
        let (lvl, fix) = if gb < 8 { ("bad", "space") } else if gb < 20 { ("warn", "space") } else { ("ok", "") };
        v.push(check("space", lvl, &tr!("C 盘剩余空间"), tr!("剩 {free}（共 {total}）。装大更新建议留 20 GB 以上", free = fmt_size(free), total = fmt_size(total)), fix));
    }
    // reboot
    if system::reboot_pending() {
        // Only a device driver waiting (DN_NEED_RESTART) says nothing about an update: name the
        // devices. On the 9800X3D (2026-12-20) the ROG DELTA S headset's new audio extensions were
        // the only reason, and the old text blamed "the last update".
        let devs = if system::update_reboot_pending() { Vec::new() } else { waiting_names(&system::devices_waiting_for_restart()) };
        let text = if devs.is_empty() {
            tr!("上一次的更新还等着重启。很多更新失败（如 0x80070BC9）都是因为没重启，建议先重启再装")
        } else {
            tr!("{names} 的驱动要重启电脑才生效。很多更新失败（如 0x80070BC9）都是因为没重启，建议先重启再装", names = devs.join(tr!("、").as_str()))
        };
        v.push(check("reboot", "warn", &tr!("有待完成的重启"), text, "reboot"));
    } else {
        v.push(check("reboot", "ok", &tr!("重启状态"), tr!("没有待完成的重启"), ""));
    }
    // policies
    let mut pol = Vec::new();
    let mut pol_bad = false;
    if let Some(k) = policy_key() {
        let wsus: String = k.get_value("WUServer").unwrap_or_default();
        let use_wsus = k.open_subkey("AU").and_then(|a| a.get_value::<u32, _>("UseWUServer")).unwrap_or(0) == 1;
        if use_wsus && !wsus.is_empty() {
            pol.push(tr!("更新由内部服务器（WSUS）管理：{wsus}", wsus));
            pol_bad = true;
        }
        if k.get_value::<u32, _>("DoNotConnectToWindowsUpdateInternetLocations").unwrap_or(0) == 1 {
            pol.push(tr!("禁止连接 Windows 更新网站"));
            pol_bad = true;
        }
        if k.get_value::<u32, _>("DisableWindowsUpdateAccess").unwrap_or(0) == 1 {
            pol.push(tr!("禁止使用 Windows 更新"));
            pol_bad = true;
        }
        if k.get_value::<u32, _>("SetDisableUXWUAccess").unwrap_or(0) == 1 {
            pol.push(tr!("隐藏了“检查更新”按钮"));
        }
        if k.open_subkey("AU").and_then(|a| a.get_value::<u32, _>("NoAutoUpdate")).unwrap_or(0) == 1 {
            pol.push(tr!("关闭了自动更新（不影响在这里手动装）"));
        }
        if k.get_value::<u32, _>("TargetReleaseVersion").unwrap_or(0) == 1 {
            let t: String = k.get_value("TargetReleaseVersionInfo").unwrap_or_default();
            pol.push(tr!("系统版本被锁定在 {t}", t));
        }
    }
    if pol.is_empty() {
        v.push(check("policy", "ok", &tr!("Windows 更新策略"), tr!("没有限制更新的策略"), ""));
    } else {
        v.push(check(
            "policy",
            if pol_bad { "bad" } else { "info" },
            &tr!("Windows 更新策略"),
            tr!("{list}。公司电脑请找管理员；个人电脑多半是优化/禁更新工具留下的", list = pol.join(tr!("；").as_str())),
            if pol_bad { "policy" } else { "" },
        ));
    }
    // paused
    if let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\WindowsUpdate\UX\Settings") {
        let until: String = k.get_value("PauseUpdatesExpiryTime").unwrap_or_default();
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(&until) {
            if t.timestamp() > chrono::Utc::now().timestamp() {
                v.push(check(
                    "paused",
                    "info",
                    &tr!("Windows 更新已暂停"),
                    tr!("暂停到 {date}（不影响在这里手动装）", date = t.with_timezone(&chrono::Local).format("%Y-%m-%d")),
                    "open_wu",
                ));
            }
        }
    }
    // WinHTTP proxy
    match winhttp_proxy() {
        Some(p) => v.push(check("proxy", "warn", &tr!("系统 WinHTTP 代理"), tr!("{p}。Windows 更新会走这个代理，代理不通就会报 0x80072EFD / 0x8024402C 之类的错误", p), "proxy")),
        None => v.push(check("proxy", "ok", &tr!("系统 WinHTTP 代理"), tr!("直连，没有设置代理"), "")),
    }
    // clock + network
    let (ok, skew) = connection();
    v.push(connection_check(ok, skew));
    // download cache size
    let sd = PathBuf::from(util::windir()).join("SoftwareDistribution").join("Download");
    let (bytes, files) = util::dir_size(&sd);
    v.push(check("cache", "info", &tr!("更新下载缓存"), tr!("{size}，{n} 个文件。更新反复失败时可以“重置更新组件”清空它", size = fmt_size(bytes), n = files), ""));
    // component store
    if util::is_admin() {
        let r = repair::dism("check", &Reporter::silent("wuhealth"));
        let (lvl, fix) = match r.found.as_str() {
            "none" if r.ok => ("ok", "dism_scan"),
            "repairable" => ("bad", "dism"),
            "unfixable" => ("bad", "recovery"),
            _ => ("warn", "dism"),
        };
        v.push(check("store", lvl, &tr!("组件存储（装更新的地方）"), r.message, fix));
    } else {
        v.push(check("store", "info", &tr!("组件存储（装更新的地方）"), tr!("需要管理员权限才能检查"), ""));
    }
    v
}

// ------------------------------------------------------------------ repairs

fn ps_ok(script: &str, args: &[&str], mins: u64) -> Result<String, String> {
    let o = util::powershell(script, args, Duration::from_secs(mins * 60))?;
    if o.timed_out {
        return Err(tr!("超时"));
    }
    Ok(o.stdout.trim().to_string())
}

/// Stop the update services, rename the download cache (SoftwareDistribution) and the catalog
/// database (catroot2) so Windows rebuilds them, cancel Windows Update's own BITS transfers, start
/// the services again.
pub fn reset_components(rep: &Reporter) -> Result<Vec<String>, String> {
    let item = "reset";
    rep.send(item, "run", &tr!("正在停止 Windows 更新相关服务…"));
    let script = r#"
$ErrorActionPreference='SilentlyContinue'
$tag=$env:KU_ARG0
$sd=Join-Path $env:windir 'SoftwareDistribution'
$cr=Join-Path $env:windir 'System32\catroot2'
Get-ChildItem $env:windir -Directory -Filter 'SoftwareDistribution.ku-*' | Remove-Item -Recurse -Force
Get-ChildItem (Join-Path $env:windir 'System32') -Directory -Filter 'catroot2.ku-*' | Remove-Item -Recurse -Force
$doneSd=-not (Test-Path $sd); $doneCr=-not (Test-Path $cr)
foreach($try in 1..6){
  foreach($s in 'wuauserv','UsoSvc','bits','dosvc','cryptsvc'){ Stop-Service -Name $s -Force -NoWait }
  Start-Sleep -Seconds 3
  if(-not $doneSd){ try{ Rename-Item $sd "SoftwareDistribution.ku-$tag" -ErrorAction Stop; $doneSd=$true }catch{} }
  if(-not $doneCr){ try{ Rename-Item $cr "catroot2.ku-$tag" -ErrorAction Stop; $doneCr=$true }catch{} }
  if($doneSd -and $doneCr){ break }
}
foreach($s in 'cryptsvc','bits'){ Start-Service -Name $s }
# the BITS queue: Windows 10/11 keep it in qmgr.db (an ESE database), not in Windows 7's qmgr*.dat,
# so it is changed through BITS itself, and only Windows Update's own transfers are cancelled: jobs
# of LocalSystem whose every file goes into SoftwareDistribution. Other programs' and other users'
# downloads (Chrome, Office, a company's software deployment) stay as they are: cancelling a job
# deletes its temporary files, and no one can promise that program starts it again.
$jobs=-1; $left=-1; $other=-1
try {
  Import-Module BitsTransfer -ErrorAction Stop
  $sdl=$sd.ToLowerInvariant()+'\'
  $wu={ param($j)
    $sys=$false; try { $sys=(New-Object System.Security.Principal.NTAccount($j.OwnerAccount)).Translate([System.Security.Principal.SecurityIdentifier]).Value -eq 'S-1-5-18' } catch {}
    $f=@($j.FileList); $sys -and $f.Count -gt 0 -and -not @($f | Where-Object { -not ([string]$_.LocalName).ToLowerInvariant().StartsWith($sdl) }).Count }
  $all=@(Get-BitsTransfer -AllUsers -ErrorAction Stop)
  $mine=@($all | Where-Object { & $wu $_ })
  $other=$all.Count-$mine.Count
  $mine | Remove-BitsTransfer
  $jobs=$mine.Count
  $left=@(Get-BitsTransfer -AllUsers -ErrorAction Stop | Where-Object { & $wu $_ }).Count
} catch {}
Start-Service -Name wuauserv
$st=@(foreach($s in 'cryptsvc','bits','wuauserv'){ "$s=$((Get-Service -Name $s).Status)" }) -join ','
"SD=$doneSd;CR=$doneCr;JOBS=$jobs;LEFT=$left;OTHER=$other;SVC=$st"
"#;
    let out = ps_ok(script, &[&util::stamp()], 6)?;
    let checks = reset_report(&out);
    log(&tr!("重置更新组件：{out}", out));
    rep.send(item, "done", &tr!("更新组件已重置"));
    Ok(checks)
}

/// What the reset script reported, one line per step, each read back rather than assumed: the
/// queue's jobs before and after, every service's state after starting it.
fn reset_report(out: &str) -> Vec<String> {
    let field = |k: &str| out.split(';').find_map(|p| p.trim().strip_prefix(&format!("{k}="))).unwrap_or("").trim().to_string();
    let mut checks = Vec::new();
    if field("SD") == "True" {
        checks.push(tr!("✔ 已清空更新下载缓存（SoftwareDistribution），Windows 会重新下载需要的文件"));
    } else {
        checks.push(tr!("⚠ 下载缓存文件夹被占用，没能清空（重启后再试一次）"));
    }
    if field("CR") == "True" {
        checks.push(tr!("✔ 已重建更新签名数据库（catroot2）"));
    } else {
        checks.push(tr!("⚠ catroot2 被占用，没能重建"));
    }
    // Windows Update's own transfers only (the script leaves other programs' and users' jobs alone);
    // "cancelled" only when the queue was read again afterwards
    let num = |k: &str| field(k).parse::<i64>().unwrap_or(-1);
    let (jobs, left, other) = (num("JOBS"), num("LEFT"), num("OTHER"));
    checks.push(match (jobs, left) {
        (j, _) if j < 0 => tr!("⚠ 没能读取后台传输队列（BITS），这一步跳过了"),
        (0, _) => tr!("✔ 后台传输队列里没有 Windows 更新的任务"),
        (_, l) if l < 0 => tr!("⚠ 取消了 Windows 更新的 {n} 个后台传输任务，但没能再读一次队列确认", n = jobs),
        (_, l) if l > 0 => tr!("⚠ Windows 更新还有 {n} 个后台传输任务没能取消", n = l),
        (j, _) => tr!("✔ 取消了 Windows 更新的 {n} 个后台传输任务，Windows 会重新下载", n = j),
    });
    if other > 0 {
        checks.push(tr!("ℹ 其他程序或其他用户的 {n} 个后台传输任务没有动", n = other));
    }
    let svc = field("SVC");
    let down: Vec<String> = svc
        .split(',')
        .filter_map(|p| p.split_once('='))
        .filter(|(_, state)| !state.eq_ignore_ascii_case("Running"))
        .map(|(name, state)| {
            let label = match name {
                "cryptsvc" => tr!("加密服务"),
                "bits" => tr!("后台智能传输服务"),
                _ => tr!("Windows 更新服务"),
            };
            if state.is_empty() { label } else { format!("{label} ({state})") }
        })
        .collect();
    if svc.is_empty() {
        checks.push(tr!("⚠ 没能读取更新服务的状态"));
    } else if down.is_empty() {
        checks.push(tr!("✔ 更新服务已重新启动"));
    } else {
        checks.push(tr!("⚠ 这些服务没能启动：{list}。可以重启电脑后再试，或者先用“恢复被禁用的服务”", list = down.join(&tr!("、"))));
    }
    checks
}

/// Put disabled update services back to their default start type and start them.
pub fn fix_services(rep: &Reporter) -> Result<Vec<String>, String> {
    let mut checks = Vec::new();
    for (name, label, start) in disabled_services() {
        let label = crate::i18n::t(label);
        rep.send("services", "run", &tr!("正在恢复 {label}…", label));
        let mode = if start == 2 { "auto" } else { "demand" };
        let o = util::run("sc.exe", &["config", name, "start=", mode], Duration::from_secs(30))?;
        if o.ok() {
            checks.push(if start == 2 { tr!("✔ {label} 已恢复为自动启动", label) } else { tr!("✔ {label} 已恢复为手动（按需）启动", label) });
            let _ = util::run("sc.exe", &["start", name], Duration::from_secs(30));
        } else {
            checks.push(tr!("✖ {label} 恢复失败（这个服务可能被保护了）：{out}", label, out = o.stdout.trim()));
        }
    }
    if checks.is_empty() {
        checks.push(tr!("✔ 没有被禁用的更新服务"));
    }
    rep.send("services", "done", &tr!("服务检查完成"));
    Ok(checks)
}

/// Sync the clock with the time source Windows is already set to. Starts the time service if it
/// is stopped, but never changes its start type or time server: if syncing fails, we say so.
pub fn fix_time(rep: &Reporter) -> Result<Vec<String>, String> {
    rep.send("time", "run", &tr!("正在和时间服务器校准…"));
    if service_start("w32time") == Some(4) {
        rep.send("time", "error", &tr!("Windows 时间服务被禁用了"));
        return Err(tr!("Windows 时间服务（W32Time）被禁用了，没法自动校准。为了不乱改系统设置，这里没有动它。\
            可以打开 设置 → 时间和语言 → 日期和时间，手动调好时间；或者先把这个服务恢复成“手动”启动再试"));
    }
    // "already running" (error 1056) is fine, so the result does not matter
    let _ = util::run("sc.exe", &["start", "w32time"], Duration::from_secs(20));
    std::thread::sleep(Duration::from_secs(2));
    let o = util::run("w32tm.exe", &["/resync", "/force"], Duration::from_secs(60))?;
    if o.ok() {
        rep.send("time", "done", &tr!("时间已校准"));
        Ok(vec![tr!("✔ 电脑时间已和时间服务器校准")])
    } else {
        rep.send("time", "error", &tr!("校准失败"));
        let why = if o.stdout.trim().is_empty() { o.stderr.trim() } else { o.stdout.trim() };
        Err(tr!("校准失败：{why}。没有改动时间服务的设置。可以检查网络后再试，或打开 设置 → 时间和语言 → 日期和时间，点“立即同步”", why))
    }
}

/// Sets the machine-wide WinHTTP proxy back to direct. What was set goes into the log and the result
/// first, with the command that puts it back: a company network may need that proxy for Windows
/// Update, Defender and certificate checks.
pub fn fix_proxy(rep: &Reporter) -> Result<Vec<String>, String> {
    let before = winhttp_proxy_raw();
    if let Some((proxy, bypass)) = &before {
        log(&format!("WinHTTP proxy before the reset: proxy-server={proxy:?} bypass-list={bypass:?}"));
    }
    rep.send("proxy", "run", &tr!("正在把系统 WinHTTP 代理改回直连…"));
    let o = util::run("netsh.exe", &["winhttp", "reset", "proxy"], Duration::from_secs(30))?;
    if o.ok() {
        rep.send("proxy", "done", &tr!("已改回直连"));
        let mut v = vec![tr!("✔ 系统 WinHTTP 代理已改回直连（浏览器的代理设置不受影响）")];
        if let Some((proxy, bypass)) = before.filter(|(p, _)| !p.is_empty()) {
            v.push(tr!("ℹ 原来的代理是 {proxy}。如果这台电脑要通过它上网（比如公司网络），在管理员命令提示符里运行这条命令改回去：{cmd}", proxy, cmd = proxy_restore_command(&proxy, &bypass)));
        }
        Ok(v)
    } else {
        Err(o.stdout.trim().to_string())
    }
}

const POLICY_SUBKEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
const POLICY_CATEGORY: &str = "wu_policy";

/// A backup folder in the registry cleaner's layout: backups\registry\<YYYYMMDD_HHMMSS>\
/// (never one that already exists, so another backup is not mixed in).
fn new_registry_backup_dir() -> Result<PathBuf, String> {
    let root = sub_dir("backups").join("registry");
    let mut dir = root.join(util::stamp());
    for _ in 0..3 {
        if !dir.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1100));
        dir = root.join(util::stamp());
    }
    if dir.exists() {
        return Err(tr!("建不了备份文件夹，没有做任何改动"));
    }
    fs::create_dir_all(&dir).map_err(|e| tr!("建不了备份文件夹（{e}），没有做任何改动", e))?;
    Ok(dir)
}

/// The index.json entry the registry cleaner writes for each backed-up key (same id scheme).
fn policy_backup_entry(full_key: &str, file: &str) -> crate::registry::RegIssue {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(format!("{POLICY_CATEGORY}|{}|", full_key.to_lowercase()));
    crate::registry::RegIssue {
        id: hex::encode(&h.finalize()[..8]),
        category: POLICY_CATEGORY.into(),
        category_name: tr!("Windows 更新策略"),
        key: full_key.into(),
        value: None,
        detail: tr!("Windows 更新策略（清除前的备份）"),
        missing: String::new(),
        file: file.into(),
        ignored: false,
    }
}

/// Back up and delete HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate. The backup goes
/// where the registry cleaner keeps its backups, so the 注册表 page lists it with a 还原 button.
pub fn clear_policy(rep: &Reporter) -> Result<Vec<String>, String> {
    rep.send("policy", "run", &tr!("正在备份并清除 Windows 更新策略…"));
    if policy_key().is_none() {
        rep.send("policy", "done", &tr!("没有需要清除的策略"));
        return Ok(vec![tr!("✔ 没有 Windows 更新策略，不需要清除")]);
    }
    let dir = new_registry_backup_dir()?;
    let full_key = format!(r"HKEY_LOCAL_MACHINE\{POLICY_SUBKEY}");
    let fname = format!("0001_{POLICY_CATEGORY}.reg");
    let file = dir.join(&fname);
    if crate::registry::export_key(&full_key, &file).is_err() {
        let _ = fs::remove_dir_all(&dir);
        return Err(tr!("备份失败，没有做任何改动"));
    }
    let index = serde_json::to_string_pretty(&vec![policy_backup_entry(&full_key, &fname)]).unwrap_or_default();
    let _ = util::write_atomic(&dir.join("index.json"), index);
    if let Err(e) = RegKey::predef(HKEY_LOCAL_MACHINE).delete_subkey_all(POLICY_SUBKEY) {
        // a failed tree delete may have removed part of it: keep the backup
        log(&tr!("清除 Windows 更新策略失败：{e}，备份在 {dir}", e, dir = dir.display()));
        return Err(tr!("清除失败：{e}。原来的策略已备份，可以在“注册表”页的“备份与还原”里点“还原”恢复", e));
    }
    log(&tr!("已清除 Windows 更新策略，备份在 {dir}", dir = dir.display()));
    let _ = util::powershell("Restart-Service wuauserv -Force", &[], Duration::from_secs(60));
    rep.send("policy", "done", &tr!("已清除"));
    Ok(vec![
        tr!("✔ 原来的策略已备份到 {dir}。要恢复：在“注册表”页的“备份与还原”里点“还原”", dir = dir.display()),
        tr!("✔ Windows 更新策略已清除，更新服务已重启"),
    ])
}

// ------------------------------------------------------------------ Microsoft Update Catalog

#[derive(Clone, Debug)]
struct CatalogHit {
    guid: String,
    title: String,
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'")
}

fn parse_catalog_search(html: &str) -> Vec<CatalogHit> {
    let mut hits = Vec::new();
    let mut rest = html;
    while let Some(p) = rest.find("_link") {
        let before = &rest[..p];
        let after = &rest[p + 5..];
        let guid: String = before.chars().rev().take(36).collect::<Vec<_>>().into_iter().rev().collect();
        let valid = guid.len() == 36 && guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
        let quoted = after.starts_with('\'') || after.starts_with('"');
        if valid && quoted {
            if let (Some(gt), Some(end)) = (after.find('>'), after.find("</a>")) {
                if gt < end {
                    let title = html_unescape(&after[gt + 1..end].split_whitespace().collect::<Vec<_>>().join(" "));
                    if !hits.iter().any(|h: &CatalogHit| h.guid == guid) {
                        hits.push(CatalogHit { guid, title });
                    }
                }
            }
        }
        rest = after;
    }
    hits
}

pub(crate) fn parse_download_urls(html: &str) -> Vec<String> {
    let mut v = Vec::new();
    for part in html.split(".url = ").skip(1) {
        let q = part.chars().next().unwrap_or(' ');
        if q != '\'' && q != '"' {
            continue;
        }
        if let Some(end) = part[1..].find(q) {
            let u = part[1..1 + end].to_string();
            if !v.contains(&u) {
                v.push(u);
            }
        }
    }
    v
}

pub fn is_microsoft_url(url: &str) -> bool {
    drivers::https_host_in(url, &["microsoft.com", "windowsupdate.com"])
}

/// Certificate names Microsoft signs update packages with (compared exactly).
const MICROSOFT_SIGNERS: &[&str] = &["Microsoft Corporation", "Microsoft Windows"];

struct OsInfo {
    arch: String, // x64 / arm64 / x86
    display: String,
    build: String,
    server: bool,
}

fn os_info() -> OsInfo {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok();
    let get = |n: &str| k.as_ref().and_then(|k| k.get_value::<String, _>(n).ok()).unwrap_or_default();
    let arch = match util::native_arch().to_uppercase().as_str() {
        "ARM64" => "arm64",
        "X86" => "x86",
        _ => "x64",
    };
    OsInfo { arch: arch.into(), display: get("DisplayVersion"), build: get("CurrentBuild"), server: get("InstallationType").eq_ignore_ascii_case("server") }
}

/// How well a catalog entry fits this PC. `revision` is the update revision from Windows
/// Update's own title, e.g. "10253" from "(26300.10253)".
fn catalog_score(title: &str, os: &OsInfo, revision: &str) -> i32 {
    let t = title.to_lowercase();
    let mut s = 0;
    let has_arm = t.contains("arm64");
    let has_x64 = t.contains("x64");
    let has_x86 = t.contains("x86") && !has_x64;
    match os.arch.as_str() {
        "arm64" => s += if has_arm { 10 } else if has_x64 || has_x86 { -100 } else { 0 },
        "x86" => s += if has_x86 { 10 } else if has_x64 || has_arm { -100 } else { 0 },
        _ => s += if has_x64 { 10 } else if has_arm || has_x86 { -100 } else { 0 },
    }
    if t.contains("server") != os.server {
        s -= 50;
    }
    if t.contains("dynamic update") {
        s -= 50;
    }
    let build: u32 = os.build.parse().unwrap_or(0);
    let win11 = build >= 22000;
    if t.contains("windows 10") && win11 && !t.contains("windows 11") {
        s -= 40;
    }
    if t.contains("windows 11") && !win11 {
        s -= 40;
    }
    if !os.display.is_empty() {
        let dv = os.display.to_lowercase();
        if t.contains(&format!("version {dv}")) {
            s += 6;
        } else if t.contains("version ") {
            s -= 8;
        }
    }
    if !os.build.is_empty() && t.contains(&format!("({}.", os.build)) {
        s += 5;
    }
    if !revision.is_empty() && t.contains(&format!(".{revision})")) {
        s += 3;
    }
    s
}

fn revision_of(title: &str) -> String {
    // "(26300.10253)" -> "10253"
    title
        .rsplit('(')
        .find_map(|p| {
            let inner = p.split(')').next()?;
            let (a, b) = inner.split_once('.')?;
            (a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()) && !b.is_empty()).then(|| b.to_string())
        })
        .unwrap_or_default()
}

/// SHA-1 that Microsoft puts in catalog file names: "...-x64_953449672073f8fb99badb4cc6d5d7849b9c83e8.msu"
pub(crate) fn sha1_in_name(name: &str) -> Option<String> {
    let stem = name.rsplit_once('.')?.0;
    let h = stem.rsplit('_').next()?;
    (h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_lowercase())
}

/// Install an update straight from catalog.update.microsoft.com with DISM.
/// `wu_title` is Windows Update's title for it (used to pick the right edition), may be empty.
pub fn catalog_install(kb: &str, wu_title: &str, s: &Settings, rep: &Reporter) -> ItemResult {
    let kb = kb.trim().to_uppercase();
    let mut r = ItemResult {
        id: kb.clone(),
        name: kb.clone(),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    };
    let fail = |r: &mut ItemResult, msg: String| {
        rep.send(&r.id, "error", &msg);
        r.message = msg;
    };
    if !(kb.starts_with("KB") && kb.len() >= 8 && kb[2..].chars().all(|c| c.is_ascii_digit())) {
        fail(&mut r, tr!("{kb} 不是有效的 KB 编号", kb));
        return r;
    }
    let item = kb.clone();
    // the elevated app runs what it checked from here: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        fail(&mut r, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"));
        return r;
    }
    rep.send(&item, "search", &tr!("正在微软官方更新目录（catalog.update.microsoft.com）查找 {kb}…", kb));
    let client = match drivers::http() {
        Ok(c) => c,
        Err(e) => {
            fail(&mut r, e);
            return r;
        }
    };
    let html = match client
        .get(format!("https://www.catalog.update.microsoft.com/Search.aspx?q={kb}"))
        .timeout(Duration::from_secs(60))
        .send()
        .and_then(|x| x.text())
    {
        Ok(h) => h,
        Err(e) => {
            fail(&mut r, tr!("连不上微软更新目录：{e}", e = crate::drivers::web_error(e)));
            return r;
        }
    };
    // the catalog answers bursts (right after a driver scan) with a page that has no results
    if html.contains("searchThrottled") {
        fail(&mut r, tr!("微软更新目录暂时拒绝了查询（短时间内查得太多），请过几分钟再试"));
        return r;
    }
    let os = os_info();
    let rev = revision_of(wu_title);
    let mut hits: Vec<(i32, CatalogHit)> = parse_catalog_search(&html)
        .into_iter()
        .filter(|h| h.title.to_uppercase().contains(&kb))
        .map(|h| (catalog_score(&h.title, &os, &rev), h))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((score, hit)) = hits.first().cloned() else {
        fail(&mut r, tr!("微软更新目录里没有找到 {kb}", kb));
        return r;
    };
    if score < 10 {
        fail(&mut r, tr!("微软更新目录里的 {kb} 没有适合这台电脑（{version} {arch}）的版本", kb, version = os.display, arch = os.arch));
        return r;
    }
    r.name = hit.title.clone();
    r.checks.push(tr!("✔ 在微软官方目录找到：{title}", title = hit.title));
    let body = format!(
        "updateIDs={}",
        drivers::url_encode(&format!("[{{\"size\":0,\"languages\":\"\",\"uidInfo\":\"{0}\",\"updateID\":\"{0}\"}}]", hit.guid))
    );
    let dl = match client
        .post("https://www.catalog.update.microsoft.com/DownloadDialog.aspx")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .timeout(Duration::from_secs(60))
        .send()
        .and_then(|x| x.text())
    {
        Ok(h) => h,
        Err(e) => {
            fail(&mut r, tr!("拿不到下载地址：{e}", e = crate::drivers::web_error(e)));
            return r;
        }
    };
    let urls: Vec<String> = parse_download_urls(&dl).into_iter().filter(|u| is_microsoft_url(u)).collect();
    if urls.is_empty() {
        fail(&mut r, tr!("微软更新目录没有给出下载地址"));
        return r;
    }
    let dir = sub_dir("downloads").join(format!("catalog_{kb}"));
    let _ = fs::create_dir_all(&dir);
    let cleanup = |dir: &Path| {
        if s.delete_installers {
            let _ = fs::remove_dir_all(dir);
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    let n = urls.len();
    // what the user approves when no antivirus could look at them: exactly these files
    let all_files = trust::files_value(&urls.iter().filter_map(|u| sha1_in_name(u.rsplit('/').next().unwrap_or_default())).collect::<Vec<_>>());
    for (i, u) in urls.iter().enumerate() {
        let name = util::safe_name(u.rsplit('/').next().unwrap_or("update.msu"));
        let dest = dir.join(&name);
        let k = i + 1;
        let msg = if n > 1 { tr!("正在从微软服务器下载 第 {k}/{n} 个文件 {name}…", k, n, name) } else { tr!("正在从微软服务器下载 {name}…", name) };
        rep.send(&item, "download", &msg);
        let expected = sha1_in_name(&name);
        // the file name carries the catalog's SHA-1; without one there is nothing to check it against
        if expected.is_none() {
            fail(&mut r, tr!("{name} 的文件名里没有微软目录的校验值，没法核对，已拒绝安装", name));
            cleanup(&dir);
            return r;
        }
        let have = dest.exists() && expected.as_ref().map(|e| verify::sha1_file(&dest).ok().as_ref() == Some(e)).unwrap_or(false);
        if !have {
            if let Err(e) = drivers::download_checked(u, &dest, &item, rep, is_microsoft_url) {
                fail(&mut r, e);
                cleanup(&dir);
                return r;
            }
        }
        let msg = if n > 1 { tr!("正在检查 第 {k}/{n} 个文件 的哈希和微软签名…", k, n) } else { tr!("正在检查 {name} 的哈希和微软签名…", name) };
        rep.send(&item, "verify", &msg);
        if let Some(e) = expected {
            match verify::sha1_file(&dest) {
                Ok(h) if h == e => r.checks.push(tr!("✔ {name}：哈希和微软目录一致", name)),
                _ => {
                    fail(&mut r, tr!("{name} 的哈希和微软目录不一致，已拒绝安装", name));
                    cleanup(&dir);
                    return r;
                }
            }
        }
        let sig = verify::authenticode(&dest);
        if sig.state != SigState::Valid || !MICROSOFT_SIGNERS.contains(&sig.signer.as_str()) {
            fail(&mut r, tr!("{name} 的签名检查没通过（{signer} {detail}），已拒绝安装", name, signer = sig.signer, detail = sig.detail));
            cleanup(&dir);
            return r;
        }
        r.checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
        if s.defender_scan {
            let msg = if n > 1 {
                tr!("正在用 Microsoft Defender 扫描 第 {k}/{n} 个文件 （大文件要一两分钟）…", k, n)
            } else {
                tr!("正在用 Microsoft Defender 扫描 {name}（大文件要一两分钟）…", name)
            };
            rep.send(&item, "verify", &msg);
            match trust::scanned(&dest, &kb, &all_files) {
                Ok(line) if line.starts_with('✔') || r.checks.contains(&line) => {}
                Ok(line) => r.checks.push(line),
                Err(stopped) => {
                    // held: the files stay for the answer (a cumulative update has several GB)
                    if matches!(stopped, trust::Stop::No(_)) {
                        cleanup(&dir);
                    }
                    stopped.put(&mut r, &item, rep);
                    return r;
                }
            }
        }
        files.push(dest);
    }
    let (targets, checkpoints) = dism_targets(&files, &kb);
    if checkpoints > 0 {
        r.checks.push(tr!("ℹ 这个更新需要先装 {n} 个前置的检查点更新，DISM 会按顺序自动装", n = checkpoints));
    }
    // several parts: each is tried, and one that fits this PC is enough
    let parts = targets.len();
    let mut installed = 0;
    let mut last_error = String::new();
    for target in targets {
        let name = target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        match dism_add(target, &kb, &item, rep) {
            Ok(()) => {
                installed += 1;
                if parts > 1 {
                    r.checks.push(tr!("✔ {name}：DISM 报告安装成功", name));
                }
            }
            Err((code, _)) if code == NOT_APPLICABLE && parts > 1 => r.checks.push(tr!("ℹ {name}：不适用于这台电脑，跳过", name)),
            Err((_, m)) => {
                if parts > 1 {
                    r.checks.push(tr!("⚠ {name}：{message}", name, message = m));
                }
                last_error = m;
            }
        }
    }
    if installed > 0 && last_error.is_empty() {
        r.ok = true;
        r.verified = true;
        r.reboot = true;
        r.message = tr!("已用 DISM 装好，重启电脑后完成安装");
        if parts == 1 {
            r.checks.push(tr!("✔ DISM 报告安装成功"));
        }
        rep.send(&item, "done", &r.message);
    } else if last_error.is_empty() {
        fail(&mut r, not_applicable());
    } else {
        r.reboot = installed > 0;
        fail(&mut r, last_error);
    }
    if installed > 0 {
        system::mark_reboot_needed(&tr!("{kb}（微软目录直接安装）", kb));
    }
    if r.ok && s.delete_installers {
        r.checks.push(tr!("✔ 下载的安装包已删除"));
    }
    cleanup(&dir);
    r
}

/// CBS_E_NOT_APPLICABLE: the package doesn't fit this Windows.
const NOT_APPLICABLE: u32 = 0x800F081E;

fn not_applicable() -> String {
    tr!("这个包不适用于这台电脑（可能已经装上了同版本或更新的版本）")
}

/// Which of an update's files DISM gets, and how many of the others are checkpoints it finds in the
/// same folder by itself. A cumulative update's own file carries its KB number and the rest are its
/// checkpoints. A Windows 10 .NET update is published under a number of its own and consists of one
/// file per .NET version (KB5044091 = KB5044020 for 3.5/4.8 and KB5044029 for 3.5/4.8.1): no file
/// carries the number, and each has to be tried.
fn dism_targets<'a>(files: &'a [PathBuf], kb: &str) -> (Vec<&'a PathBuf>, usize) {
    let low = kb.to_lowercase();
    match files.iter().find(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(&low))) {
        Some(f) => (vec![f], files.len() - 1),
        None => (files.iter().collect(), 0),
    }
}

/// Install one package file with DISM; an error carries DISM's code (0 when it never answered).
fn dism_add(target: &Path, kb: &str, item: &str, rep: &Reporter) -> Result<(), (u32, String)> {
    rep.send(item, "install", &tr!("正在用 DISM 安装 {kb}（通常 10–40 分钟，期间别关机）…", kb));
    let mut cmd = Command::new(format!("{}\\System32\\Dism.exe", util::windir()));
    {
        use std::os::windows::process::CommandExt;
        cmd.args(["/Online", "/Add-Package"]);
        cmd.raw_arg(format!("/PackagePath:\"{}\"", target.display()));
        cmd.args(["/NoRestart", "/English"]);
    }
    let mut last = -1.0f64;
    let rep2 = rep.clone();
    let item2 = item.to_string();
    let out = util::run_stream(cmd, Duration::from_secs(3 * 3600), |line| {
        if let Some(p) = percent_in(line) {
            if (p - last).abs() >= 0.5 {
                last = p;
                rep2.percent(&item2, "install", &tr!("正在安装 {p:.1}%（通常 10–40 分钟，期间别关机）", p), p);
            }
        }
    });
    match out {
        Err(e) => Err((0, e)),
        Ok(o) if o.timed_out => Err((0, tr!("安装超过 3 小时没完成，已停止"))),
        Ok(o) => match o.code_u32().unwrap_or(1) {
            0 | 3010 => Ok(()),
            NOT_APPLICABLE => Err((NOT_APPLICABLE, not_applicable())),
            code => {
                let e = wuerr::explain(code);
                Err((code, tr!("DISM 安装失败（{code}）：{meaning}", code = e.code, meaning = e.meaning)))
            }
        },
    }
}

// ------------------------------------------------------------------ the full ladder

/// Try everything, in the order that fixes most cases, until the update installs:
/// repair what the error points to -> retry through Windows Update -> install from the
/// Microsoft Update Catalog with DISM. Reports every step.
pub fn fix_update(kb: &str, title: &str, code: u32, s: &Settings, rep: &Reporter) -> ItemResult {
    let item = if kb.is_empty() { "fix".to_string() } else { kb.to_string() };
    let e = wuerr::explain(code);
    let mut r = ItemResult {
        id: item.clone(),
        name: if title.is_empty() { item.clone() } else { title.to_string() },
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![tr!("ℹ 错误 {code}：{meaning}", code = e.code, meaning = e.meaning)],
        ..Default::default()
    };
    let done = |r: &mut ItemResult, msg: String, ok: bool| {
        rep.send(&r.id, if ok { "done" } else { "error" }, &msg);
        r.message = msg;
        r.ok = ok;
    };
    match e.family.as_str() {
        "na" => {
            done(&mut r, tr!("这个更新不适用于这台电脑，不需要修"), true);
            return r;
        }
        "space" | "policy" | "upgrade" => {
            done(&mut r, tr!("这个错误要先手动处理：{fix}", fix = e.fix), false);
            return r;
        }
        _ => {}
    }
    let reboot_pending = system::reboot_pending();
    // "Restart first" errors: resetting components now would only make it worse.
    if e.family == "reboot" && reboot_pending {
        done(
            &mut r,
            tr!("这个错误是因为电脑还在等着重启，现在修不了也不用修。请先重启电脑（重启时如果显示“正在处理更新”，别关机），重启后再装一次；重启后还失败，再来用强力修复"),
            false,
        );
        return r;
    }
    // Updates without a KB number are almost always drivers: resetting update components or
    // reinstalling Windows does not help with those.
    if kb.is_empty() {
        done(
            &mut r,
            tr!("这一项没有 KB 编号（通常是驱动更新），重置更新组件和重装系统都帮不上忙。请到「驱动更新」页重新扫描，从那里重新安装；如果那里没有它了，说明 Windows 更新已经不再提供，可以忽略"),
            false,
        );
        return r;
    }
    if reboot_pending {
        r.checks.push(tr!("⚠ 电脑有一个待完成的重启。如果下面的步骤都失败，请先重启再试一次"));
    }
    // 1. repair what the error points to
    let mut steps: Vec<&str> = Vec::new();
    if e.steps.iter().any(|x| x == "services") && !disabled_services().is_empty() {
        steps.push("services");
    }
    match e.family.as_str() {
        // the restart already happened: just retry below, no reset
        "reboot" => {}
        "store" => {
            if e.steps.iter().any(|x| x == "cleanup") {
                steps.push("cleanup");
            }
            steps.push("dism");
        }
        "network" => {
            // only when the error points at the network path (a proxy or DNS that doesn't answer):
            // a 503 from Microsoft's servers ("retry" only) says nothing about this PC's proxy
            // nor does a wrong clock, which breaks every secure connection by itself
            if matches!(clock_skew(), Ok(x) if x.abs() > CLOCK_OFF) {
                steps.push("time");
            } else if points_at_network(&e) && winhttp_proxy().is_some() {
                steps.push("proxy");
            }
        }
        _ => steps.push("reset"),
    }
    for st in steps {
        let res = match st {
            "services" => fix_services(rep),
            "proxy" => fix_proxy(rep),
            "time" => fix_time(rep),
            "reset" => reset_components(rep),
            "cleanup" => {
                let x = repair::dism("cleanup", rep);
                if x.ok { Ok(vec![format!("✔ {}", x.message)]) } else { Err(x.message) }
            }
            _ => {
                let x = repair::dism("restore", rep);
                if x.ok { Ok(vec![tr!("✔ DISM：{message}", message = x.message)]) } else { Err(x.message) }
            }
        };
        match res {
            Ok(c) => r.checks.extend(c),
            Err(m) => r.checks.push(format!("⚠ {m}")),
        }
    }
    // 2. retry through Windows Update
    if !kb.is_empty() {
        rep.send(&item, "search", &tr!("正在让 Windows 更新重新安装这个更新…"));
        let res = wu::install(&[kb.to_string()], "", rep);
        if let Some(x) = res.into_iter().next() {
            if x.ok {
                r.checks.extend(x.checks);
                r.reboot = x.reboot;
                r.verified = true;
                done(&mut r, tr!("修好了：{message}", message = x.message), true);
                return r;
            }
            r.checks.push(tr!("⚠ Windows 更新重试：{message}", message = x.message));
        }
        // 3. Microsoft Update Catalog + DISM
        let c = catalog_install(kb, title, s, rep);
        r.checks.extend(c.checks.clone());
        if c.action.is_some() {
            // the answer is for the catalog's package: the steps before it are done (main.ts allowFix)
            (r.id, r.action, r.message) = (c.id, c.action, c.message);
            return r;
        }
        if c.ok {
            r.reboot = true;
            r.verified = true;
            done(&mut r, tr!("修好了：已从微软官方目录直接安装，重启后完成"), true);
            return r;
        }
        r.checks.push(tr!("⚠ 官方目录直接安装：{message}", message = c.message));
    }
    done(
        &mut r,
        tr!("能自动做的都试过了，还是装不上。最后一招：设置 → 系统 → 恢复 →「使用 Windows 更新修复问题」，它会重新安装当前版本的 Windows，保留文件、应用和设置（约 1 小时）"),
        false,
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defenders_notes_about_a_failed_definition_update() {
        let ok = |at| defender::DefinitionNote { at, failed: None };
        let bad = |at, code| defender::DefinitionNote { at, failed: Some((code, "SAID".into())) };
        let failed = |code| Defs::Failed(code, "SAID".into());
        assert_eq!(definitions_after(&[], 1000), Defs::Unknown);
        // the one nearest to Windows Update's own time, before or after it, and none of another day
        assert_eq!(definitions_after(&[ok(10), bad(998, 0x80070241), bad(1060, 0x80072EE7)], 1000), failed(0x80070241));
        assert_eq!(definitions_after(&[bad(1003, 0x80070241)], 1000), failed(0x80070241));
        assert_eq!(definitions_after(&[bad(1000 + 2 * SAME_FAILURE_SECS, 0x80072EE7)], 1000), Defs::Unknown);
        // updated since, also long after: over. Not by an update before it
        assert_eq!(definitions_after(&[bad(1000, 0x80070241), ok(9000), ok(5000)], 1000), Defs::Updated(9000));
        assert_eq!(definitions_after(&[ok(999), bad(1004, 0x80070241)], 1000), failed(0x80070241));
    }

    #[test]
    fn a_net_update_in_two_files_gets_both() {
        let f = |v: &[&str]| v.iter().map(|n| PathBuf::from(format!("C:\\d\\{n}"))).collect::<Vec<_>>();
        let net = f(&["windows10.0-kb5044020-x64-ndp48_1a.msu", "windows10.0-kb5044029-x64-ndp481_2b.msu"]);
        assert_eq!(dism_targets(&net, "KB5044091"), (net.iter().collect(), 0));
        // a cumulative update with a checkpoint: its own file, wherever it stands
        let cu = f(&["windows11.0-kb5043080-x64_3c.msu", "windows11.0-kb5068861-x64_4d.msu"]);
        assert_eq!(dism_targets(&cu, "KB5068861"), (vec![&cu[1]], 1));
        assert_eq!(dism_targets(&cu, "KB5043080"), (vec![&cu[0]], 1));
        assert_eq!(dism_targets(&cu[..1], "KB1"), (vec![&cu[0]], 0));
    }

    #[test]
    fn clock_off_by_years_is_told_in_days() {
        assert!(clock_text(-600).contains("10") && clock_text(600).contains("10"));
        // how many of the connections worked is said; a wrong clock is the bigger news
        let line = |ok: usize, skew: Result<i64, String>| {
            let c = connection_check(ok, skew);
            (c.level, c.fix, c.detail)
        };
        assert_eq!(line(5, Ok(2)).0, "ok");
        let shaky = line(2, Ok(2));
        assert!(shaky.0 == "warn" && shaky.1 == "network" && shaky.2.contains('5') && shaky.2.contains('2'), "{shaky:?}");
        assert_eq!((line(0, Err("x".into())).0, line(1, Ok(86400 * 9)).1), ("warn".into(), "time".into()));
        assert!(clock_text(-3 * 365 * 86400).contains("1095"));
    }

    #[test]
    fn restart_names_each_device_once() {
        let d = |i: &str, n: &str| (i.to_string(), n.to_string());
        let one = [d(r"USB\VID_0B05&PID_1A49&MI_00\9&1", "ROG DELTA S EVA EDITION"), d(r"USB\VID_0B05&PID_1A49&MI_05\9&2", "ROG DELTA S EVA EDITION")];
        assert_eq!(waiting_names(&one), vec!["ROG DELTA S EVA EDITION"]);
        let many = [d("a", "A"), d("b", "B"), d("c", ""), d("d", "C"), d("e", "D")];
        assert_eq!(waiting_names(&many), vec!["A", "B", "C", "…"]);
        assert!(waiting_names(&[]).is_empty());
    }

    #[test]
    fn restart_list_skips_what_an_earlier_restart_finished() {
        // the 9800X3D's history on 2026-12-21 (newest first), booted 2026-12-20 12:00 UTC
        let at = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap().and_utc().timestamp();
        let item = |title: &str, when: &str, in_progress: bool, code: &str| HistoryItem {
            kb: kb_of(title),
            title: title.into(),
            date: when.into(),
            ok: !in_progress && code.is_empty(),
            result: String::new(),
            code: code.into(),
            operation: String::new(),
            in_progress,
            install: true,
            when: at(when),
        };
        let items = [
            item("Windows 11, version 26H2", "2026-12-21 00:38", true, "0x80242014"),
            item("Windows 11, version 26H2", "2026-12-21 00:10", false, "0x80240034"),
            item("2026-12 .NET Framework Security Update (KB5137282)", "2026-12-20 23:15", true, "0x80242014"),
            item("2026-06 Security Update (KB5094126) (26200.8655)", "2026-06-22 22:45", true, "0x80242014"),
        ];
        let boot = at("2026-12-20 12:00");
        assert_eq!(still_pending(&items, boot), ["Windows 11, version 26H2", "2026-12 .NET Framework Security Update (KB5137282)"]);
        // after the next restart nothing of it is pending any more
        assert!(still_pending(&items, at("2026-12-21 01:00")).is_empty());
        // a newer failure of the same update hides its older "waiting" entry, as before
        let mut again = vec![item("Windows 11, version 26H2", "2026-12-21 00:50", false, "0x80240034")];
        again.extend(items.iter().cloned());
        assert_eq!(still_pending(&again, boot), ["2026-12 .NET Framework Security Update (KB5137282)"]);
    }

    #[test]
    fn the_reset_reports_what_it_saw() {
        let ok = reset_report("SD=True;CR=True;JOBS=3;LEFT=0;SVC=cryptsvc=Running,bits=Running,wuauserv=Running");
        assert!(ok.iter().all(|c| c.starts_with('✔')), "{ok:?}");
        assert!(ok[2].contains('3'));
        let bad = reset_report("SD=True;CR=False;JOBS=-1;LEFT=-1;SVC=cryptsvc=Running,bits=Running,wuauserv=Stopped");
        assert!(bad[1].starts_with('⚠') && bad[2].starts_with('⚠') && bad[3].starts_with('⚠'), "{bad:?}");
        assert!(bad[3].contains("Stopped"));
        let stuck = reset_report("SD=True;CR=True;JOBS=2;LEFT=1;SVC=");
        assert!(stuck[2].starts_with('⚠') && stuck[3].starts_with('⚠'), "{stuck:?}");
        // cancelled, but the second read failed: not confirmed (0.8.18 review)
        let unread = reset_report("SD=True;CR=True;JOBS=3;LEFT=-1;OTHER=2;SVC=cryptsvc=Running,bits=Running,wuauserv=Running");
        assert!(unread[2].starts_with('⚠'), "{unread:?}");
        assert!(unread[3].starts_with('ℹ') && unread[3].contains('2'), "other programs' jobs are named, untouched: {unread:?}");
        assert!(unread[4].starts_with('✔'));
    }

    /// Several scans ask Windows Update at once when the app starts: each must get an answer
    /// (`wu::first_call`). Only the first calls of a process can fail, so run it some 30 times:
    /// `cargo test --lib live_history_together -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_history_together() {
        let all = std::sync::Barrier::new(8);
        let failed: Vec<String> = std::thread::scope(|s| {
            let t: Vec<_> = (0..8).map(|_| s.spawn(|| (all.wait(), history().error).1)).collect();
            t.into_iter().map(|t| t.join().unwrap()).filter(|e| !e.is_empty()).collect()
        });
        assert!(failed.is_empty(), "{} of 8 failed: {failed:?}", failed.len());
    }

    #[test]
    fn a_busy_server_leaves_the_proxy_alone() {
        use crate::wuerr::explain;
        assert!(!points_at_network(&explain(0x80244022)), "503: Microsoft's servers, retry only");
        assert!(points_at_network(&explain(0x8024402C)), "proxy or DNS can't find the server");
        assert!(points_at_network(&explain(0x80072EFD)), "can't connect");
        assert_eq!(proxy_restore_command("10.0.0.1:8080", ""), r#"netsh winhttp set proxy proxy-server="10.0.0.1:8080""#);
        assert_eq!(proxy_restore_command("p:3128", "<local>;*.corp"), r#"netsh winhttp set proxy proxy-server="p:3128" bypass-list="<local>;*.corp""#);
    }
    #[test]
    fn kb_numbers() {
        assert_eq!(kb_of("2026-12 Update (KB5143899) (26300.10253)"), "KB5143899");
        assert_eq!(kb_of("Security Intelligence Update for Microsoft Defender Antivirus - KB2267602 (Version 1.4)"), "KB2267602");
        assert_eq!(kb_of("Intel - System - 2.2.100.48"), "");
        assert_eq!(revision_of("2026-12 Update (KB5143899) (26300.10253)"), "10253");
        assert!(is_store_app("9WZDNCRFJBH4-Microsoft.Windows.Photos"));
        let pkgs = vec![("microsoft.windows.photos".to_string(), "2026-11-20 08:00".to_string())];
        assert!(store_failure_current("9WZDNCRFJBH4-Microsoft.Windows.Photos", "2026-11-24 00:02", &pkgs));
        assert!(!store_failure_current("9WZDNCRFJBH4-Microsoft.Windows.Photos", "2026-11-19 00:02", &pkgs));
        assert!(!store_failure_current("9WZDNCRFJBH4-Microsoft.Windows.Photos", "2026-11-20 08:00", &pkgs));
        assert!(!store_failure_current("9WZDNCRFHWKN-MICROSOFT.WINDOWSSOUNDRECORDER", "2026-11-24 00:02", &pkgs));
        assert!(!is_store_app("2026-12 Update (KB5143899) (26300.10253)"));
    }
    /// The Setup log of the BD790i (2026-12-18) as wevtutil prints it, trimmed: KB5137282 failed in
    /// Windows Update at 11:56:06 local (18:56:06 UTC), then waited for a restart and was installed.
    const SETUP_XML: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Servicing' Guid='{bd12f3b8-fc40-4a61-a307-b7a013a069c1}'/><EventID>2</EventID><Version>0</Version><Level>0</Level><Task>1</Task><Opcode>0</Opcode><Keywords>0x8000000000000000</Keywords><TimeCreated SystemTime='2026-12-19T00:16:18.7952529Z'/><EventRecordID>11672</EventRecordID><Correlation/><Execution ProcessID='3112' ThreadID='4128'/><Channel>Setup</Channel><Computer>7945HX4080</Computer><Security UserID='S-1-5-18'/></System><UserData><CbsPackageChangeState xmlns='http://manifests.microsoft.com/win/2004/08/windows/setup_provider'><PackageIdentifier>KB5137282</PackageIdentifier><IntendedPackageState>5112</IntendedPackageState><IntendedPackageStateTextized>Installed</IntendedPackageStateTextized><ErrorCode>0x0</ErrorCode><Client>UpdateAgentLCU</Client></CbsPackageChangeState></UserData></Event>\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Servicing' Guid='{bd12f3b8-fc40-4a61-a307-b7a013a069c1}'/><EventID>4</EventID><Version>0</Version><Level>0</Level><Task>1</Task><Opcode>0</Opcode><Keywords>0x8000000000000000</Keywords><TimeCreated SystemTime='2026-12-19T00:12:13.7171075Z'/><EventRecordID>11671</EventRecordID><Correlation/><Execution ProcessID='10072' ThreadID='31552'/><Channel>Setup</Channel><Computer>7945HX4080</Computer><Security UserID='S-1-5-18'/></System><UserData><CbsPackageChangeState xmlns='http://manifests.microsoft.com/win/2004/08/windows/setup_provider'><PackageIdentifier>KB5137282</PackageIdentifier><IntendedPackageState>5112</IntendedPackageState><IntendedPackageStateTextized>Installed</IntendedPackageStateTextized><ErrorCode>0x0</ErrorCode><Client>UpdateAgentLCU</Client></CbsPackageChangeState></UserData></Event>\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Servicing' Guid='{bd12f3b8-fc40-4a61-a307-b7a013a069c1}'/><EventID>2</EventID><Version>0</Version><Level>0</Level><Task>1</Task><Opcode>0</Opcode><Keywords>0x8000000000000000</Keywords><TimeCreated SystemTime='2026-12-18T18:55:50.0201404Z'/><EventRecordID>11647</EventRecordID><Correlation/><Execution ProcessID='24524' ThreadID='24532'/><Channel>Setup</Channel><Computer>7945HX4080</Computer><Security UserID='S-1-5-18'/></System><UserData><CbsPackageChangeState xmlns='http://manifests.microsoft.com/win/2004/08/windows/setup_provider'><PackageIdentifier>KB5137282</PackageIdentifier><IntendedPackageState>5064</IntendedPackageState><IntendedPackageStateTextized>Staged</IntendedPackageStateTextized><ErrorCode>0x0</ErrorCode><Client>UpdateAgentLCU</Client></CbsPackageChangeState></UserData></Event>";
    #[test]
    fn failure_the_servicing_stack_finished() {
        let ev = servicing_events(SETUP_XML);
        assert_eq!(ev.len(), 3);
        assert_eq!((ev[0].id, ev[0].package.as_str(), ev[0].state, ev[0].error), (2, "KB5137282", CBS_INSTALLED, 0));
        assert_eq!(ev[1].id, 4);
        assert_eq!(ev[2].state, 5064);
        let failed = chrono::DateTime::parse_from_rfc3339("2026-12-18T18:56:06Z").unwrap().timestamp();
        // installed at the restart: the failure is settled (the time is shown in this PC's zone)
        assert!(matches!(cbs_after(&ev, "kb5137282", failed), Some(Cbs::Installed(_))));
        // between the "reboot is necessary" event and the restart it only waits for the restart
        let before_restart: Vec<ServicingEvent> = ev.iter().filter(|e| e.id != 2 || e.state != CBS_INSTALLED).cloned().collect();
        assert_eq!(cbs_after(&before_restart, "KB5137282", failed), Some(Cbs::NeedsRestart));
        // right after the failure only the earlier "Staged" event exists: still a failure
        let at_failure: Vec<ServicingEvent> = ev.iter().filter(|e| e.state == 5064).cloned().collect();
        assert_eq!(cbs_after(&at_failure, "KB5137282", failed), None);
        // another package, or events from before the failure, say nothing
        assert_eq!(cbs_after(&ev, "KB5143579", failed), None);
        let later = chrono::DateTime::parse_from_rfc3339("2026-12-19T01:00:00Z").unwrap().timestamp();
        assert_eq!(cbs_after(&ev, "KB5137282", later), None);
        // a failed change (error code) leaves Windows Update's failure as it is
        let mut bad = ev.clone();
        bad[0].error = 0x800f0922;
        assert_eq!(cbs_after(&bad, "KB5137282", failed), None);
        assert!(servicing_events("").is_empty());
    }

    /// Read-only: every line of the health check on this PC, and how long it takes.
    #[test]
    #[ignore]
    fn live_health() {
        let t = std::time::Instant::now();
        for c in super::health() {
            println!("{:<5} {} | {} | {}", c.level, c.title, c.detail, c.fix);
        }
        println!("{:?}", t.elapsed());
    }

    /// What the Windows Update page lists as failed on this PC, and what the Setup log says about
    /// each KB (read-only). `cargo test --lib live_wu_failing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wu_failing() {
        let t = std::time::Instant::now();
        let mut h = history();
        println!("history: {} entries, error {:?}, {} ms", h.items.len(), h.error, t.elapsed().as_millis());
        let t = std::time::Instant::now();
        name_devices(&mut h.failing);
        println!("devices of failed drivers: {} ms", t.elapsed().as_millis());
        let t = std::time::Instant::now();
        let notes = defender::definition_notes(chrono::Utc::now().timestamp() - 60 * 86400);
        println!("Defender's notes about its definitions: {:?}, {} ms", notes.as_ref().map(|n| n.len()), t.elapsed().as_millis());
        for n in notes.iter().flatten().filter(|n| n.failed.is_some()) {
            println!("   {} {:X?}", chrono::DateTime::from_timestamp(n.at, 0).unwrap(), n.failed);
        }
        name_definitions(&mut h.failing);
        for f in &h.failing {
            println!("failing: {} | {} | {} | store {} | restart_pending {} | driver {} may restart {} {:?}", f.title, f.date, f.explain.code, f.store_app, f.restart_pending, f.driver, f.may_restart, f.device);
            println!("   {} | {} | {:?}", f.explain.meaning, f.explain.fix, f.explain.steps);
        }
        let t = std::time::Instant::now();
        let ev = servicing_log().unwrap_or_default();
        println!("Setup log: {} servicing events, {} ms", ev.len(), t.elapsed().as_millis());
        // which entries without a KB name a category: no driver may (`is_driver`)
        unsafe {
            let s = wu::session().unwrap().CreateUpdateSearcher().unwrap();
            let all = s.QueryHistory(0, s.GetTotalHistoryCount().unwrap()).unwrap();
            for i in 0..all.Count().unwrap() {
                let e = all.get_Item(i).unwrap();
                let title = e.Title().map(|b| b.to_string()).unwrap_or_default();
                if kb_of(&title).is_empty() && !is_store_app(&title) {
                    let n = e.cast::<IUpdateHistoryEntry2>().and_then(|x| x.Categories()).and_then(|c| c.Count());
                    println!("no KB: {title} | categories {n:?}");
                }
            }
        }
        for it in h.items.iter().filter(|i| !i.kb.is_empty() && !i.ok).take(10) {
            println!("{} {} {:?}", it.date, it.kb, ev.iter().filter(|e| e.package.eq_ignore_ascii_case(&it.kb)).map(|e| (e.id, e.state)).collect::<Vec<_>>());
        }
    }
    /// Of all devices a driver fits, the one that needs it most is named; one that isn't connected or
    /// that works says so.
    #[test]
    fn a_failed_driver_names_its_device() {
        let dev = |id: &str, present: bool, inf: &str| system::KnownDevice {
            id: id.into(),
            name: format!("Adapter {id}"),
            class: "Net".into(),
            ids: vec!["usb\\vid_0b95&pid_1790&rev_0200".into(), "usb\\vid_0b95&pid_1790".into()],
            present,
            infs: if inf.is_empty() { vec![] } else { vec![inf.into()] },
            previous: String::new(),
        };
        let code = |id: &str| match id {
            "FINE" => Some(0),
            "BROKEN" => Some(43),
            "OFF" => Some(22),
            "EJECTED" => Some(47),
            _ => None,
        };
        let hwid = "usb\\vid_0b95&pid_1790";
        let state = |devs: &[system::KnownDevice]| device_for(devs, hwid, code).map(|d| (d.name, d.state, d.has_driver));
        let (gone, fine, broken, unread) = (dev("GONE", false, "netax.inf"), dev("FINE", true, "netax.inf"), dev("BROKEN", true, ""), dev("UNREAD", true, "netax.inf"));
        assert_eq!(state(&[gone.clone()]), Some(("Adapter GONE".into(), "absent", true)));
        assert_eq!(state(&[dev("GONE", false, "")]).unwrap().2, false);
        assert_eq!(state(&[gone.clone(), fine.clone()]).unwrap().1, "fine");
        assert_eq!(state(&[fine.clone(), broken, gone]).unwrap().1, "trouble");
        assert_eq!(state(&[fine, unread]).unwrap().1, "unknown");
        // connected, no problem reported, but no driver either: not "works"
        assert_eq!(state(&[dev("FINE", true, "")]).unwrap().1, "unknown");
        assert_eq!(device_for(&[dev("FINE", true, "x.inf")], "usb\\vid_1234", code), None);
        // switched off by hand, or ejected and still plugged in: no fault
        assert_eq!(state(&[dev("OFF", true, "netax.inf")]).unwrap().1, "unknown");
        assert_eq!(state(&[dev("EJECTED", true, "netax.inf")]).unwrap().1, "unknown");
        assert_eq!(device_for(&[dev("FINE", true, "x.inf")], "", code), None);
        let wsl = "Windows Subsystem for Linux 3.0.3.0 (x64)";
        assert!(!is_driver(None, true, wsl) && !is_driver(Some(""), false, wsl) && !is_driver(None, false, "Windows 11, version 26H2"));
        assert!(!is_driver(None, false, "Microsoft .NET Sample Update 9.0.1"));
        assert!(is_driver(None, false, "ASIX Net Driver Update (4.22.1.0)") && is_driver(Some(hwid), true, "Sample"));
        assert!(is_feature_update("Windows 11, version 26H2") && is_feature_update("Windows 11, versión 25H2"));
        assert!(!is_feature_update("ASIX Net Driver Update (4.22.1.0)") && !is_feature_update("Windows 11 Sample - Net - 1.2"));
    }
    #[test]
    fn catalog_parsing_and_choice() {
        let html = r##"<a id='4b9b2937-49de-4b47-9842-356d9aa1ee50_link' href= "javascript:void(0);" onclick='goToDetails("4b9b2937-49de-4b47-9842-356d9aa1ee50");' class="x">
            2026-12 Cumulative Update for Windows 11, version 24H2 for x64-based Systems (KB5143899) (26100.10253)
        </a> <a id='ee5d1ba6-f53f-4e16-978d-ef58baf1cb4c_link' href="#">2026-12 Cumulative Update for Windows 11, version 26H2 for arm64-based Systems (KB5143899) (26300.10253)</a>
        <a id='81212b30-5f54-4b3f-8131-49f1625db979_link' href="#">2026-12 Cumulative Update for Windows 11, version 26H2 for x64-based Systems (KB5143899) (26300.10253)</a>"##;
        let hits = parse_catalog_search(html);
        assert_eq!(hits.len(), 3);
        let os = OsInfo { arch: "x64".into(), display: "26H2".into(), build: "26300".into(), server: false };
        let best = hits.iter().max_by_key(|h| catalog_score(&h.title, &os, "10253")).unwrap();
        assert_eq!(best.guid, "81212b30-5f54-4b3f-8131-49f1625db979");
        let dl = "downloadInformation[0].files[0].url = 'https://catalog.sf.dl.delivery.mp.microsoft.com/a/windows11.0-kb5043080-x64_953449672073f8fb99badb4cc6d5d7849b9c83e8.msu';\n downloadInformation[0].files[1].url = 'https://catalog.sf.dl.delivery.mp.microsoft.com/b/windows11.0-kb5143899-x64_d866c29a70d6675bcaee067dc5e21d20e05c889e.msu';";
        let urls = parse_download_urls(dl);
        assert_eq!(urls.len(), 2);
        assert!(urls.iter().all(|u| is_microsoft_url(u)));
        assert_eq!(sha1_in_name("windows11.0-kb5043080-x64_953449672073f8fb99badb4cc6d5d7849b9c83e8.msu").as_deref(), Some("953449672073f8fb99badb4cc6d5d7849b9c83e8"));
        assert!(!is_microsoft_url("https://microsoft.com.evil.example/x.msu"));
        assert!(!is_microsoft_url("http://catalog.sf.dl.delivery.mp.microsoft.com/x.msu"));
        assert!(is_microsoft_url("https://catalog.s.download.windowsupdate.com/x.msu"));
        assert!(!is_microsoft_url("https://evil.com?.microsoft.com/x.msu"));
        assert!(!is_microsoft_url("https://evil.com/.microsoft.com/x.msu"));
        assert!(!is_microsoft_url("https://download.microsoft.com@evil.com/x.msu"));
        assert!(!is_microsoft_url("https://evilmicrosoft.com/x.msu"));
    }
    #[test]
    fn policy_backup_index_entry() {
        let e = policy_backup_entry(r"HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "0001_wu_policy.reg");
        assert_eq!(e.id.len(), 16);
        assert_eq!(e.file, "0001_wu_policy.reg");
        assert_eq!(e.category, "wu_policy");
        assert!(e.value.is_none());
    }
}
