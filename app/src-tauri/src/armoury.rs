//! ASUS Armoury Crate on this PC: whether it is installed, its services, the versions of its
//! components, recent crashes, and one fault RigWise can repair.
//!
//! Everything shown is read from this PC: the app's package name, the services, the Windows event
//! log, and the lists Armoury Crate's updater (ROG Live Service) writes to
//! `%ProgramData%\ASUS\ROG Live Service` (readable by everyone). RigWise asks no ASUS server and
//! installs no ASUS component: updates stay with Armoury Crate's own update page.
//!
//! The fault (7700X / ROG STRIX B650E-I, 2026-12-21): "ASUS HAL Central" failed on every try with
//! error 4152 although its setups ended with code 0. Its lighting parts (one per brand of memory,
//! SSD …) are WiX bundles around an MSI. The MSI writes the part's version to
//! `CLSID\{class}\Instance\{AURA_HAL}\Instance\{part}`, and the updater reads it back from there. An
//! earlier uninstall of Armoury Crate had removed those keys and left SnDDR and NuDDR5Light
//! installed, so their setups found "already installed", wrote nothing, and the updater read
//! version 0 (`FailedVersionMismatch` in its log). The parts' own setups with /repair wrote the keys
//! again, and the next update went through.
//!
//! A second fault RigWise only names (`refused`; ROG Strix G513QY laptop, 2026-12-22): the updater
//! 3.7.6.0 connects to the main service's pipe every 5 s and drops it each time, "Pipe server failed
//! ASUS signature verification". That service was still 6.3.3.0 of 2025-09 beside the app 6.7.6.0. Its
//! signature is timestamped and valid to Windows, but its certificate ran out on 2026-07-30. The 6.7.6.0
//! setup inside the app's package is signed with one valid to 2028; once it had updated the service, the
//! updater accepted it at the first try. While it was refused, VGADll's setup failed with error 10003:
//! it waits two minutes for that connection and then takes the update back.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Serialize;
use winreg::enums::*;
use winreg::RegKey;

use crate::progress::Reporter;
use crate::util::{self, log};
use crate::verify::{self, SigState};

/// The category Armoury Crate's lighting parts register under, below their device class.
const AURA_HAL: &str = "{E9BBD754-6CF4-492E-BA89-782177A2771B}";
/// Armoury Crate in the Microsoft Store's naming; laptops and desktops have the same package.
const PACKAGE: &str = "B9ECED6F.ArmouryCrate_";
const APP_ID: &str = r"shell:AppsFolder\B9ECED6F.ArmouryCrate_qmba6cd70vzyy!App";
/// Crashes and failed service starts are counted this far back.
const DAYS: u32 = 14;
const UNINSTALL: [&str; 2] = [r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"];
const REPAIR_WAIT: Duration = Duration::from_secs(10 * 60);

/// Armoury Crate's services (MyASUS's own are left out): registry name and what it does.
const SERVICES: &[(&str, &str)] = &[
    ("ArmouryCrateService", tk!("Armoury Crate 主服务")),
    ("ArmouryCrateControlInterface", tk!("笔记本控制接口")),
    ("asComSvc", tk!("主板通信")),
    ("LightingService", tk!("AURA 灯光")),
    ("AsusFanControlService", tk!("风扇控制")),
    ("AsusCertService", tk!("华硕证书服务")),
    ("ROG Live Service", tk!("组件更新")),
];

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Service {
    pub name: String,
    pub what: String,
    /// "running", "stopped" (should start by itself but doesn't run), "starting" (Windows started
    /// only minutes ago), "manual", "disabled"
    pub state: &'static str,
}

/// A component as Armoury Crate's updater listed it at its last check.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Part {
    pub name: String,
    /// The lines of Armoury Crate's update page it belongs to ("T1-RTX5070" for AacVGASetup; each of
    /// three headsets for AacHeadSetSetup); empty = a part every device shares, which the page has no
    /// line of its own for, one it doesn't list at all, or one only devices that aren't plugged in have
    pub entries: Vec<String>,
    /// "" = not installed
    pub installed: String,
    /// "" = nothing this PC could install now
    pub offered: String,
    pub update: bool,
    /// The update page has no line for it and offers no button, see `read_lists`
    pub unlisted: bool,
    /// The kind of item ("HAL", "HTML", "Firmware" …) and what tells it from others of that kind: its
    /// setup's name, or its section and number when the list names none.
    #[serde(skip)]
    kind: String,
    #[serde(skip)]
    model: String,
    #[serde(skip)]
    key: String,
}

/// An entry of the update page whose last update ended with an error.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Failed {
    pub name: String,
    pub code: String,
}

/// A lighting part that is installed while the version key its own MSI writes is gone.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Lost {
    /// the setup bundle's uninstall key, "{…}"
    pub id: String,
    pub name: String,
    pub version: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Crash {
    pub name: String,
    pub count: u32,
    /// the newest one, local time
    pub last: String,
    /// every one of them is the motherboard lighting part's own harmless fault, see `known_crash`
    pub known: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Status {
    pub installed: bool,
    pub version: String,
    pub services: Vec<Service>,
    pub parts: Vec<Part>,
    /// when Armoury Crate's updater wrote its lists, local time
    pub checked: String,
    pub failed: Vec<Failed>,
    pub lost: Vec<Lost>,
    pub crashes: Vec<Crash>,
    /// services that ended unexpectedly or didn't start in time
    pub service_errors: Vec<Crash>,
    /// the updater keeps turning the main service away, see `refused`
    pub refused: Option<Refused>,
    pub days: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Refused {
    /// the main service's version when it is older than the app, else ""
    pub service: String,
}

/// None on a PC with neither an ASUS board nor any Armoury Crate part: nothing to show there.
pub fn status() -> Option<Status> {
    let version = app_version();
    let services = services();
    if version.is_none() && services.is_empty() && !asus_board() {
        return None;
    }
    let installed = version.is_some();
    let mut s = Status { installed, version: version.unwrap_or_default(), services, days: DAYS, ..Default::default() };
    if !installed {
        return Some(s);
    }
    let dir = lists_dir();
    // GamingHostinfo.ini: the PC's own lighting (a laptop's keyboard and lid)
    for f in ["GamingHostinfo.ini", "versioninfo.ini", "optionInfo.ini", "deviceinfo.ini"] {
        let Ok(bytes) = std::fs::read(dir.join(f)) else { continue };
        let (parts, failed) = read_lists(&ini(&text(&bytes)));
        merge(&mut s.parts, parts);
        for x in failed {
            if !s.failed.iter().any(|y| y.name == x.name) {
                s.failed.push(x);
            }
        }
    }
    fill_installed(&mut s.parts, installed_entry);
    tell_apart(&mut s.parts);
    s.refused = refused(&s.version);
    s.checked = last_check(&dir).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
    s.lost = lost();
    s.crashes = events("Application", "Application Error", "EventID=1000", DAYS).map(|x| app_crashes(&x)).unwrap_or_default();
    s.service_errors = events("System", "Service Control Manager", "EventID=7009 or EventID=7031 or EventID=7034", DAYS)
        .map(|x| service_errors(&x))
        .unwrap_or_default();
    Some(s)
}

/// When the updater last asked ASUS's servers, from its own record. It writes its lists again at every
/// start of Windows without asking, so their file time is only the fallback.
fn last_check(dir: &Path) -> Option<chrono::DateTime<chrono::Local>> {
    let own = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\ASUS\RLSinfo\CheckUpdateStatus", KEY_READ)
        .and_then(|k| k.get_value::<u32, _>("LastCheckTime"))
        .ok()
        .filter(|t| *t > 0)
        .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0));
    match own {
        Some(t) => Some(t.with_timezone(&chrono::Local)),
        None => std::fs::metadata(dir.join("versioninfo.ini")).and_then(|m| m.modified()).ok().map(chrono::DateTime::from),
    }
}

