//! User settings, stored per PC in %LOCALAPPDATA%\RigWise\settings.json.
//!
//! A file that can't be read is no reason to go back to the defaults without a word: they download new
//! versions, read the hardware through PawnIO and list everything the user had hidden. So every save
//! keeps a copy (`BACKUP`), and a file that is broken or can't be opened gives, in this order, the
//! settings this run read last, that copy, or the defaults with what reaches out switched off
//! (`cautious`). The window says which it was (`Trouble`).

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::util::{self, data_dir};

const FILE: &str = "settings.json";
/// The settings as they were last saved, for when `FILE` can't be read.
const BACKUP: &str = "settings.last-good.json";
/// What a broken `FILE` held, kept for whoever wants to look at it.
const BROKEN: &str = "settings.broken.json";
/// `Trouble`, until the user has read it: the copy that finds a broken file may hand over to an
/// elevated one before its window opens.
const NOTICE: &str = "settings-notice.json";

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

/// The settings were not what the file said. `kind`: "restored" (broken, the saved copy took its place),
/// "reset" (broken and no copy: `cautious`), "unread" (couldn't be opened, the copy is used for now),
/// "unread_reset" (couldn't be opened, no copy).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Trouble {
    pub kind: String,
    pub why: String,
}

enum Read {
    Good(Settings),
    Missing,
    Broken(String),
    Unread(String),
}

/// The settings this run read or saved last, and the file they are from.
static LAST: Mutex<Option<(PathBuf, Settings)>> = Mutex::new(None);

/// The defaults with everything off that goes online or reaches the hardware by itself: the user may
/// have switched it off, and nothing says any more.
fn cautious() -> Settings {
    Settings { auto_update: false, ring0: false, shared_memory: false, ..Settings::default() }
}

fn read(p: &Path) -> Read {
    let mut why = String::new();
    for i in 0..3 {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(40)); // a backup or antivirus program has it open
        }
        match fs::read(p) {
            Ok(b) => {
                let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b); // edited in Notepad
                return match serde_json::from_slice::<Settings>(b) {
                    Ok(s) => Read::Good(s.normalize()),
                    Err(e) => Read::Broken(e.to_string()),
                };
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Read::Missing,
            Err(e) => why = e.to_string(),
        }
    }
    Read::Unread(why)
}

/// What stands in for a file that can't be read: `Some(_)` when it is a copy of the user's own settings.
fn stand_in(dir: &Path) -> Option<Settings> {
    if let Some((from, s)) = &*LAST.lock().unwrap_or_else(|e| e.into_inner()) {
        if from == dir {
            return Some(s.clone());
        }
    }
    match read(&dir.join(BACKUP)) {
        Read::Good(s) => Some(s),
        _ => None,
    }
}

fn keep(dir: &Path, s: &Settings) {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((dir.to_path_buf(), s.clone()));
}

pub fn load() -> Settings {
    load_in(&data_dir())
}

fn load_in(dir: &Path) -> Settings {
    match read(&dir.join(FILE)) {
        Read::Good(s) => {
            keep(dir, &s);
            s
        }
        Read::Missing => Settings::default(),
        Read::Broken(_) | Read::Unread(_) => stand_in(dir).unwrap_or_else(cautious),
    }
}

pub fn save(s: &Settings) -> Result<(), String> {
    save_in(&data_dir(), s)?;
    crate::portable::share(s);
    Ok(())
}

fn save_in(dir: &Path, s: &Settings) -> Result<(), String> {
    let txt = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    // a crash never leaves a half-written (or zero-filled) settings file
    util::write_atomic(&dir.join(FILE), &txt).map_err(|e| tr!("保存设置失败：{e}", e))?;
    keep(dir, s);
    let _ = util::write_atomic(&dir.join(BACKUP), &txt);
    Ok(())
}

/// Once per start, before anything reads a setting: a broken file is put right, and the copy is brought
/// up to date with a file that reads well (an older version wrote it, or the user edited it).
pub fn start() {
    if let Some(t) = start_in(&data_dir()) {
        util::log(&format!("settings.json: {} ({})", t.kind, t.why));
    }
}

fn start_in(dir: &Path) -> Option<Trouble> {
    let (why, broken) = match read(&dir.join(FILE)) {
        Read::Good(s) => {
            keep(dir, &s);
            if !matches!(read(&dir.join(BACKUP)), Read::Good(b) if serde_json::to_string(&b).ok() == serde_json::to_string(&s).ok()) {
                if let Ok(txt) = serde_json::to_string_pretty(&s) {
                    let _ = util::write_atomic(&dir.join(BACKUP), txt);
                }
            }
            // the file couldn't be opened last time and can be now: nothing was lost
            if trouble_in(dir).is_some_and(|t| t.kind.starts_with("unread")) {
                seen_in(dir);
            }
            return None;
        }
        Read::Missing => return None,
        Read::Broken(why) => (why, true),
        Read::Unread(why) => (why, false),
    };
    let copy = stand_in(dir);
    let kind = match (broken, copy.is_some()) {
        (true, true) => "restored",
        (true, false) => "reset",
        (false, true) => "unread",
        (false, false) => "unread_reset",
    };
    let s = copy.unwrap_or_else(cautious);
    if broken {
        let _ = fs::copy(dir.join(FILE), dir.join(BROKEN));
        let _ = save_in(dir, &s);
    } else {
        keep(dir, &s);
    }
    let t = Trouble { kind: kind.into(), why };
    if let Ok(txt) = serde_json::to_string(&t) {
        let _ = util::write_atomic(&dir.join(NOTICE), txt);
    }
    Some(t)
}

