//! User settings, stored per PC in %LOCALAPPDATA%\RigWise\settings.json.

use serde::{Deserialize, Serialize};
use std::fs;

use crate::util::data_dir;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// Create a System Restore point before installing drivers or fixing the registry.
    pub restore_point: bool,
    /// Scan every downloaded installer with Microsoft Defender before running it.
    pub defender_scan: bool,
    /// Refuse installers that have no valid digital signature.
    pub require_signature: bool,
    /// Software updates: install a new version only after it has been in the winget catalogue this
    /// many days (0 = at once). Poisoned official installers are usually found within days.
    pub min_release_age_days: u32,
    /// Delete downloaded installers after installing.
    pub delete_installers: bool,
    /// NVIDIA: prefer Studio drivers over Game Ready drivers.
    pub nvidia_studio: bool,
    /// Also list apps whose installed version winget cannot determine.
    pub include_unknown: bool,
    /// Temp files must be at least this many hours old before they are cleaned.
    pub temp_min_age_hours: u32,
    /// winget package IDs the user chose to ignore.
    pub ignored_apps: Vec<String>,
    /// Registry issue IDs the user chose to ignore.
    pub ignored_registry: Vec<String>,
    /// Use the PawnIO driver (when installed) for CPU temperature/power, SPD, memory timings and fans.
    pub ring0: bool,
    /// Closing the window hides it to the notification-area icon instead of quitting.
    pub close_to_tray: bool,
    /// Check GitHub for new RigWise versions and download them in the background (installing
    /// still needs a click), see updater.rs.
    pub auto_update: bool,
    /// Publish the live sensor readings in shared memory for other programs (sharedmem.rs).
    pub shared_memory: bool,
    /// AMD: read the SMU's PM table every second in the live monitor (smu.rs). On by default since
    /// 2026-12-16: the 7950X3D freeze that kept it off came from a stress test, not from these reads.
    pub smu_sensors: bool,
    /// Display language: "system" follows Windows, otherwise a code from `i18n::LANGS`.
    /// Empty only before the first start (then the installer's choice may count, see `i18n::init`).
    pub language: String,
    /// Administrator accounts: ask UAC for administrator rights when the app starts ("否" still
    /// opens it, with normal rights). Off = always start with normal rights.
    pub ask_admin_on_start: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            restore_point: true,
            defender_scan: true,
            require_signature: false,
            min_release_age_days: 3,
            delete_installers: true,
            nvidia_studio: false,
            include_unknown: true,
            temp_min_age_hours: 24,
            ignored_apps: vec![],
            ignored_registry: vec![],
            ring0: true,
            close_to_tray: false,
            auto_update: true,
            shared_memory: false,
            smu_sensors: true,
            language: String::new(),
            ask_admin_on_start: true,
        }
    }
}

pub fn load() -> Settings {
    let p = data_dir().join("settings.json");
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) -> Result<(), String> {
    let p = data_dir().join("settings.json");
    let txt = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    // write to a temp file first so a crash never leaves a half-written settings file
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, txt).map_err(|e| tr!("保存设置失败：{e}", e))?;
    fs::rename(&tmp, &p).map_err(|e| tr!("保存设置失败：{e}", e))
}