fn lists_dir() -> PathBuf {
    PathBuf::from(util::env("ProgramData")).join(r"ASUS\ROG Live Service")
}

fn asus_board() -> bool {
    let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS") else { return false };
    ["BaseBoardManufacturer", "SystemManufacturer"].iter().any(|v| k.get_value::<String, _>(v).unwrap_or_default().to_lowercase().starts_with("asus"))
}

/// The installed app's version, from the user's package list ("B9ECED6F.ArmouryCrate_6.7.6.0_x64__…").
fn app_version() -> Option<String> {
    let k = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")
        .ok()?;
    let v = k.enum_keys().flatten().filter_map(|n| package_version(&n)).max_by_key(|v| numbers(v));
    v
}

fn package_version(key: &str) -> Option<String> {
    let mut rest = key.strip_prefix(PACKAGE)?.split('_');
    let (version, arch) = (rest.next()?, rest.next()?);
    // the package's resource and bundle entries are "neutral"
    (arch != "neutral" && !version.is_empty()).then(|| version.to_string())
}

fn services() -> Vec<Service> {
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services") else { return vec![] };
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    SERVICES
        .iter()
        .filter_map(|(name, what)| {
            let k = root.open_subkey(name).ok()?;
            // a service marked for deletion is gone after the next restart
            if k.get_value::<u32, _>("DeleteFlag").is_ok_and(|d| d == 1) {
                return None;
            }
            let start = k.get_value::<u32, _>("Start").ok()?;
            let state = service_state(start, crate::startup::service_is_running(name), up);
            Some(Service { name: name.to_string(), what: crate::i18n::t(what), state })
        })
        .collect()
}

/// `start`: the service's Start value; `up`: seconds since Windows started (delayed services take
/// a few minutes).
fn service_state(start: u32, running: bool, up: u64) -> &'static str {
    match start {
        _ if running => "running",
        4 => "disabled",
        2 if up < 300 => "starting",
        2 => "stopped",
        _ => "manual",
    }
}

// ------------------------------------------------------------------ the updater's lists

/// ROG Live Service writes its lists as UTF-16 with a byte-order mark.
fn text(b: &[u8]) -> String {
    match b {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => util::decode(b),
    }
}

type Section = (String, BTreeMap<String, String>);

