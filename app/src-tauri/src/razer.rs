//! Razer's software on this PC for the Razer card on the drivers page (`guide.rs`): the versions of the
//! installed parts and the state of Razer's background services. It only reads, and only named values.
//!
//! RigWise can't tell whether something newer exists: winget only has Razer's installer (2.6.0.890), and
//! the lists Razer's own updater keeps on the PC and publishes were older than the installed Synapse
//! (4.0.562 and 4.0.662 beside 4.0.896 on the 7950X3D, 2026-12-27). So nothing here says "up to date",
//! and updates stay with Synapse, which the card opens.
//!
//! Never read here: Razer's logs and Synapse's own storage (account name and id, serial numbers), the
//! `LastUserID` beside the Game Manager Service's version, and the devices themselves, which Synapse talks
//! to at the same time.

use std::io::ErrorKind;

use serde::Serialize;
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY};

use crate::apps::InstalledApp;
use crate::{startup, util, vendortools};

#[derive(Serialize, Clone, Debug)]
pub struct Suite {
    pub parts: Vec<Part>,
    pub services: Vec<Service>,
    /// Synapse has its Start menu shortcut, so the card can open it (`vendortools::RAZER_SYNAPSE`)
    pub can_open: bool,
    /// what couldn't be read
    pub unread: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Part {
    pub name: String,
    pub version: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Service {
    pub name: String,
    pub what: String,
    /// its program file's version, "" when that has none
    pub version: String,
    /// `state`
    pub state: &'static str,
}

/// What Razer's services are for, from their own descriptions (7950X3D, 2026-12-27); the Haptic Service and
/// the Elevation Service have none: the first serves the haptics of Razer's gear (`startup.rs`, `SIGNED`),
/// the second's name says it. Any other service in Razer's folders shows its display name.
const SERVICES: &[(&str, &str)] = &[
    ("Razer Elevation Service", tk!("替雷蛇软件做需要管理员权限的操作")),
    ("Razer Chroma SDK Service", tk!("让游戏和软件控制雷蛇设备的灯光")),
    ("Razer Chroma SDK Server", tk!("Chroma 灯光的网页接口")),
    ("Razer Chroma Stream Server", tk!("Chroma 灯光的串流接口")),
    ("Razer Chroma SDK Diagnostic Service", tk!("Chroma 灯光的故障诊断")),
    ("Razer Game Manager Service 3", tk!("管理电脑上装的游戏")),
    ("HapticService", tk!("雷蛇设备的触感震动")),
];

/// Parts of the Chroma SDK: its key and sub-keys under HKLM's 32-bit SOFTWARE, each with `ProductVersion`.
/// Its `Devices` lists every device it ever saw, not what is connected.
const SDK: &[(&str, &str)] = &[
    (r"SOFTWARE\Razer Chroma SDK", "Chroma SDK"),
    (r"SOFTWARE\Razer Chroma SDK\CoreComponents", tk!("Chroma SDK 核心组件")),
    (r"SOFTWARE\Razer Chroma SDK\DeviceComponents", tk!("Chroma SDK 设备组件")),
];

/// None when there is no Razer software here.
pub fn read(apps: &[InstalledApp]) -> Option<Suite> {
    let mut unread = vec![];
    let mut parts = programs(apps);
    parts.extend(sdk(&mut unread));
    let services = services(&mut unread);
    if parts.is_empty() && services.is_empty() {
        return None;
    }
    unread.dedup();
    Some(Suite { parts, services, can_open: vendortools::state(vendortools::RAZER_SYNAPSE, apps).can_open, unread })
}

/// Razer's entries among the installed programs.
fn programs(apps: &[InstalledApp]) -> Vec<Part> {
    let razer = |a: &&InstalledApp| a.publisher.to_lowercase().split(|c: char| !c.is_alphanumeric()).next() == Some("razer");
    let mut v: Vec<Part> = apps.iter().filter(razer).map(|a| Part { name: a.name.clone(), version: a.version.clone() }).collect();
    // Synapse first
    v.sort_by_key(|p| (!p.name.to_lowercase().contains("synapse"), p.name.to_lowercase()));
    v.dedup();
    v
}

fn sdk(unread: &mut Vec<String>) -> Vec<Part> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let version = |key: &str| hklm.open_subkey_with_flags(key, KEY_READ | KEY_WOW64_32KEY).and_then(|k| k.get_value::<String, _>("ProductVersion"));
    let mut v = vec![];
    for (key, name) in SDK {
        match version(key) {
            Ok(x) => v.push(Part { name: crate::i18n::t(name), version: x }),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => unread.push("Razer Chroma SDK".into()),
        }
    }
    v
}

fn services(unread: &mut Vec<String>) -> Vec<Service> {
    let missed = || tr!("雷蛇的后台服务");
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services") else {
        unread.push(missed());
        return vec![];
    };
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    let mut v = vec![];
    for name in util::sub_keys(&root) {
        let Ok(k) = root.open_subkey(&name) else { continue };
        // programs only: Razer's drivers (RzCommon, RzDev_…) are in the device list
        if k.get_value::<u32, _>("Type").unwrap_or(0) & 0x30 == 0 {
            continue;
        }
        let Some(exe) = startup::program_file(&k.get_value::<String, _>("ImagePath").unwrap_or_default()).filter(|f| in_razers_folder(f)) else { continue };
        // a service marked for deletion is gone after the next restart
        if k.get_value::<u32, _>("DeleteFlag").is_ok_and(|d| d == 1) {
            continue;
        }
        let state = state(k.get_value("Start").unwrap_or(0), startup::service_status(&name), up);
        if state == "unknown" {
            unread.push(missed());
        }
        let what = SERVICES.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).map(|(_, w)| crate::i18n::t(w));
        v.push(Service { what: what.unwrap_or_else(|| startup::service_title(&name, &k)), version: util::version_string(&exe, "ProductVersion"), name, state });
    }
    let place = |s: &Service| SERVICES.iter().position(|(n, _)| n.eq_ignore_ascii_case(&s.name)).unwrap_or(SERVICES.len());
    v.sort_by_key(|s| (place(s), s.name.to_lowercase()));
    v
}

