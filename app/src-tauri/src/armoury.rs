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

use std::collections::BTreeMap;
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
    /// The line of Armoury Crate's update page it belongs to ("T1-RTX5070" for AacVGASetup); "" = a
    /// part every device shares, which the page has no line of its own for
    pub entry: String,
    /// "" = not installed
    pub installed: String,
    pub offered: String,
    pub update: bool,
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
    pub days: u32,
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
    for f in ["versioninfo.ini", "optionInfo.ini", "deviceinfo.ini"] {
        let Ok(bytes) = std::fs::read(dir.join(f)) else { continue };
        let (parts, failed) = read_lists(&ini(&text(&bytes)));
        for p in parts {
            if !s.parts.iter().any(|x| x.name == p.name) {
                s.parts.push(p);
            }
        }
        for x in failed {
            if !s.failed.iter().any(|y| y.name == x.name) {
                s.failed.push(x);
            }
        }
    }
    s.checked = std::fs::metadata(dir.join("versioninfo.ini"))
        .and_then(|m| m.modified())
        .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    s.lost = lost();
    s.crashes = events("Application", "Application Error", "EventID=1000", DAYS).map(|x| app_crashes(&x)).unwrap_or_default();
    s.service_errors = events("System", "Service Control Manager", "EventID=7009 or EventID=7031 or EventID=7034", DAYS)
        .map(|x| service_errors(&x))
        .unwrap_or_default();
    Some(s)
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
/// receiver also counts 0, so installed parts stay.
fn read_lists(sections: &[Section]) -> (Vec<Part>, Vec<Failed>) {
    let (mut parts, mut failed) = (vec![], vec![]);
    for (section, m) in sections {
        let get = |k: &str| m.get(k).map(String::as_str).filter(|v| !v.is_empty());
        let title = get("DisplayName").unwrap_or(section);
        let entry = if section.ends_with("Separate") { "" } else { title };
        let unplugged = get("DeviceCount") == Some("0");
        if let Some(code) = get("ErrorCode").filter(|c| *c != "0") {
            failed.push(Failed { name: title.to_string(), code: code.to_string() });
        }
        for (key, installed) in m {
            let Some((kind, n)) = key.split_once("_LocalVersion_") else { continue };
            let field = |f: &str| get(&format!("{kind}_{f}_{n}"));
            let Some(offered) = field("ServerVersion").filter(|v| *v != "0") else { continue };
            let installed = if installed == "0" { "" } else { installed.as_str() };
            if installed.is_empty() && (unplugged || field("Enable") == Some("0")) {
                continue;
            }
            let alone = m.keys().filter(|k| k.contains("_LocalVersion_")).count() == 1;
            let name = field("SubTitleName").or(if alone { Some(title) } else { field("model") }).unwrap_or(title);
            parts.push(Part {
                name: name.to_string(),
                entry: entry.to_string(),
                installed: installed.to_string(),
                offered: offered.to_string(),
                update: newer(offered, if installed.is_empty() { "0" } else { installed }),
            });
        }
    }
    (parts, failed)
}

// ------------------------------------------------------------------ event log

fn events(log_name: &str, provider: &str, ids: &str, days: u32) -> Option<String> {
    let q = format!("/q:*[System[Provider[@Name='{provider}'] and ({ids}) and TimeCreated[timediff(@SystemTime) <= {}]]]", days as u64 * 86_400_000);
    let out = util::run("wevtutil", &["qe", log_name, &q, "/f:xml", "/rd:true", "/c:500"], Duration::from_secs(20)).ok()?;
    out.ok().then_some(out.stdout)
}

/// Whether a crashed program belongs to Armoury Crate: in ASUS's folders or the lighting service's.
/// Its component setups count too: AXSP's Setup.exe crashed on every try on the 7700X (2026-11-06).
fn is_part_path(path: &str) -> bool {
    let p = path.to_lowercase();
    [r"\asus\", r"\lightingservice\", "armourycrate", "armoury crate"].iter().any(|x| p.contains(x))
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
        match v.iter_mut().find(|c| c.name.eq_ignore_ascii_case(name)) {
            Some(c) => c.count += 1,
            None => v.push(Crash { name: name.to_string(), count: 1, last: event_time(ev) }),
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
        .filter_map(|(name, _)| all.get(&name.to_lowercase()).map(|c| Crash { name: name.to_string(), count: c.count, last: c.time.clone() }))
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
    [r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"].iter().find_map(|r| {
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
        assert!(vga.update && vga.entry == "T1-RTX5070");
        assert_eq!((sn.entry.as_str(), p("ASUS Main SDK plugin").unwrap().entry.as_str()), ("ASUS HAL Central", ""));
        // a device that isn't plugged in: nothing to install for it, what is installed stays
        assert!(!parts.iter().any(|p| p.entry.starts_with("ROG STRIX ARION")));
        assert!(!p("ROG STRIX MORPH 96 WIRELESS").unwrap().update);
        assert_eq!(parts.len(), 7);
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
        let ev = |t: &str, app: &str, path: &str| {
            format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error'/><EventID>1000</EventID><TimeCreated SystemTime='{t}'/></System><EventData><Data Name='AppName'>{app}</Data><Data Name='AppPath'>{path}</Data></EventData></Event>")
        };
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