fn ini(s: &str) -> Vec<Section> {
    let mut out: Vec<Section> = vec![];
    for line in s.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push((name.to_string(), BTreeMap::new()));
        } else if let (Some((k, v)), Some(sec)) = (line.split_once('='), out.last_mut()) {
            sec.1.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// "1.0.90.0" → [1, 0, 90, 0]; None for anything that isn't a dotted number.
fn numbers(v: &str) -> Option<Vec<u64>> {
    v.split('.').map(|p| p.parse().ok()).collect()
}

/// Whether the offered version is newer. A component can be ahead of ASUS's list (the WebView2
/// runtime behind "ASUS Main SDK plugin": 159.0 against 114.0).
fn newer(offered: &str, installed: &str) -> bool {
    let (Some(mut a), Some(mut b)) = (numbers(offered), numbers(installed)) else { return false };
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

/// The components with both an installed and an offered version, and the entries whose last update
/// failed. An item is `<TYPE>_LocalVersion_<n>` with its siblings (TYPE = APP, SDK, HAL, HTML, …);
/// version "0" = not installed. One that isn't installed and is switched off (`Enable` 0) is a plug-in for
/// a device this PC doesn't have. A device that was only plugged in once stays in the list with
/// `DeviceCount` 0 (an ROG STRIX ARION enclosure on the 13900KS): what was never installed for it isn't
/// an update, and Armoury Crate's update page leaves it out. A wireless keyboard in use through its
/// receiver also counts 0, so installed parts stay, but what is newer only for a device that isn't there
/// is no update either: the G513QY laptop's lists offered AacMouseSetup and AacKbSetup for a mouse and a
/// keyboard unplugged long ago (2026-12-22). The same goes for an installed plug-in that is switched off
/// (its mouse plug-in). Every device has firmware, so firmware "0" means the updater couldn't read it
/// (the receiver of an ROG CHAKRAM X plugged in by cable, 9950X / CROSSHAIR X870E APEX, 2026-12-21;
/// "update all" leaves it at 0), not that an update waits. "Aura Kit" is a device's data for lighting
/// effects; Armoury Crate updated the G513QY's own part in 2025-09 and left its Aura Kit of 2023-10 at 0,
/// so one that isn't installed doesn't wait either.
///
/// A newer version in these lists isn't always on offer. On the G513QY the updater knew newer versions of
/// the laptop's own lighting part ([NBDT]), AURA Service, AuraLayerManager and the Windows Dynamic Lighting
/// plug-in, but the list it sent Armoury Crate had none of them, also right after "check for updates" and
/// with the main service accepted, and no other page offered them. The last three are marked
/// `DisplayOnUC` 2. So are the two "…Separate" sections, whose parts the page shows under other lines
/// ("Customizable hotkeys").
fn read_lists(sections: &[Section]) -> (Vec<Part>, Vec<Failed>) {
    let (mut parts, mut failed) = (vec![], vec![]);
    for (section, m) in sections {
        let get = |k: &str| m.get(k).map(String::as_str).filter(|v| !v.is_empty());
        let title = get("DisplayName").unwrap_or(section);
        let unplugged = get("DeviceCount") == Some("0");
        let shared = section.ends_with("Separate");
        let unlisted = section == "NBDT" || (get("DisplayOnUC") == Some("2") && !shared);
        let entries = if shared || unplugged || unlisted { vec![] } else { vec![title.to_string()] };
        if let Some(code) = get("ErrorCode").filter(|c| *c != "0") {
            failed.push(Failed { name: title.to_string(), code: code.to_string() });
        }
        for (key, installed) in m {
            let Some((kind, n)) = key.split_once("_LocalVersion_") else { continue };
            let field = |f: &str| get(&format!("{kind}_{f}_{n}"));
            let Some(offered) = field("ServerVersion").filter(|v| *v != "0") else { continue };
            let installed = if installed == "0" { "" } else { installed.as_str() };
            let unused = unplugged || field("Enable") == Some("0");
            if installed.is_empty() && (unused || kind == "Firmware" || kind == "Aura Kit") {
                continue;
            }
            let offered = if unused { "" } else { offered };
            let alone = m.keys().filter(|k| k.contains("_LocalVersion_")).count() == 1;
            // "Customizable hotkeys" names its only item "HTML", which is its kind
            let name = field("SubTitleName").filter(|n| *n != kind).or(if alone { Some(title) } else { field("model") }).unwrap_or(title);
            let model = field("model").unwrap_or("");
            parts.push(Part {
                name: name.to_string(),
                entries: entries.clone(),
                installed: installed.to_string(),
                offered: offered.to_string(),
                update: newer(offered, if installed.is_empty() { "0" } else { installed }),
                unlisted,
                kind: kind.to_string(),
                model: model.to_string(),
                key: if model.is_empty() { format!("{kind}|{section}|{n}") } else { format!("{kind}|{model}") },
            });
        }
    }
    (parts, failed)
}

/// Adds `new` to `parts`, a setup that several devices share only once, with every device's line. Not
/// by name: ASUS's list calls both AacSnDDRSetup and AacUHDRAMSetup "UHDRAM HAL", and a device's
/// firmware, page and lighting data all carry the device's name. A shared setup is on the PC once, but
/// the updater notes its version per device and brings only the device it just looked at up to date: a
/// wireless mouse that is also plugged in by cable kept AacMouseSetup 1.2.1.39 under its receiver after
/// 1.2.1.43 had replaced it (ROG KERIS WIRELESS, 9800X3D, 2026-12-20). So the newest version noted counts.
fn merge(parts: &mut Vec<Part>, new: Vec<Part>) {
    for p in new {
        match parts.iter_mut().find(|x| x.key == p.key) {
            Some(x) => {
                if x.installed.is_empty() || newer(&p.installed, &x.installed) {
                    x.installed = p.installed;
                }
                if x.offered.is_empty() || newer(&p.offered, &x.offered) {
                    x.offered = p.offered;
                }
                x.update = newer(&x.offered, if x.installed.is_empty() { "0" } else { &x.installed });
                x.unlisted &= p.unlisted;
                for e in p.entries {
                    if !x.entries.contains(&e) {
                        x.entries.push(e);
                    }
                }
            }
            None => parts.push(p),
        }
    }
}

/// The version of a program the updater calls not installed although Windows lists it as installed.
/// The updater reads the version from the program's own key under `SOFTWARE\WOW6432Node\ASUS`; on the
/// G513QY that value was gone for AURA Service (its other values were there), so the list said 0 while
/// 3.08.59 was installed and running. Lighting parts whose keys are gone are `lost`'s.
fn fill_installed(parts: &mut [Part], entry: impl Fn(&str) -> Option<String>) {
    for p in parts.iter_mut().filter(|p| p.kind == "APP" && p.installed.is_empty()) {
        if let Some(v) = entry(&p.name) {
            p.update = newer(&p.offered, &v);
            p.installed = v;
        }
    }
}

/// The version of ASUS's program of exactly this name in Windows' list of installed programs.
fn installed_entry(name: &str) -> Option<String> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    UNINSTALL
        .iter()
        .filter_map(|r| hklm.open_subkey_with_flags(r, KEY_READ).ok())
        .flat_map(|root| {
            let keys: Vec<RegKey> = root.enum_keys().flatten().filter_map(|n| root.open_subkey_with_flags(n, KEY_READ).ok()).collect();
            keys
        })
        .filter_map(|k| {
            let g = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
            (g("DisplayName") == name && g("Publisher").to_lowercase().starts_with("asus")).then(|| g("DisplayVersion"))
        })
        .filter(|v| numbers(v).is_some())
        .max_by_key(|v| numbers(v))
}

/// Firmware says so, and parts of the same name get what differs: the setup's name, else the kind, else
/// a number (a headset's own firmware and its receiver's).
fn tell_apart(parts: &mut [Part]) {
    let names: Vec<String> = parts.iter().map(|p| p.name.clone()).collect();
    for p in parts.iter_mut() {
        let more = if p.kind == "Firmware" {
            tr!("固件")
        } else if names.iter().filter(|n| **n == p.name).count() < 2 {
            continue;
        } else if p.model.is_empty() || p.model == p.name {
            p.kind.clone()
        } else {
            p.model.clone()
        };
        p.name = format!("{} · {more}", p.name);
    }
    let names: Vec<String> = parts.iter().map(|p| p.name.clone()).collect();
    for (i, p) in parts.iter_mut().enumerate() {
        let before = names[..i].iter().filter(|n| **n == p.name).count();
        if before > 0 {
            p.name = format!("{} {}", p.name, before + 1);
        }
    }
}

// ------------------------------------------------------------------ updater and main service

/// Whether the updater turns the main service away right now, from the end of its own log. It tries
/// every 5 s and logs each refusal, so several of the last ten minutes mean it still does.
fn refused(app: &str) -> Option<Refused> {
    let dir = PathBuf::from(util::env("ProgramData")).join(r"ASUS\ARMOURY CRATE Diagnosis\ROG Live Service");
    // one file a day: ROGLiveService_2026-12-22.log
    let log = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ROGLiveService_20")) && p.extension().is_some_and(|x| x == "log"))
        .max()?;
    let mut f = std::fs::File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024))).ok()?;
    let mut end = vec![];
    f.take(64 * 1024).read_to_end(&mut end).ok()?;
    if refusals(&String::from_utf8_lossy(&end), chrono::Local::now().naive_local()) < 3 {
        return None;
    }
    let service = main_service_version().filter(|v| newer(app, v)).unwrap_or_default();
    Some(Refused { service })
}

/// Lines such as "[2026-12-21 00:00:04.432127] [erro] [RLS] [PipeConnect] Pipe server failed ASUS
/// signature verification, disconnecting." of the ten minutes before `now` (the log has local time).
/// None from before the last "[PipeConnect] Connected (Byte Mode).", which the updater writes only once
/// it accepts the service: on the G513QY for the first time right after the service's update.
fn refusals(log: &str, now: chrono::NaiveDateTime) -> usize {
    let log = log.rfind("[PipeConnect] Connected").map_or(log, |i| &log[i..]);
    log.lines()
        .filter(|l| l.contains("Pipe server failed ASUS signature verification"))
        .filter_map(|l| chrono::NaiveDateTime::parse_from_str(l.strip_prefix('[')?.get(..19)?, "%Y-%m-%d %H:%M:%S").ok())
        .filter(|t| (0..=600).contains(&(now - *t).num_seconds()))
        .count()
}