/// Folders of Razer's under Program Files that hold its services.
fn in_razers_folder(exe: &str) -> bool {
    let low = exe.to_lowercase();
    let inside = |root: &str| {
        let Some(rest) = low.strip_prefix(root) else { return false };
        ["\\razer\\", "\\razer chroma sdk\\", "\\interhaptics\\hapticservice\\"].iter().any(|d| rest.starts_with(d))
    };
    ["ProgramFiles", "ProgramFiles(x86)"].iter().map(|v| util::env(v).to_lowercase()).any(|root| !root.is_empty() && inside(&root))
}

/// "running", "starting" (also when Windows started only minutes ago), "failed" (starts by itself, but
/// ended with an error or was never started), "stopped" (starts by itself and ended without one),
/// "manual", "disabled", "unknown" (Windows didn't say). `status`: the service's state and exit code.
fn state(start: u32, status: Option<(u32, u32)>, up: u64) -> &'static str {
    match (status, start) {
        (None, _) => "unknown",
        (Some((2, _)), _) => "starting",
        (Some((s, _)), _) if s != 1 => "running",
        (_, 4) => "disabled",
        (_, 2) if up < 300 => "starting",
        (Some((_, 0)), 2) => "stopped",
        (_, 2) => "failed",
        _ => "manual",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_states() {
        const HOUR: u64 = 3600;
        assert_eq!(state(2, Some((4, 0)), HOUR), "running");
        assert_eq!(state(3, Some((4, 0)), HOUR), "running");
        assert_eq!(state(2, Some((2, 0)), HOUR), "starting");
        // stopped by hand, or done; an error; ended by force (1067); never started since Windows did (1077)
        assert_eq!(state(2, Some((1, 0)), HOUR), "stopped");
        for exit in [5, 1066, 1067, 1077] {
            assert_eq!(state(2, Some((1, exit)), HOUR), "failed");
        }
        assert_eq!(state(2, Some((1, 1077)), 60), "starting");
        assert_eq!(state(3, Some((1, 1077)), HOUR), "manual");
        assert_eq!(state(4, Some((1, 1077)), HOUR), "disabled");
        assert_eq!(state(2, None, HOUR), "unknown");
    }

    #[test]
    fn razers_folders() {
        let (pf, x86) = (util::env("ProgramFiles"), util::env("ProgramFiles(x86)"));
        for f in [r"Razer\razer_elevation_service\razer_elevation_service.exe", r"Razer Chroma SDK\bin\RzSDKService.exe", r"Interhaptics\HapticService\HapticService.exe"] {
            assert!(in_razers_folder(&format!(r"{pf}\{f}")) && in_razers_folder(&format!(r"{x86}\{f}")), "{f}");
        }
        for f in [r"D:\Games\Razer\Launcher.exe".to_string(), format!(r"{pf}\Razerfish\a.exe"), format!(r"{pf}\Other\Razer\a.exe"), format!(r"{pf}\Interhaptics\Composer\a.exe")] {
            assert!(!in_razers_folder(&f), "{f}");
        }
    }

    #[test]
    fn razers_programs() {
        let app = |name: &str, publisher: &str, version: &str| InstalledApp { name: name.into(), publisher: publisher.into(), version: version.into(), ..Default::default() };
        let v = programs(&[
            app("Razer Chroma", "Razer Inc.", "4.0.896"),
            app("Razer Synapse", "Razer Inc.", "4.0.896"),
            app("Razer skins for something", "Somebody", "1.0"),
            app("Tool", "Razerfish", "1.0"),
        ]);
        assert_eq!(v.iter().map(|p| (p.name.as_str(), p.version.as_str())).collect::<Vec<_>>(), [("Razer Synapse", "4.0.896"), ("Razer Chroma", "4.0.896")]);
    }

    #[test]
    #[ignore = "reads this PC"]
    fn live_razer() {
        let t = std::time::Instant::now();
        println!("{:#?}\n{:?}", read(&crate::apps::installed_apps()), t.elapsed());
    }
}
