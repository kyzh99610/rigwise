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
    /// Software updates: install a new version only after it has been in the winget catalogue
    /// `min_release_age_days` days (use `release_wait_days()`). Poisoned official installers are
    /// usually found within days.
    pub release_wait: bool,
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
    /// Hardware tips the user chose not to see again: `Tip.id`, or `id@renew` for tips about
    /// events, which then show again after a newer event (see tips.rs).
    pub ignored_tips: Vec<String>,
    /// Use the PawnIO driver (when installed) for CPU temperature/power, SPD, memory timings and fans.
    pub ring0: bool,
    /// Closing the window hides it to the notification-area icon instead of quitting.
    pub close_to_tray: bool,
    /// Keep measuring the sensors while the live monitor isn't open (window closed to the tray,
    /// another page): min / max / average and the curves cover that time too (sensors.rs).
    pub background_monitor: bool,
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
    /// The user has read, before the first Defender scan of the safety check, that Defender deals
    /// with what it finds by itself (defender.rs). No scan starts without it.
    pub defender_confirmed: bool,
    /// Settings this version doesn't know, from a newer one that ran on this PC: kept when saving.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            restore_point: true,
            defender_scan: true,
            require_signature: false,
            release_wait: true,
            min_release_age_days: 3,
            delete_installers: true,
            nvidia_studio: false,
            include_unknown: true,
            temp_min_age_hours: 24,
            ignored_apps: vec![],
            ignored_registry: vec![],
            ignored_tips: vec![],
            ring0: true,
            close_to_tray: false,
            background_monitor: true,
            auto_update: true,
            shared_memory: false,
            smu_sensors: true,
            language: String::new(),
            ask_admin_on_start: true,
            defender_confirmed: false,
            rest: Default::default(),
        }
    }
}

impl Settings {
    /// How long a new software version waits before it is installed (0 = not at all).
    pub fn release_wait_days(&self) -> u32 {
        if self.release_wait { self.min_release_age_days } else { 0 }
    }

    /// Before the switch existed, 0 days meant "off": keep that, with the default days ready for
    /// when the switch is turned on again.
    fn normalize(mut self) -> Self {
        if self.release_wait && self.min_release_age_days == 0 {
            self.release_wait = false;
            self.min_release_age_days = Settings::default().min_release_age_days;
        }
        self
    }
}

pub fn load() -> Settings {
    let p = data_dir().join("settings.json");
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
        .unwrap_or_default()
        .normalize()
}

pub fn save(s: &Settings) -> Result<(), String> {
    let p = data_dir().join("settings.json");
    let txt = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    // a crash never leaves a half-written (or zero-filled) settings file
    crate::util::write_atomic(&p, txt).map_err(|e| tr!("保存设置失败：{e}", e))
}

#[cfg(test)]
mod tests {
    use super::Settings;

    /// An older version that saves the settings (a development build beside the installed copy) keeps
    /// what only the newer one knows.
    #[test]
    fn unknown_settings_are_kept() {
        let s: Settings = serde_json::from_str(r#"{"close_to_tray":true,"from_the_future":{"a":[1,2]}}"#).unwrap();
        assert!(s.close_to_tray && s.background_monitor);
        let v: serde_json::Value = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(v["from_the_future"]["a"][1], 2);
        assert_eq!(v["close_to_tray"], true);
        assert!(v.get("rest").is_none());
        assert!(serde_json::to_value(Settings::default()).unwrap().get("rest").is_none());
    }

    #[test]
    fn release_wait_switch() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.normalize().release_wait_days(), 3);
        // settings from before the switch: 0 days meant "install at once"
        let s: Settings = serde_json::from_str(r#"{"min_release_age_days":0}"#).unwrap();
        let s = s.normalize();
        assert!(!s.release_wait && s.min_release_age_days == 3 && s.release_wait_days() == 0);
        let s: Settings = serde_json::from_str(r#"{"min_release_age_days":7}"#).unwrap();
        assert_eq!(s.normalize().release_wait_days(), 7);
        let s: Settings = serde_json::from_str(r#"{"release_wait":false,"min_release_age_days":5}"#).unwrap();
        assert_eq!(s.normalize().release_wait_days(), 0);
    }
}