fn main_service_version() -> Option<String> {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Services\ArmouryCrateService", KEY_READ).ok()?;
    let exe = crate::registry::program_of(&k.get_value::<String, _>("ImagePath").ok()?)?;
    Some(util::version_string(&exe, "FileVersion")).filter(|v| numbers(v).is_some())
}

// ------------------------------------------------------------------ event log

fn events(log_name: &str, provider: &str, ids: &str, days: u32) -> Option<String> {
    let q = format!("/q:*[System[Provider[@Name='{provider}'] and ({ids}) and TimeCreated[timediff(@SystemTime) <= {}]]]", days as u64 * 86_400_000);
    let out = util::run("wevtutil", &["qe", log_name, &q, "/f:xml", "/rd:true", "/c:500"], Duration::from_secs(20)).ok()?;
    out.ok().then_some(out.stdout)
}

/// Whether a crashed program belongs to Armoury Crate: in ASUS's folders or the lighting service's.
/// Its component setups count too: AXSP's Setup.exe crashed on every try on the 7700X (2026-11-06).
/// The lighting parts for other makers' hardware sit in those makers' folders, always one named
/// "Aac_…" (ENE\Aac_ENE RGB HAL, SONiX\Aac_SnDDR, Patriot, NUVOTON, PD, Verbatim, WD).
fn is_part_path(path: &str) -> bool {
    let p = path.to_lowercase();
    [r"\asus\", r"\lightingservice\", r"\aac_", "armourycrate", "armoury crate"].iter().any(|x| p.contains(x))
}

/// The motherboard lighting part's own fault: a few minutes after a program that used it ends without
/// letting go of it, COM cleans up what that program held (IRundown::RundownOid) and the part crashes in
/// it, on a pointer nobody set (0xCCCCCCCC, a debug build's filler). All nine dumps on the 9950X /
/// CROSSHAIR X870E APEX (2026-03 to 12, versions 1.6.1.5 and 1.6.1.9) end there; the three whose log
/// shows an update run before them came 4:41 to 6:37 minutes after its end. The 7700X / B650E-I crashes
/// in combase.dll too. On the 9800X3D / CROSSHAIR X670E EXTREME nine of ten dumps show such a
/// pointer (0xCCCCCCCC or 0x8BCCCCCC), one a null pointer; of the six crashes its logs cover, five came
/// 6.0 minutes after the AURA service of that start of Windows had ended and one 6.8: the time COM gives
/// a program it no longer hears from. It is a COM server: Windows starts it again when a program asks for
/// it; there a second one was running already and took the next request a minute and a half later.
fn known_crash(app: &str, module: &str) -> bool {
    app.to_lowercase().starts_with("aac3572mbhal") && module.eq_ignore_ascii_case("combase.dll")
}

/// Application Error 1000 events (newest first) of Armoury Crate's programs, most crashes first.
fn app_crashes(xml: &str) -> Vec<Crash> {
    let mut v: Vec<Crash> = vec![];
    for ev in xml.split("<Event ").skip(1) {
        let field = |name: &str| ev.split(&format!("<Data Name='{name}'>")).nth(1).and_then(|r| r.split('<').next()).unwrap_or("").trim();
        // "Setup.exe_unknown": Windows adds the file's description when it runs from a temporary folder
        let name = field("AppName");
        let name = name.to_lowercase().find(".exe_").and_then(|i| name.get(..i + 4)).unwrap_or(name);
        if name.is_empty() || !is_part_path(field("AppPath")) {
            continue;
        }
        let known = known_crash(name, field("ModuleName"));
        match v.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name)) {
            Some(c) => {
                c.count += 1;
                c.known &= known;
            }
            None => v.push(Crash { name: name.to_string(), count: 1, last: event_time(ev), known }),
        }
    }
    v.sort_by_key(|c| std::cmp::Reverse(c.count));
    v
}

fn event_time(ev: &str) -> String {
    ev.split("SystemTime='")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Service Control Manager events of Armoury Crate's services: ended unexpectedly (7031, 7034) or
/// didn't answer in time when starting (7009).
fn service_errors(xml: &str) -> Vec<Crash> {
    let all = crate::startup::parse_service_crashes(xml);
    let mut v: Vec<Crash> = SERVICES
        .iter()
        .filter_map(|(name, _)| all.get(&name.to_lowercase()).map(|c| Crash { name: name.to_string(), count: c.count, last: c.time.clone(), known: false }))
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.count));
    v
}

// ------------------------------------------------------------------ lost version keys

/// The part of a version key below CLSID ("{class}\Instance\{AURA_HAL}\Instance\{part}") for a
/// Registry row of a lighting part's MSI, None for any other key.
fn hal_key(key: &str) -> Option<&str> {
    let i = key.to_ascii_uppercase().find(r"CLSID\")?;
    let tail = &key[i + 6..];
    tail.to_ascii_uppercase().contains(&format!(r"\INSTANCE\{AURA_HAL}\INSTANCE\")).then_some(tail)
}

/// Lighting parts that Windows Installer has as installed while the version keys their MSIs write
/// are missing in both registry views. Read-only: Windows Installer's dependency records name the
/// MSI of each bundle, its cached package says which keys it writes.
fn lost() -> Vec<Lost> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(root) = hklm.open_subkey_with_flags(r"SOFTWARE\Classes\Installer\Dependencies", KEY_READ) else { return vec![] };
    let mut out: Vec<Lost> = vec![];
    for n in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey_with_flags(&n, KEY_READ) else { continue };
        let product = k.get_value::<String, _>("").unwrap_or_default();
        if !crate::apps::is_guid_key(&product) {
            continue;
        }
        let bundles: Vec<String> = k
            .open_subkey_with_flags("Dependents", KEY_READ)
            .map(|d| d.enum_keys().flatten().filter(|b| crate::apps::is_guid_key(b) && !b.eq_ignore_ascii_case(&product)).collect())
            .unwrap_or_default();
        if bundles.is_empty() {
            continue;
        }
        let mut keys: Vec<String> = vec![];
        crate::trust::msi_query(&product, "SELECT `Key` FROM `Registry` WHERE `Name`='Version'", 1, &mut |row| {
            keys.extend(hal_key(&row[0]).map(str::to_string));
            true
        });
        if keys.is_empty() || keys.iter().any(|k| has_version(k)) {
            continue;
        }
        for b in bundles {
            if let Some((name, version, _)) = bundle(&b) {
                if !out.iter().any(|l| l.id.eq_ignore_ascii_case(&b)) {
                    out.push(Lost { id: b, name, version });
                }
            }
        }
    }
    out
}

fn has_version(tail: &str) -> bool {
    [r"SOFTWARE\Classes\CLSID", r"SOFTWARE\Classes\WOW6432Node\CLSID"].iter().any(|r| {
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(format!(r"{r}\{tail}"), KEY_READ)
            .and_then(|k| k.get_value::<String, _>("Version"))
            .is_ok_and(|v| !v.trim().is_empty())
    })
}

/// (name, version, cached setup) of an installed setup bundle.
fn bundle(id: &str) -> Option<(String, String, PathBuf)> {
    if !crate::apps::is_guid_key(id) {
        return None;
    }
    UNINSTALL.iter().find_map(|r| {
        let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(format!(r"{r}\{id}"), KEY_READ).ok()?;
        let g = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
        let exe = PathBuf::from(g("BundleCachePath"));
        (!g("DisplayName").is_empty() && in_cache(&exe, id)).then(|| (g("DisplayName"), g("DisplayVersion"), exe))
    })
}

/// Only a setup directly in the bundle's own folder of the machine-wide package cache.
fn in_cache(exe: &Path, id: &str) -> bool {
    let dir = PathBuf::from(util::env("ProgramData")).join("Package Cache").join(id);
    exe.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy())) && exe.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))
}