/// What the window still has to say about the settings file.
pub fn trouble() -> Option<Trouble> {
    trouble_in(&data_dir())
}

fn trouble_in(dir: &Path) -> Option<Trouble> {
    serde_json::from_slice(&fs::read(dir.join(NOTICE)).ok()?).ok()
}

/// The user has read it.
pub fn trouble_seen() {
    seen_in(&data_dir());
}

fn seen_in(dir: &Path) {
    let _ = fs::remove_file(dir.join(NOTICE));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rigwise-settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// As a new process would see it: nothing in memory.
    fn restart() {
        *LAST.lock().unwrap() = None;
    }

    #[test]
    fn a_broken_file_never_means_the_defaults() {
        let d = folder("broken");
        // no file yet: the defaults, and nothing to say
        restart();
        assert!(start_in(&d).is_none() && load_in(&d).auto_update && trouble_in(&d).is_none());
        let mine = Settings { auto_update: false, ring0: false, require_signature: true, ignored_apps: vec!["a.b".into()], ..Settings::default() };
        save_in(&d, &mine).unwrap();
        for bad in [&b""[..], &[0u8; 900][..], b"{\"auto_update\": fal", b"{\"temp_min_age_hours\": \"x\"}", b"[]"] {
            // while RigWise runs
            fs::write(d.join(FILE), bad).unwrap();
            let s = load_in(&d);
            assert!(s.require_signature && !s.auto_update && !s.ring0 && s.ignored_apps == ["a.b"], "{bad:?}");
            // at the next start: put right, the broken file kept, and the user is told until they have read it
            restart();
            let t = start_in(&d).unwrap();
            assert_eq!(t.kind, "restored", "{bad:?}");
            assert_eq!(fs::read(d.join(BROKEN)).unwrap(), bad);
            restart();
            assert!(start_in(&d).is_none() && load_in(&d).require_signature);
            assert_eq!(trouble_in(&d), Some(t));
            seen_in(&d);
            assert_eq!(trouble_in(&d), None);
        }
        // the copy is gone or broken as well: the defaults, but nothing goes online or reads the hardware by itself
        for copy in [None, Some(&b"\0\0\0"[..])] {
            fs::write(d.join(FILE), "").unwrap();
            match copy {
                None => fs::remove_file(d.join(BACKUP)).unwrap(),
                Some(b) => fs::write(d.join(BACKUP), b).unwrap(),
            }
            restart();
            assert_eq!(start_in(&d).unwrap().kind, "reset");
            let s = load_in(&d);
            assert!(!s.auto_update && !s.ring0 && !s.shared_memory && s.restore_point && s.defender_scan && s.release_wait);
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_cannot_be_opened_stays_as_it_is() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = folder("locked");
        restart();
        save_in(&d, &Settings { auto_update: false, close_to_tray: true, ..Settings::default() }).unwrap();
        let before = fs::read(d.join(FILE)).unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(d.join(FILE)).unwrap();
        restart();
        assert_eq!(start_in(&d).unwrap().kind, "unread");
        let s = load_in(&d);
        assert!(s.close_to_tray && !s.auto_update);
        drop(held);
        assert_eq!(fs::read(d.join(FILE)).unwrap(), before);
        assert!(!d.join(BROKEN).exists());
        // it opens again: nothing was lost, so nothing is left to say
        restart();
        assert!(start_in(&d).is_none() && trouble_in(&d).is_none());
        let _ = fs::remove_dir_all(&d);
    }

    /// An older version doesn't keep the copy, and somebody may edit the file (with a byte-order mark).
    #[test]
    fn the_copy_follows_the_file() {
        let d = folder("copy");
        restart();
        save_in(&d, &Settings::default()).unwrap();
        fs::write(d.join(FILE), b"\xEF\xBB\xBF{\"close_to_tray\":true}").unwrap();
        assert!(start_in(&d).is_none() && load_in(&d).close_to_tray);
        fs::write(d.join(FILE), "").unwrap();
        restart();
        assert_eq!(start_in(&d).unwrap().kind, "restored");
        assert!(load_in(&d).close_to_tray);
        let _ = fs::remove_dir_all(&d);
    }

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