#[derive(Serialize, Clone, Debug)]
pub struct Repaired {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub reboot: bool,
    pub message: String,
}

/// Run the own setup of each part in `ids` that still has the fault with /repair, which makes its
/// MSI write the keys again, and check that they are back. The setup itself, not `msiexec /f`: the
/// MSI also writes the bundle's uninstall path there, which only the bundle passes to it.
pub fn repair(ids: &[String], rep: &Reporter) -> Vec<Repaired> {
    let found = lost();
    let mut out = vec![];
    for l in found.iter().filter(|l| ids.iter().any(|i| i.eq_ignore_ascii_case(&l.id))) {
        rep.send(&l.id, "install", &tr!("正在用 {name} 自带的安装程序补回登记…", name = l.name));
        let r = repair_one(l);
        let (ok, reboot, message) = match r {
            Ok(reboot) => (true, reboot, tr!("登记已经补回，Armoury Crate 能读到它的版本 {v} 了", v = l.version)),
            Err(e) => (false, false, e),
        };
        rep.send(&l.id, if ok { "done" } else { "error" }, &message);
        out.push(Repaired { id: l.id.clone(), name: l.name.clone(), ok, reboot, message });
    }
    out
}

fn repair_one(l: &Lost) -> Result<bool, String> {
    let (_, _, exe) = bundle(&l.id).ok_or_else(|| tr!("它的安装程序不在 Windows 的安装缓存里，没法修复"))?;
    // every folder above it too: whoever may change `Package Cache` could swap the setup's folder
    // between these checks and its start
    if util::admin_only(&exe) != Some(true) || !exe.parent().is_some_and(|p| crate::leftovers::admin_folder(&p.to_string_lossy())) {
        return Err(tr!("它的安装程序放在普通程序也能改的位置，为安全起见没有运行"));
    }
    let sig = verify::authenticode(&exe);
    if sig.state != SigState::Valid {
        return Err(tr!("它的安装程序没有有效的数字签名，没有运行"));
    }
    log(&tr!("修复 {name}：{path}（签名者 {signer}）", name = l.name, path = exe.display(), signer = sig.signer));
    let args = ["/repair", "/quiet", "/norestart"].map(String::from);
    let w = util::run_and_wait(&exe, &args, || false, || {}, REPAIR_WAIT, REPAIR_WAIT)?;
    if w.timed_out || !w.ended {
        return Err(tr!("等了 10 分钟还没结束，它可能还在后台运行。过一会儿重新扫描看看"));
    }
    let code = w.code.unwrap_or(-1);
    // 3010 / 1641: done, a restart completes it
    let reboot = code == 3010 || code == 1641;
    if code != 0 && !reboot {
        return Err(tr!("它的安装程序返回错误 {code}", code));
    }
    if lost().iter().any(|x| x.id.eq_ignore_ascii_case(&l.id)) {
        return Err(tr!("它的安装程序说修好了，但登记还是没有回来"));
    }
    Ok(reboot)
}

/// Open Armoury Crate the way its Start menu entry does (Explorer starts it, with normal rights).
pub fn open() -> Result<(), String> {
    if app_version().is_none() {
        return Err(tr!("没有找到 Armoury Crate，请重新扫描"));
    }
    Command::new("explorer.exe").arg(APP_ID).env_remove("WEBVIEW2_USER_DATA_FOLDER").spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists as ROG Live Service wrote them on the 7700X (2026-12-21), shortened; HAL 2 as it was
    /// while its version key was missing.
    const LISTS: &str = "[Optional Hal]\r\nEnable=1\r\nDisplayName=ASUS HAL Central\r\nErrorCode=4152\r\n\
        HAL_model_1=AacKingstonSetup\r\nHAL_SubTitleName_1=Kingston HAL\r\nHAL_LocalVersion_1=1.1.44\r\nHAL_ServerVersion_1=1.1.44\r\n\
        HAL_model_2=AacSnDDRSetup\r\nHAL_LocalVersion_2=0\r\nHAL_ServerVersion_2=1.0.90.0\r\n\
        [AURA Service]\r\nDisplayName=AURA Service\r\nAPP_Enable_1=1\r\nAPP_LocalVersion_1=3.11.08\r\nAPP_ServerVersion_1=3.12.01\r\nErrorCode=0\r\n\
        [T1-RTX5070]\r\nDisplayName=T1-RTX5070\r\nDeviceCount=1\r\nHAL_model_1=AacVGASetup\r\nHAL_LocalVersion_1=0.0.8.4\r\nHAL_ServerVersion_1=0.0.8.6\r\n\
        SDK_model_1=VgaSDK\r\nSDK_LocalVersion_1=1.00.23\r\nSDK_ServerVersion_1=1.00.23\r\n\
        [ROG STRIX ARION_0B051932]\r\nDisplayName=ROG STRIX ARION/ARION LITE\r\nDeviceCount=0\r\nHAL_model_1=AacSetup_ENE_ESD_ASM_HAL\r\nHAL_LocalVersion_1=0\r\nHAL_ServerVersion_1=1.0.11.0\r\n\
        [ROG STRIX MORPH 96 WIRELESS_0B051CEA]\r\nDisplayName=ROG STRIX MORPH 96 WIRELESS\r\nDeviceCount=0\r\nHAL_model_1=AacKBSetup\r\nHAL_LocalVersion_1=1.3.51.0\r\nHAL_ServerVersion_1=1.3.51.0\r\n\
        [FrameworkServiceSetupSeparate]\r\nDisplayName=FrameworkServiceSetupSeparateV2\r\nErrorCode=0\r\nAPP_SubTitleName_14=AniMeHolo plugin\r\nAPP_LocalVersion_14=0\r\nAPP_ServerVersion_14=1.0.0.13\r\nAPP_Enable_14=0\r\n\
        SDK_SubTitleName_1=ASUS Main SDK plugin\r\nSDK_Enable_1=1\r\nSDK_LocalVersion_1=159.0.4402.72\r\nSDK_ServerVersion_1=114.0.1823.86\r\nParameters_LocalVersion_1=0\r\n";

    #[test]
    fn updater_lists() {
        // UTF-16 with a byte-order mark, as on disk
        let bytes: Vec<u8> = [0xFF, 0xFE].into_iter().chain(LISTS.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let (parts, failed) = read_lists(&ini(&text(&bytes)));
        assert_eq!(failed, [Failed { name: "ASUS HAL Central".into(), code: "4152".into() }]);
        let p = |name: &str| parts.iter().find(|p| p.name == name);
        assert!(!p("Kingston HAL").unwrap().update);
        let sn = p("AacSnDDRSetup").unwrap();
        assert!(sn.update && sn.installed.is_empty() && sn.offered == "1.0.90.0");
        assert!(p("AURA Service").unwrap().update);
        // a plug-in for a device that isn't there, a component ahead of ASUS's list, an item with no offer
        assert!(p("AniMeHolo plugin").is_none());
        assert!(!p("ASUS Main SDK plugin").unwrap().update);
        // named as the update page names it; a shared part has no line there
        let vga = p("AacVGASetup").unwrap();
        assert!(vga.update && vga.entries == ["T1-RTX5070"]);
        assert!(sn.entries == ["ASUS HAL Central"] && p("ASUS Main SDK plugin").unwrap().entries.is_empty());
        // a device that isn't plugged in: nothing to install for it, what is installed stays
        assert!(!parts.iter().any(|p| p.entries.iter().any(|e| e.starts_with("ROG STRIX ARION"))));
        assert!(!p("ROG STRIX MORPH 96 WIRELESS").unwrap().update);
        assert_eq!(parts.len(), 7);
    }

    /// Lists from the 9950X / CROSSHAIR X870E APEX (2026-12-21), shortened, with one update made up for
    /// each case: two parts ASUS gave one name, a setup two devices share, firmware beside other items of
    /// the device's name, and a receiver whose firmware the updater couldn't read.
    #[test]
    fn parts_of_one_name() {
        let option = "[Optional Hal]\nDisplayName=ASUS HAL Central\nHAL_model_2=AacSnDDRSetup\nHAL_SubTitleName_2=UHDRAM HAL\nHAL_LocalVersion_2=1.0.88.0\nHAL_ServerVersion_2=1.0.90.0\n\
            HAL_model_11=AacUHDRAMSetup\nHAL_SubTitleName_11=UHDRAM HAL\nHAL_LocalVersion_11=1.0.0.8\nHAL_ServerVersion_11=1.0.0.8\n";
        let device = "[ROG CLAVIS_0B05195B]\nDisplayName=ROG CLAVIS\nDeviceCount=1\nAura Kit_model_1=ROG CLAVIS\nAura Kit_LocalVersion_1=20200930\nAura Kit_ServerVersion_1=20200930\n\
            HAL_model_1=AacHeadSetSetup\nHAL_LocalVersion_1=1.4.4.0\nHAL_ServerVersion_1=1.4.5.0\nHTML_model_1=ROG CLAVIS\nHTML_LocalVersion_1=4.01.09\nHTML_ServerVersion_1=4.01.09\n\
            Firmware_LocalVersion_1=0.1.8702\nFirmware_ServerVersion_1=0.1.8703\n\
            [ROG THETA 7.1_0B0518A9]\nDisplayName=ROG THETA 7.1\nDeviceCount=1\nHAL_model_1=AacHeadSetSetup\nHAL_LocalVersion_1=1.4.4.0\nHAL_ServerVersion_1=1.4.5.0\n\
            SDK_model_1=AudioSDK\nSDK_LocalVersion_1=3.03.01\nSDK_ServerVersion_1=3.03.01\n\
            [ROG CHAKRAM X_0B051A18]\nDisplayName=ROG CHAKRAM X / CHAKRAM X ORIGIN\nDeviceCount=1\nFirmware_LocalVersion_1=22.02.17\nFirmware_ServerVersion_1=22.02.17\n\
            Firmware_LocalVersion_2=0\nFirmware_ServerVersion_2=1.00.16\n";
        let mut parts = vec![];
        for l in [option, device] {
            merge(&mut parts, read_lists(&ini(l)).0);
        }
        tell_apart(&mut parts);
        let updates: Vec<(&str, Vec<&str>)> = parts.iter().filter(|p| p.update).map(|p| (p.name.as_str(), p.entries.iter().map(String::as_str).collect())).collect();
        let fw = tr!("固件");
        let clavis = format!("ROG CLAVIS · {fw}");
        assert_eq!(updates, [("UHDRAM HAL · AacSnDDRSetup", vec!["ASUS HAL Central"]), (clavis.as_str(), vec!["ROG CLAVIS"]), ("AacHeadSetSetup", vec!["ROG CLAVIS", "ROG THETA 7.1"])]);
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        for n in ["UHDRAM HAL · AacUHDRAMSetup", "ROG CLAVIS · Aura Kit", "ROG CLAVIS · HTML", "AudioSDK"] {
            assert!(names.contains(&n), "{n}: {names:?}");
        }
        assert_eq!(names.iter().filter(|n| n.starts_with("ROG CHAKRAM X")).count(), 1, "{names:?}");
        assert_eq!(names.len(), 8, "{names:?}");
    }

    /// Lists from the 9800X3D / CROSSHAIR X670E EXTREME (2026-12-21), shortened: a wireless mouse on its cable
    /// and its receiver at once, whose shared setup the updater noted as updated for one of them only, and
    /// a headset whose receiver has firmware of its own.
    #[test]
    fn shared_setup_is_installed_once() {
        let cable = "[ROG KERIS WIRELESS EVA EDITION_0B051A57]\nDisplayName=ROG KERIS WIRELESS EVA EDITION\nDeviceCount=1\nHAL_model_1=AacMouseSetup\nHAL_LocalVersion_1=1.2.1.43\nHAL_ServerVersion_1=1.2.1.43\n";
        let receiver = "[ROG KERIS WIRELESS EVA EDITION_0B051A59]\nDisplayName=ROG KERIS WIRELESS EVA EDITION\nDeviceCount=1\nHAL_model_1=AacMouseSetup\nHAL_LocalVersion_1=1.2.1.39\nHAL_ServerVersion_1=1.2.1.43\n";
        let list = |l: &[&str]| {
            let mut parts = vec![];
            merge(&mut parts, read_lists(&ini(&l.concat())).0);
            tell_apart(&mut parts);
            parts.into_iter().map(|p| (p.name, p.entries.len(), p.installed, p.offered, p.update)).collect::<Vec<_>>()
        };
        let one = |name: &str, installed: &str, offered: &str, update: bool| (name.to_string(), 1, installed.to_string(), offered.to_string(), update);
        // the only item in its section goes by the device's name
        let mouse = "ROG KERIS WIRELESS EVA EDITION";
        for l in [[cable, receiver], [receiver, cable]] {
            assert_eq!(list(&l), [one(mouse, "1.2.1.43", "1.2.1.43", false)]);
        }
        // an update that waits for both still shows, and so does one only a newer look at ASUS's list knows of
        let old = cable.replace("LocalVersion_1=1.2.1.43", "LocalVersion_1=1.2.1.39");
        assert_eq!(list(&[old.as_str(), receiver]), [one(mouse, "1.2.1.39", "1.2.1.43", true)]);
        let next = cable.replace("ServerVersion_1=1.2.1.43", "ServerVersion_1=1.2.1.50");
        assert_eq!(list(&[receiver, next.as_str()]), [one(mouse, "1.2.1.43", "1.2.1.50", true)]);
        // not installed according to one, installed according to the other
        let none = receiver.replace("LocalVersion_1=1.2.1.39", "LocalVersion_1=0");
        assert_eq!(list(&[none.as_str(), cable]), [one(mouse, "1.2.1.43", "1.2.1.43", false)]);

        let headset = "[ROG DELTA II-KJP_0B051D41]\nDisplayName=ROG DELTA II-KJP\nDeviceCount=1\nFirmware_LocalVersion_1=00.01.06.00\nFirmware_ServerVersion_1=0.1.6.0\nFirmware_LocalVersion_2=00.01.06.00\nFirmware_ServerVersion_2=0.1.7.0\n";
        let fw = format!("ROG DELTA II-KJP · {}", tr!("固件"));
        assert_eq!(list(&[headset]), [one(&fw, "00.01.06.00", "0.1.6.0", false), one(&format!("{fw} 2"), "00.01.06.00", "0.1.7.0", true)]);
    }

    /// Lists from the ROG Strix G513QY laptop (2026-12-22), shortened: its own lighting in
    /// GamingHostinfo.ini, a service whose version the updater can't read, a switched-off plug-in, an item
    /// named by its kind, and parts that are newer only for devices that aren't plugged in.
    #[test]
    fn laptop_lists() {
        let host = "[NBDT]\nName=G513_US_ZONE\nDisplayName=G513QY\nDeviceCount=1\nHAL_LocalVersion_1=2.5.54.0\nHAL_ServerVersion_1=2.5.62.0\nErrorCode=0\nHAL_model_1=AacNBDTHal\n\
            Aura Kit_model_1=G513_US\nAura Kit_LocalVersion_1=0\nAura Kit_ServerVersion_1=20231019\n";
        let version = "[AURA Service]\nDisplayOnUC=2\nDisplayName=AURA Service\nAPP_Enable_1=1\nAPP_LocalVersion_1=0\nAPP_ServerVersion_1=3.11.08\n\
            [FrameworkServiceSetupSeparate]\nDisplayOnUC=2\nAPP_model_3=3_mouse\nAPP_SubTitleName_3=ASUS Framework Service - MS plugin\nAPP_Enable_3=0\nAPP_LocalVersion_3=2.4.3\nAPP_ServerVersion_3=2.4.7\n";
        let option = "[Customizable hotkeys]\nDisplayName=Customizable hotkeys\nHTML_model_1=Customizable hotkeys\nHTML_SubTitleName_1=HTML\nHTML_LocalVersion_1=1.2.3\nHTML_ServerVersion_1=1.2.3\n";
        let device = |count: u32| {
            format!(
                "[TUF GAMING M4 AIR_0B051A03]\nDisplayName=TUF GAMING M4 AIR\nDeviceCount=0\nHAL_model_1=AacMouseSetup\nHAL_LocalVersion_1=1.2.1.27\nHAL_ServerVersion_1=1.2.1.27\nHTML_model_1=TUF GAMING M4 AIR\nHTML_LocalVersion_1=4.05.41\nHTML_ServerVersion_1=4.05.41\n\
                [TUF GAMING MINI WL MOUSE MIKU_0B051C56]\nDisplayName=TUF GAMING MINI WL MOUSE MIKU\nDeviceCount={count}\nHAL_model_1=AacMouseSetup\nHAL_LocalVersion_1=1.2.1.27\nHAL_ServerVersion_1=1.2.1.29\nSDK_model_1=MouseSDK\nSDK_LocalVersion_1=3.01.49\nSDK_ServerVersion_1=3.01.49\n"
            )
        };
        let read = |count: u32| {
            let mut parts = vec![];
            for l in [host, version, option, &device(count)] {
                merge(&mut parts, read_lists(&ini(l)).0);
            }
            fill_installed(&mut parts, |n| (n == "AURA Service").then(|| "3.08.59".to_string()));
            tell_apart(&mut parts);
            parts
        };
        let updates = |parts: &[Part]| parts.iter().filter(|p| p.update).map(|p| (p.name.clone(), p.entries.join("+"), p.installed.clone(), p.offered.clone())).collect::<Vec<_>>();
        let own = |a: &str, b: &str, c: &str, d: &str| (a.to_string(), b.to_string(), c.to_string(), d.to_string());
        let parts = read(0);
        let waiting = [own("AacNBDTHal", "", "2.5.54.0", "2.5.62.0"), own("AURA Service", "", "3.08.59", "3.11.08")];
        assert_eq!(updates(&parts), waiting);
        // the update page lists neither of them
        let unlisted = |parts: &[Part]| parts.iter().filter(|p| p.unlisted).map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(unlisted(&parts), ["AacNBDTHal", "AURA Service"]);
        // what is installed stays in the table, the Aura Kit that isn't doesn't show
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["AacNBDTHal", "AURA Service", "ASUS Framework Service - MS plugin", "Customizable hotkeys", "AacMouseSetup", "TUF GAMING M4 AIR", "MouseSDK"]);
        // the mouse plugged in: its newer part counts, under its line only
        let mut both = waiting.to_vec();
        both.push(own("AacMouseSetup", "TUF GAMING MINI WL MOUSE MIKU", "1.2.1.27", "1.2.1.29"));
        assert_eq!(updates(&read(1)), both);
        assert_eq!(unlisted(&read(1)), ["AacNBDTHal", "AURA Service"]);
    }

    #[test]
    fn updater_refuses_the_service() {
        let line = |t: &str| format!("[{t}] [erro] [RLS] [PipeConnect] Pipe server failed ASUS signature verification, disconnecting.\r\n[{t}] [info] [RLS] [SendConnectDeviceList] Only nonusb devices : Wait for pipe connect\r\n");
        // the first line of the piece read may be cut off
        let log = ["-22 00:29:01.1] [erro] Pipe server failed ASUS signature verification\r\n".to_string(), line("2026-12-22 00:10:00.432127"), line("2026-12-22 00:29:04.432127"), line("2026-12-22 00:29:09.453600")].concat();
        let at = |t: &str| refusals(&log, chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S").unwrap());
        assert_eq!([at("2026-12-22 00:29:10"), at("2026-12-22 00:19:00"), at("2026-12-22 00:39:09"), at("2026-12-22 08:00:00")], [2, 1, 1, 0]);
        assert_eq!(refusals("", chrono::Local::now().naive_local()), 0);
        // accepted since; refused again after that
        let fixed = format!("{log}[2026-12-22 00:29:20.153] [warn] [RLS] [PipeConnect] Connected (Byte Mode).\r\n");
        let now = chrono::NaiveDateTime::parse_from_str("2026-12-22 00:29:30", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!([refusals(&log, now), refusals(&fixed, now), refusals(&(fixed + &line("2026-12-22 00:29:25.432127")), now)], [2, 0, 1]);
    }

    #[test]
    fn versions() {
        assert!(newer("3.11.08", "3.10.12") && newer("1.0.90.0", "0"));
        assert!(!newer("1.1.0", "1.1.0.0") && !newer("1.0", "1.0.1") && !newer("beta", "1.0") && !newer("", "1"));
        assert_eq!(package_version("B9ECED6F.ArmouryCrate_6.7.6.0_x64__qmba6cd70vzyy").as_deref(), Some("6.7.6.0"));
        assert_eq!(package_version("B9ECED6F.ArmouryCrate_6.7.6.0_neutral_~_qmba6cd70vzyy"), None);
        assert_eq!(package_version("B9ECED6F.ASUSPCAssistant_4.0.82.0_x64__qmba6cd70vzyy"), None);
    }

    #[test]
    fn service_states() {
        assert_eq!(service_state(2, true, 10), "running");
        assert_eq!(service_state(2, false, 10), "starting");
        assert_eq!(service_state(2, false, 4000), "stopped");
        assert_eq!(service_state(3, false, 4000), "manual");
        assert_eq!(service_state(4, false, 4000), "disabled");
    }

    #[test]
    fn version_keys() {
        let tail = r"{109DC3E4-B9FF-4AF3-9008-AB13705D4E5F}\Instance\{E9BBD754-6CF4-492E-BA89-782177A2771B}\Instance\{CDED78BA-D5E9-43BC-9871-276FC12EDB1D}";
        assert_eq!(hal_key(&format!(r"CLSID\{tail}")), Some(tail));
        assert_eq!(hal_key(&format!(r"WOW6432Node\CLSID\{tail}")), Some(tail));
        assert_eq!(hal_key(r"CLSID\{CDED78BA-D5E9-43BC-9871-276FC12EDB1D}\InprocServer32"), None);
        assert_eq!(hal_key(r"SOFTWARE\ASUS\Something"), None);
    }

    #[test]
    fn cached_setups_only() {
        let id = "{5fe9745d-f19a-4133-bea1-37d8ab25c548}";
        let base = PathBuf::from(util::env("ProgramData")).join("Package Cache");
        assert!(in_cache(&base.join(id).join("AacSnDDRSetup.exe"), id));
        assert!(!in_cache(&base.join("AacSnDDRSetup.exe"), id));
        assert!(!in_cache(&base.join(id).join(r"..\{0}\x.exe"), id));
        assert!(!in_cache(Path::new(r"C:\Users\x\AacSnDDRSetup.exe"), id));
        assert!(!in_cache(&base.join(id).join("state.rsm"), id));
    }

    #[test]
    fn crash_events() {
        let in_module = |t: &str, app: &str, path: &str, module: &str| {
            format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error'/><EventID>1000</EventID><TimeCreated SystemTime='{t}'/></System><EventData><Data Name='AppName'>{app}</Data><Data Name='ModuleName'>{module}</Data><Data Name='AppPath'>{path}</Data></EventData></Event>")
        };
        let ev = |t: &str, app: &str, path: &str| in_module(t, app, path, "ntdll.dll");
        let xml = [
            ev("2026-12-21T14:33:23.1234567Z", "Aac3572MbHal_x86.exe", r"C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe"),
            ev("2026-12-20T10:00:00.0000000Z", "Setup.exe_unknown", r"C:\ProgramData\ASUS\AXSP\Setup.exe"),
            ev("2026-12-19T10:00:00.0000000Z", "setup.exe", r"C:\ProgramData\ASUS\AXSP\setup.exe"),
            ev("2026-12-19T09:00:00.0000000Z", "Setup.exe", r"C:\Users\x\Downloads\Setup.exe"),
        ]
        .concat();
        let v = app_crashes(&xml);
        assert_eq!(v.iter().map(|c| (c.name.as_str(), c.count)).collect::<Vec<_>>(), [("Setup.exe", 2), ("Aac3572MbHal_x86.exe", 1)]);
        assert!(v[1].last.starts_with("2026-12-2"), "{v:?}");
        assert!(app_crashes("").is_empty());
        assert!(v.iter().all(|c| !c.known));
        // the motherboard part's own fault, unless one of its crashes is another one; a part in its maker's folder
        let mb = r"C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe";
        let a = in_module("2026-12-21T14:33:23.1234567Z", "Aac3572MbHal_x86.exe", mb, "combase.dll");
        let b = in_module("2026-12-20T14:33:23.1234567Z", "Aac3572MbHal_x86.exe", mb, "ntdll.dll");
        assert!(app_crashes(&[a.clone(), a.clone()].concat())[0].known && !app_crashes(&[a, b].concat())[0].known);
        let ene = in_module("2026-12-20T14:33:23.1234567Z", "x.exe", r"C:\Program Files\ENE\Aac_ENE RGB HAL\x86\x.exe", "combase.dll");
        assert_eq!(app_crashes(&ene).iter().map(|c| c.known).collect::<Vec<_>>(), [false]);
    }

    /// Read-only: what the card shows on this PC. `cargo test --lib live_armoury -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_armoury() {
        let t = std::time::Instant::now();
        println!("{:#?}\n{:?}", status(), t.elapsed());
        // the setups `repair_one` could run: does each pass its folder check?
        let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall") else { return };
        for (name, _, exe) in root.enum_keys().flatten().filter_map(|id| bundle(&id)) {
            println!("SETUP {name}: file {:?}, folder {}", util::admin_only(&exe), exe.parent().is_some_and(|p| crate::leftovers::admin_folder(&p.to_string_lossy())));
        }
        println!("60 days: {:?}\n{:?}", events("Application", "Application Error", "EventID=1000", 60).map(|x| app_crashes(&x)), events("System", "Service Control Manager", "EventID=7009 or EventID=7031 or EventID=7034", 60).map(|x| service_errors(&x)));
    }
}
