//! Software: list everything installed, find official updates (winget), and update them:
//! download -> verify (SHA-256 vs. the official manifest, signature, Defender) -> install
//! -> confirm the new version -> delete the installer.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;
use winreg::enums::*;
use winreg::RegKey;

use crate::conpty;
use crate::office::{self, How, Office};
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::trust::{self, SignerCheck, Stop};
use crate::util::{self, log, sub_dir};
use crate::verify::{self, SigState};
use crate::yaml::Yaml;

pub(crate) const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
pub(crate) const UNINSTALL_WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const WINGET_TIMEOUT: Duration = Duration::from_secs(600);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(3600);

#[derive(Serialize, Clone, Debug, Default)]
pub struct InstalledApp {
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub location: String,
    pub install_date: String,
    pub size: u64,
    pub scope: String, // machine | user
    /// The uninstall entry is in the 32-bit registry view. Not the program's bitness: 32-bit
    /// installers (NSIS, Inno) write 64-bit programs there too (OBS Studio does).
    pub x86: bool,
    /// The program's bitness from its exe's PE header: 32, 64, or 0 when no exe could be read.
    pub bits: u8,
    /// Install folder: InstallLocation, else the uninstaller's or the icon exe's folder ("" = unknown).
    pub dir: String,
    pub key_name: String,
    /// Windows Installer put it on (the entry's WindowsInstaller = 1). Not told by a "{GUID}" key
    /// name: WiX Burn bundles (the .NET runtimes) and InstallShield setups have one too.
    #[serde(skip)]
    pub msi: bool,
    pub update_id: Option<String>,
    /// The program's own exe (DisplayIcon, unless that is an uninstaller or setup stub), "" if none.
    #[serde(skip)]
    pub exe: String,
    /// 卸载 can run its uninstaller (uninstall.rs): it has one (or is an MSI product), Windows
    /// doesn't mark it NoRemove, it isn't gone, and it isn't RigWise or the WebView2 runtime.
    pub removable: bool,
    /// The entry's install folder and its uninstaller are both gone (registry.rs's rule for a dead
    /// uninstall entry, never applied to MSI products): the program was removed, only the entry is
    /// left. winget still counts it as installed and offers updates for it.
    #[serde(skip)]
    pub gone: bool,
    /// winget has no package for it, so RigWise can't see its updates (`mark_unmatched`): how it
    /// gets them instead, "launcher" (a game platform, named in `via`), "driver" (the driver page),
    /// "self" (it updates itself) or "other". "" when winget tracks it or its list failed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub no_update: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
    /// Installed by Squirrel (UninstallString "…\Update.exe --uninstall"), which updates the app itself.
    #[serde(skip)]
    pub squirrel: bool,
    /// For a driver package (`no_update` "driver"): the version and date of the driver a device of
    /// the same name runs now, when it isn't the entry's version (`fill_driver_versions`). Another
    /// package or Windows Update may have updated the driver since, and the entry keeps its own
    /// old version and install date: on the BD790i (2026-12-18) "Intel(R) Wireless Bluetooth(R)"
    /// said 24.40.0.3, installed 2026-05-01, while the device ran 24.90.0.3 from the Killer suite.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub driver_version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub driver_date: String,
    /// The uninstall entry is under HKCU (`scope` "user"), but the program is installed for all
    /// users: Python's all-users installer files its bundle's entry under HKCU (13900KS,
    /// 2026-12-18: "Python 3.14.11 (64-bit)" and "Python 3.15.3 (64-bit)", both in Program Files).
    /// `scope` stays the entry's hive (what the uninstaller runs as, which entry it is); the
    /// label and the installer an update downloads follow `install_scope`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all_users: bool,
}

/// Which installer fits an installed program: "machine" / "user", by where it is installed
/// rather than by where its uninstall entry is (see `InstalledApp::all_users`).
fn install_scope(a: &InstalledApp) -> &str {
    if a.all_users { "machine" } else { &a.scope }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct AppUpdate {
    pub id: String,
    pub name: String,
    pub installed: String,
    pub available: String,
    pub source: String,
    pub publisher: String,
    pub scope: String,
    pub ignored: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct AppScan {
    pub installed: Vec<InstalledApp>,
    pub updates: Vec<AppUpdate>,
    /// Apps whose own updater already put a version at least as new as winget's on the PC, which
    /// Windows switches to when the app is closed (`staged_newer`). Not offered, not counted.
    pub staged: Vec<StagedApp>,
    /// Browsers whose new version is installed and waits for them to be opened again (`browsers_waiting`).
    pub relaunch: Vec<RelaunchApp>,
    /// Offers an earlier install showed to change nothing (`take_unchanged`). Not offered, not counted.
    pub unchanged: Vec<UnchangedApp>,
    /// Newer major versions of installed programs that winget keeps as their own packages
    /// (`new_majors`): never offered as updates, shown with 另装.
    pub new_majors: Vec<NewMajor>,
    pub winget_error: String,
    /// winget couldn't reach its own source. Without a `winget_error` the list comes from its last
    /// copy, so the newest versions may be missing: never "everything is up to date" (`SOURCE_STALE`).
    pub offline: bool,
}

/// An update whose installer ran to the end, from an address without a version number, and left
/// the program at the version it had: winget's version number isn't the program's, so installing
/// it again changes nothing. Google Play Games: winget lists 160.0.8193.0 (the version of Google's
/// installer), and that installer always puts the newest Play Games on the PC, 26.12.154.2, which
/// was already there (BD790i, 2026-12-18). Kept in `unchanged-updates.json` and not offered again
/// while winget lists that same version.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct UnchangedApp {
    pub id: String,
    pub name: String,
    /// winget's version, which the installer didn't bring
    pub available: String,
    /// what the program showed after the installer ran
    pub installed: String,
    /// when that was (local date)
    pub date: String,
    /// "google": not remembered from an install but seen at once (`take_google_updater`): winget's
    /// version is the Google updater's on this PC, which keeps the program at `installed`;
    /// "deny": the downloaded manifest says winget can't upgrade it (`UpgradeBehavior: deny`), so
    /// the installer wasn't run (`remember_skipped`)
    /// "unknown": the program has no version winget can read, before the install or after it
    /// (OpenAL: its uninstall entry has no DisplayVersion, 9800X3D, 2026-12-21), so winget with
    /// --include-unknown lists it at every scan and no install changes that
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct StagedApp {
    pub id: String,
    pub name: String,
    pub installed: String,
    pub staged: String,
    pub available: String,
}

/// A browser whose new version is installed but not in use yet: it runs `running` until all its
/// windows are closed and it is opened again (`browser_waits`).
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct RelaunchApp {
    pub id: String,
    pub name: String,
    pub running: String,
    pub staged: String,
    /// the old exe runs now. Not open: the next start swaps in the new one by itself. The 9800X3D
    /// restarted with Chrome open (2026-12-21), so new_chrome.exe .113 still waited beside .109
    /// with no Chrome running, and the note said to close the open browser's windows.
    pub open: bool,
}

/// Chromium browsers can't replace their exe while it runs: an update installed then (by their own
/// updater or by RigWise) is put beside it as `new_<exe>` with a folder named by the new version,
/// and the browser keeps running the old one until it is closed and opened again; its About page
/// says "Relaunch to finish updating". The uninstall entry shows the new version at once, so the
/// install is confirmed while the open browser is still the old one. Google Chrome's MSI,
/// installed by RigWise on the 7950X3D (2026-12-19): new_chrome.exe 159.0.8154.113 beside
/// chrome.exe 159.0.8154.108, Google Update's Clients key pv .113 / opv .108, the uninstall entry
/// .113; after Relaunch new_chrome.exe, opv and the .108 folder were gone. Edge and Brave use
/// Chromium's installer (new_msedge.exe / new_brave.exe); not seen staged on a PC yet. Each folder
/// is looked for under Program Files, Program Files (x86) and %LOCALAPPDATA% (per-user installs,
/// Canary). (winget id, name, folder, exe)
const CHROMIUM_BROWSERS: &[(&str, &str, &str, &str)] = &[
    ("Google.Chrome", "Google Chrome", r"Google\Chrome\Application", "chrome.exe"),
    ("Google.Chrome.Beta", "Google Chrome Beta", r"Google\Chrome Beta\Application", "chrome.exe"),
    ("Google.Chrome.Dev", "Google Chrome Dev", r"Google\Chrome Dev\Application", "chrome.exe"),
    ("Google.Chrome.Canary", "Google Chrome Canary", r"Google\Chrome SxS\Application", "chrome.exe"),
    ("Microsoft.Edge", "Microsoft Edge", r"Microsoft\Edge\Application", "msedge.exe"),
    ("Microsoft.Edge.Beta", "Microsoft Edge Beta", r"Microsoft\Edge Beta\Application", "msedge.exe"),
    ("Microsoft.Edge.Dev", "Microsoft Edge Dev", r"Microsoft\Edge Dev\Application", "msedge.exe"),
    ("Brave.Brave", "Brave", r"BraveSoftware\Brave-Browser\Application", "brave.exe"),
];

/// (version running, version waiting) when `dir` holds `new_<exe>` of a newer version than `exe`.
fn staged_beside(dir: &Path, exe: &str, version: impl Fn(&Path) -> Option<String>) -> Option<(String, String)> {
    let new = dir.join(format!("new_{exe}"));
    if !new.is_file() {
        return None;
    }
    let running = version(&dir.join(exe))?;
    let staged = version(&new)?;
    (version_order(&staged, &running) == Some(std::cmp::Ordering::Greater)).then_some((running, staged))
}

fn browser_waiting_in(entry: &(&str, &str, &str, &str)) -> Option<RelaunchApp> {
    let (id, name, folder, exe) = *entry;
    let mut bases: Vec<String> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().map(|k| util::env(k)).filter(|b| !b.is_empty()).collect();
    bases.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    bases.iter().find_map(|b| {
        let dir = Path::new(b).join(folder);
        let (running, staged) = staged_beside(&dir, exe, exe_version)?;
        Some(RelaunchApp { id: id.into(), name: name.into(), running, staged, open: crate::procs::runs(&dir.join(exe)) })
    })
}

/// The exe of the Chromium browser behind winget package `id`, if it is installed in its usual folder.
/// For trust.rs: Edge's MSI, the only uninstall entry Edge has on the 9950X / X870E APEX (winget installed
/// it, 2026-12-19), names no folder and no exe and its cached package holds no files at all (the setup is
/// embedded), so the same-publisher check had nothing to compare with.
pub fn browser_exe(id: &str) -> Option<PathBuf> {
    let mut bases: Vec<String> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().map(|k| util::env(k)).filter(|b| !b.is_empty()).collect();
    bases.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    CHROMIUM_BROWSERS
        .iter()
        .filter(|e| e.0.eq_ignore_ascii_case(id))
        .flat_map(|e| bases.iter().map(move |b| Path::new(b).join(e.2).join(e.3)))
        .find(|p| p.is_file())
}

/// The browser behind winget package `id`, if its new version waits for it to be opened again.
fn browser_waits(id: &str) -> Option<RelaunchApp> {
    CHROMIUM_BROWSERS.iter().filter(|e| e.0.eq_ignore_ascii_case(id)).find_map(browser_waiting_in)
}

/// Every browser on the PC whose new version waits for it to be opened again.
pub fn browsers_waiting() -> Vec<RelaunchApp> {
    CHROMIUM_BROWSERS.iter().filter_map(browser_waiting_in).collect()
}

/// Programs whose own updater downloads the next installer into a folder of theirs and offers it
/// until it has run it itself, so an update installed any other way (RigWise, winget, by hand)
/// leaves that download behind. Ollama (app/updater at v0.40.25): `ollama app.exe` downloads
/// OllamaSetup.exe into %LOCALAPPDATA%\Ollama\updates_v2\<etag>\ seconds after it starts and hourly
/// after that; while any .exe is there, every start puts "Restart to update" in its tray menu
/// without comparing versions (`IsUpdatePending`), and a start at sign-in (hidden) runs it silently.
/// Only its own upgrade leaves the `upgraded` marker that makes the next start delete the download,
/// and OllamaSetup's [InstallDelete] names only the old `updates` folder. On the 7950X3D
/// (2026-12-19) 0.40.24 downloaded 0.40.25 at 18:43–18:47 while RigWise downloaded the same
/// version; RigWise installed it at 18:48, the new app offered "Restart to update", and clicking it
/// installed 0.40.25 a second time (18:57–18:58). A download older than the version installed
/// would put that older version back. Clicking it with the download gone is no way out either: the
/// app stops its server first and then fails ("failed to lookup downloads"). So the download goes
/// before the installer runs, when it is not newer than the version being installed.
/// (winget id, folder under %LOCALAPPDATA%; each download is `<folder>\<any>\*.exe`)
const SELF_UPDATE_STAGES: &[(&str, &str)] = &[("Ollama.Ollama", r"Ollama\updates_v2")];

/// Downloads of package `id`'s own updater under `base` (see SELF_UPDATE_STAGES) that are not newer
/// than `version`: (its folder relative to `base`, its version, its size). A folder counts only
/// when every installer in it has a version and none is newer.
fn stale_staged(id: &str, version: &str, base: &Path, ver: impl Fn(&Path) -> Option<String>) -> Vec<(PathBuf, String, u64)> {
    use std::cmp::Ordering::*;
    let Some((_, stage)) = SELF_UPDATE_STAGES.iter().find(|e| e.0.eq_ignore_ascii_case(id)) else { return vec![] };
    let Ok(rd) = fs::read_dir(base.join(stage)) else { return vec![] };
    let mut out = vec![];
    for d in rd.flatten() {
        if !d.file_type().is_ok_and(|t| t.is_dir()) {
            continue; // links and junctions are never followed
        }
        let Ok(files) = fs::read_dir(d.path()) else { continue };
        let exes: Vec<(Option<String>, u64)> = files
            .flatten()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_file()) && f.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
            .map(|f| (ver(&f.path()), f.metadata().map(|m| m.len()).unwrap_or(0)))
            .collect();
        if exes.is_empty() || !exes.iter().all(|(v, _)| v.as_deref().is_some_and(|v| matches!(version_order(v, version), Some(Less | Equal)))) {
            continue;
        }
        let mut newest = exes.iter().filter_map(|(v, _)| v.clone()).max_by(|a, b| version_order(a, b).unwrap_or(Equal)).unwrap_or_default();
        if version_order(&newest, version) == Some(Equal) {
            newest = version.to_string(); // "0.40.25", as winget writes it, not "0.40.25.0"
        }
        out.push((Path::new(stage).join(d.file_name()), newest, exes.iter().map(|e| e.1).sum()));
    }
    out
}

/// Right before the installer of `u` runs: delete its own updater's downloads that are not newer
/// than the version being installed (see SELF_UPDATE_STAGES). Check lines for the result.
fn clear_stale_staged(u: &AppUpdate) -> Vec<String> {
    let base = util::env("LOCALAPPDATA");
    if base.is_empty() {
        return vec![];
    }
    let base = PathBuf::from(base);
    stale_staged(&u.id, &u.available, &base, exe_version)
        .into_iter()
        .map(|(rel, v, size)| {
            let path = base.join(&rel);
            util::clear_dir_under(&base, &rel);
            if stale_staged(&u.id, &u.available, &base, exe_version).iter().all(|s| s.0 != rel) {
                log(&tr!("{id}：删掉了它自己下载好的 {v} 安装包 {path}（不比要装的 {new} 新）", id = u.id, v = v.clone(), path = path.display(), new = u.available));
                tr!("✔ 已删掉 {name} 自己下载好的 {v} 安装包（{size}）：它不比这次要装的新，留着的话装完后托盘里还会提示“Restart to update”，下次登录 Windows 时还会把 {v} 再装一遍", name = u.name, v, size = util::fmt_size(size))
            } else {
                log(&tr!("{id}：没能删掉它自己下载好的 {v} 安装包 {path}", id = u.id, v = v.clone(), path = path.display()));
                tr!("⚠ 没能删掉 {name} 自己下载好的 {v} 安装包（{path}）：装完后托盘里可能还会提示“Restart to update”，点了只会把 {v} 再装一遍", name = u.name, v, path = path.display())
            }
        })
        .collect()
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct ItemResult {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub verified: bool,
    pub reboot: bool,
    pub message: String,
    pub checks: Vec<String>,
    /// Not installed until the user decides (see trust.rs); the window shows a button for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<ItemAction>,
    /// Running programs of the old version that kept the update out; the window offers to close
    /// them and try again (blockers.rs).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<crate::blockers::Blocker>,
    /// Programs of the app that weren't running before the update and have a window now: the
    /// installer opened them by itself. The window says so and offers to close them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opened: Vec<crate::blockers::Blocker>,
    /// Startup items that are on since this update and weren't before (startup::switched_on); the
    /// window names them and offers to switch them off.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub startup: Vec<crate::startup::Switched>,
    /// The user stopped it (停止) before its installer started: nothing was installed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// Windows Update no longer offers it: nothing was tried, so nothing failed (wu.rs).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

/// `kind` "signer": the publisher changed, `value` is the installer's SHA-256 to approve.
/// `kind` "wait": the version is newer than the waiting time, `value` is the version.
/// `kind` "unscanned": no antivirus looked at the installer, `value` is its SHA-256 (trust.rs `scanned`).
/// `kind` "unsigned": no signature says who made it, `value` is `trust::ANY_VERSION`.
#[derive(Serialize, Clone, Debug)]
pub struct ItemAction {
    pub kind: String,
    pub value: String,
    /// With "replace": the newest version that comes in the installed copy's kind of installer, a
    /// normal update (Audacity 3.7.9 beside 4.0.2; `same_kind_version`). Empty when there is none.
    #[serde(default)]
    pub same_kind: String,
}

// ------------------------------------------------------------------ installed software (registry)

pub(crate) fn reg_str(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub(crate) fn reg_u32(k: &RegKey, name: &str) -> u32 {
    k.get_value::<u32, _>(name).unwrap_or(0)
}

/// The exe in a DisplayIcon / UninstallString value ("C:\x\a.exe",0 or "C:\x\u.exe" /S), if it is
/// an existing program file of the app (not msiexec, rundll32 or an installer cache copy).
fn program_exe(value: &str) -> Option<PathBuf> {
    let v = value.trim();
    let path = if let Some(rest) = v.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        let low = v.to_ascii_lowercase();
        let end = low.find(".exe").map(|i| i + 4).unwrap_or(v.len());
        &v[..end]
    };
    let p = PathBuf::from(path.trim());
    let low = p.to_string_lossy().to_ascii_lowercase();
    let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
    if !name.ends_with(".exe") || name == "msiexec.exe" || name == "rundll32.exe" || !p.is_absolute() {
        return None;
    }
    // installer caches: bootstrappers and icon carriers, not the program
    if low.contains(r"\package cache") || low.contains(r"\windows\installer") || low.contains(r"\installshield installation information") {
        return None;
    }
    p.is_file().then_some(p)
}

/// Uninstallers and setup stubs are often 32-bit for 64-bit programs.
fn is_setup_exe(p: &Path) -> bool {
    let n = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    ["unins", "uninst", "setup", "install", "update"].iter().any(|x| n.starts_with(x))
}

/// The product version in an exe's fixed version information ("3.34.8.0"), language-independent.
fn exe_version(p: &Path) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let path = HSTRING::from(p.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from("\\"), &mut ptr, &mut len).as_bool() || ptr.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let f = &*(ptr as *const VS_FIXEDFILEINFO);
        if f.dwSignature != 0xFEEF04BD {
            return None;
        }
        Some(format!("{}.{}.{}.{}", f.dwProductVersionMS >> 16, f.dwProductVersionMS & 0xFFFF, f.dwProductVersionLS >> 16, f.dwProductVersionLS & 0xFFFF))
    }
}

/// "3.34.8.0" → [3, 34, 8]: a dotted number of at least two parts, digits only, without trailing
/// zeros. None for anything else, so build tags or dates never compare by accident.
fn version_parts(v: &str) -> Option<Vec<u64>> {
    let mut p = v.trim().split('.').map(|x| x.parse::<u64>().ok()).collect::<Option<Vec<u64>>>()?;
    if p.len() < 2 {
        return None;
    }
    while p.len() > 1 && p.last() == Some(&0) {
        p.pop();
    }
    Some(p)
}

/// Two dotted version numbers that are the same apart from trailing zeros ("3.34.8" = "3.34.8.0").
fn same_version(a: &str, b: &str) -> bool {
    matches!((version_parts(a), version_parts(b)), (Some(x), Some(y)) if x == y)
}

/// `a` is an earlier version than `b` (both dotted numbers; anything unreadable is not "older").
fn older_version(a: &str, b: &str) -> bool {
    let (Some(x), Some(y)) = (version_parts(a), version_parts(b)) else { return false };
    let n = x.len().max(y.len());
    let pad = |v: &Vec<u64>| (0..n).map(|i| v.get(i).copied().unwrap_or(0)).collect::<Vec<_>>();
    pad(&x) < pad(&y)
}

/// After an install, winget offers nothing more and reads version `now` where it read `before`:
/// updated only when `now` isn't `before` written another way ("5.3.0.0" for 5.3.0) and isn't an
/// older copy left over (5.2.2). A version that can't be compared (another numbering) still counts,
/// as before.
fn moved_on(now: &str, before: &str) -> bool {
    now != before && !now.eq_ignore_ascii_case("unknown") && !same_version(now, before) && !older_version(now, before)
}

/// `moved_on`, and not short of the version picked: 0.40.23 after 0.40.22 with 0.40.25 picked is
/// only part of the way (0.8.18 review). Another numbering still counts, as in `moved_on`.
fn reached(now: &str, before: &str, picked: &str) -> bool {
    moved_on(now, before) && !older_version(now, picked)
}

/// `have` is `want` or a later release in the same numbering: the same major version, and where
/// the two first differ, `have` is larger but not wildly so. "3.35.2" ≥ "3.34.23" and
/// "4.103.0.247714" ≥ "4.103"; but a file version with a build-number scheme (Python's
/// 3.14.6150 = 3.14.6 build 150) is not taken as newer than 3.14.11, and 2.0 isn't compared with
/// 1.9 at all.
fn at_least(have: &str, want: &str) -> bool {
    let (Some(h), Some(w)) = (version_parts(have), version_parts(want)) else { return false };
    if h[0] != w[0] {
        return false;
    }
    let mut i = 1;
    loop {
        match (h.get(i), w.get(i)) {
            (_, None) => return true,
            (None, Some(_)) => return false,
            (Some(a), Some(b)) if a == b => i += 1,
            (Some(&a), Some(&b)) => return a > b && a <= b * 4 + 20,
        }
    }
}

/// The program's own exe is already at the version winget offers, or past it, while Windows' list
/// of installed apps still shows the old one: the files were replaced but the uninstall entry
/// wasn't (a program's own updater, or an installer whose registry write didn't land). winget then
/// offers the same update forever, or, once the program has updated itself past winget's newest
/// version, an older one than is running: installing it is a downgrade, or fails. Seen 2026-12-16
/// on the 13900KS: Cursor.exe 3.34.8 under a 3.33.34 entry, and Cursor updates itself ahead of
/// winget. A version past the offered one hides a real update if it is wrong, so it counts only
/// when the exe was written after the day of its entry, differs from the entry's version, and its
/// binary version block agrees with its text one: Antigravity.exe's block says 1.107.0 (the VS
/// Code it is built on) under a 1.21.9 entry and text (9700X workstation, 2026-12-17), so
/// without that check an offered 1.22 would have been hidden. Returns the exe's version.
fn files_ahead(app: &InstalledApp, version: &str) -> Option<String> {
    if app.exe.is_empty() {
        return None;
    }
    let v = exe_version(Path::new(&app.exe))?;
    if same_version(&v, version) {
        return Some(v);
    }
    let ahead = at_least(&v, version)
        && !same_version(&v, &app.version)
        && versions_agree(&v, &util::version_string(&app.exe, "ProductVersion"))
        && written_after_entry(app);
    ahead.then_some(v)
}

/// The text ProductVersion says the same as the binary one in its first three parts: Docker's
/// text adds the build (4.101.0.247714 / 4.101.0.0), Windows' own files keep the base revision
/// in the text (cmd.exe "10.0.26100.1" / 10.0.26100.9818). An empty or non-numeric text can't
/// confirm it.
fn versions_agree(fixed: &str, text: &str) -> bool {
    match (version_parts(fixed), version_parts(text.split_whitespace().next().unwrap_or(""))) {
        (Some(a), Some(b)) => (0..3).all(|i| a.get(i).unwrap_or(&0) == b.get(i).unwrap_or(&0)),
        _ => false,
    }
}

/// An uninstall entry's InstallDate (YYYYMMDD) as YYYY-MM-DD, or empty when it isn't a real date:
/// Discord's installer wrote "20242416" (G513QY, 2026-12-17), which the list showed as 2024-24-16
/// and sorted as the newest install.
fn install_date(raw: &str) -> String {
    let raw = raw.trim();
    if raw.len() != 8 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    chrono::NaiveDate::parse_from_str(raw, "%Y%m%d").map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// The program's exe was written on a later day than its uninstall entry's InstallDate: the
/// program replaced its own files after it was installed.
fn written_after_entry(app: &InstalledApp) -> bool {
    let Ok(day) = chrono::NaiveDate::parse_from_str(&app.install_date, "%Y-%m-%d") else { return false };
    let Ok(m) = fs::metadata(&app.exe).and_then(|m| m.modified()) else { return false };
    chrono::DateTime::<chrono::Local>::from(m).date_naive() > day
}

/// 32 or 64 from a PE file's machine field.
fn pe_bits(p: &Path) -> Option<u8> {
    use std::io::Read;
    let mut b = vec![0u8; 4096];
    let n = fs::File::open(p).ok()?.read(&mut b).ok()?;
    b.truncate(n);
    if b.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(b.get(0x3C..0x40)?.try_into().ok()?) as usize;
    if b.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes(b.get(pe + 4..pe + 6)?.try_into().ok()?) {
        0x014C | 0x01C4 => Some(32), // x86, ARM
        0x8664 | 0xAA64 => Some(64), // x64, ARM64
        _ => None,
    }
}

/// Is the installed program 32-bit? The registry view, unless the 32-bit view holds an entry whose
/// exe is 64-bit (OBS Studio) or whose name says so. The other direction isn't trusted: a 64-bit app
/// may well show a 32-bit launcher as its icon. None when nothing tells: a setup bundle (WiX Burn)
/// is a 32-bit program itself and registers in that view whatever it installs, with an icon in the
/// Package Cache. ".NET Runtime - 8.0.34 (x64)" on the 13900KS counted as 32-bit, and RigWise was
/// about to run the x86 installer beside it (2026-12-23).
fn app_is_x86(a: &InstalledApp) -> Option<bool> {
    if !a.x86 || a.bits == 64 {
        return Some(false);
    }
    let bundle = !a.msi && is_guid_key(&a.key_name);
    bits_in_name(&a.name).map(|b| b == 32).or((a.bits == 32 || !bundle).then_some(true))
}

/// The 32 or 64 a program's name states: "(x64)", "(64-bit)", "PowerShell 7-x64".
fn bits_in_name(name: &str) -> Option<u8> {
    let n = name.to_ascii_lowercase();
    let w: Vec<&str> = n.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let pair = |a: &str, b: &str| w.windows(2).any(|p| p[0] == a && p[1] == b);
    if w.iter().any(|w| matches!(*w, "x64" | "amd64" | "arm64" | "win64" | "64bit")) || pair("64", "bit") || pair("x86", "64") {
        Some(64)
    } else if w.iter().any(|w| matches!(*w, "x86" | "win32" | "32bit")) || pair("32", "bit") {
        Some(32)
    } else {
        None
    }
}

/// Folders many programs load files from (a drive root, Windows, Program Files, ProgramData itself):
/// an old uninstall entry may name one of those as the app's folder, and then every running
/// program would look like it is "using its files".
pub(crate) fn is_shared_dir(dir: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    let d = norm(dir);
    if d.len() <= 2 {
        return true; // "C:" or empty
    }
    let programs = format!("{}\\Programs", util::env("LOCALAPPDATA"));
    // the per-user roots too: an entry naming %LOCALAPPDATA% itself would make every program with
    // a file there look like part of this app
    ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "CommonProgramFiles", "CommonProgramFiles(x86)", "USERPROFILE", "LOCALAPPDATA", "APPDATA"]
        .iter()
        .map(|v| util::env(v))
        .chain(std::iter::once(programs))
        .filter(|v| !v.is_empty())
        .any(|v| {
            let v = norm(&v);
            d == v || (v.ends_with("\\windows") && d.starts_with(&format!("{v}\\")))
        })
}

/// The old version's running programs that keep `u`'s update out (blockers.rs).
fn find_blockers(u: &AppUpdate, arp: Option<&InstalledApp>, msix_family: &str) -> Vec<crate::blockers::Blocker> {
    let (machine, user) = in_use_dirs(u, arp);
    crate::blockers::find(&u.id, &machine, &user, &crate::blockers::msix_prefix(msix_family).into_iter().collect::<Vec<_>>())
}

/// `find_blockers` for a result the user sees, whose 关闭这些程序并重试 may close them.
fn name_blockers(u: &AppUpdate, arp: Option<&InstalledApp>, msix_family: &str) -> Vec<crate::blockers::Blocker> {
    let found = find_blockers(u, arp, msix_family);
    crate::blockers::note_shown(&u.id, &found);
    found
}

/// The folders the installed version's running programs are looked for in (blockers.rs):
/// (machine-wide, per-user). The uninstall entry's folder counts as the app's own for services
/// only when the entry is machine-wide: a per-user entry can be written by any program of the
/// user. A machine-wide MSI product whose entry names no folder of its own gets the folders of its
/// installed .exe key files (`trust::msi_exes`: Windows Installer's own records and the cached
/// package in the admin-only C:\Windows\Installer): OpenRGB 0.9.1646's entry has only
/// "MsiExec.exe /X{F0A34BB0-…}", so before the update to 1.1.0 (9800X3D, 2026-12-20) the window
/// didn't name the running C:\Program Files\OpenRGB\OpenRGB.exe.
fn in_use_dirs(u: &AppUpdate, arp: Option<&InstalledApp>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let own = arp.filter(|a| !a.dir.is_empty() && !is_shared_dir(&a.dir));
    let mut machine: Vec<PathBuf> = own.filter(|a| a.scope == "machine").map(|a| PathBuf::from(&a.dir)).into_iter().collect();
    if let Some(a) = arp.filter(|a| own.is_none() && a.scope == "machine") {
        for exe in crate::trust::msi_exes(&a.key_name) {
            if let Some(d) = exe.parent().filter(|d| !is_shared_dir(&d.to_string_lossy())) {
                if !machine.iter().any(|m| m.as_path() == d) {
                    machine.push(d.to_path_buf());
                }
            }
        }
    }
    machine.extend(extra_in_use_dirs(&u.id));
    let user: Vec<PathBuf> = own.filter(|a| a.scope != "machine").map(|a| PathBuf::from(&a.dir)).into_iter().collect();
    (machine, user)
}

/// Extra folders whose files an app's installer refuses to replace while they are loaded.
/// OBS Studio's installer quits with exit code 6 while its game-capture hook is loaded anywhere;
/// any program that starts Vulkan loads it through OBS's Vulkan layer (seen 2026-12-13: Lian Li
/// L-Connect 3).
fn extra_in_use_dirs(id: &str) -> Vec<PathBuf> {
    match id.to_ascii_lowercase().as_str() {
        "obsproject.obsstudio" | "obsproject.obsstudio.pre-release" => {
            vec![PathBuf::from(util::env("ProgramData")).join("obs-studio-hook"), PathBuf::from(util::env("APPDATA")).join("obs-studio-hook")]
        }
        _ => vec![],
    }
}

/// Whether the app's installer refuses to run while another program has one of its files loaded.
fn refuses_loaded(id: &str) -> bool {
    !extra_in_use_dirs(id).is_empty()
}

/// The key names of a publisher's uninstall entries, hidden ones too ("nvidia": "NVIDIA Corporation"). None
/// when a list or an entry that is there couldn't be read.
pub(crate) fn publisher_entries(starts_with: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for path in [UNINSTALL, UNINSTALL_WOW] {
            let root = match RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) {
                Ok(k) => k,
                Err(e) if gone(&e) => continue,
                Err(_) => return None,
            };
            for key_name in util::sub_keys(&root) {
                match root.open_subkey_with_flags(&key_name, KEY_READ) {
                    Ok(k) if reg_str(&k, "Publisher").trim().to_lowercase().starts_with(starts_with) => out.push(key_name),
                    Ok(_) => {}
                    Err(e) if gone(&e) => {}
                    Err(_) => return None,
                }
            }
        }
    }
    Some(out)
}

/// Every uninstall entry's install folder and the folders of its uninstaller and its icon, hidden
/// entries too, shared folders left out: what leftovers.rs must never take for a removed
/// program's. Unlike `program_exe`, installer caches count: an installed product may run its
/// uninstaller from one (Intel ME Components: `ProgramData\Intel Package Cache {1CEAC85D-…}`).
/// (entry key name, folder)
pub(crate) fn entry_dirs() -> Vec<(String, String)> {
    let path_of = |v: &str| -> Option<String> {
        let v = v.trim();
        let p = if let Some(rest) = v.strip_prefix('"') {
            rest.split('"').next().unwrap_or("").to_string()
        } else {
            let low = v.to_ascii_lowercase();
            let end = low.find(".exe").map(|i| i + 4).unwrap_or(v.len());
            v[..end].to_string()
        };
        // an icon reference "C:\x\a.exe,0"
        let p = match p.rsplit_once(',') {
            Some((a, b)) if b.trim().trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) => a.to_string(),
            _ => p,
        };
        let p = util::expand_env(p.trim());
        let pb = PathBuf::from(&p);
        if !pb.is_absolute() {
            return None;
        }
        pb.parent().map(|d| d.to_string_lossy().to_string())
    };
    let mut out = Vec::new();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for path in [UNINSTALL, UNINSTALL_WOW] {
            let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) else { continue };
            for key_name in util::sub_keys(&root) {
                let Ok(k) = root.open_subkey_with_flags(&key_name, KEY_READ) else { continue };
                let dir = reg_str(&k, "InstallLocation").trim_matches('"').to_string();
                let found = [Some(dir).filter(|d| !d.trim().is_empty()), path_of(&reg_str(&k, "UninstallString")), path_of(&reg_str(&k, "DisplayIcon"))];
                for d in found.into_iter().flatten() {
                    if !is_shared_dir(&d) {
                        out.push((key_name.clone(), d));
                    }
                }
            }
        }
    }
    out
}

/// Install folders of the uninstall entries `installed_apps` leaves out (SystemComponent, child
/// entries, updates): a bundle's hidden MSI often names the real folder, e.g. Intel DSA's MSI
/// "C:\Program Files (x86)\Intel\Driver and Support Assistant\" while its visible bundle entry names none.
pub(crate) fn hidden_install_dirs() -> Vec<String> {
    let mut out = Vec::new();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for path in [UNINSTALL, UNINSTALL_WOW] {
            let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) else { continue };
            for key_name in util::sub_keys(&root) {
                let Ok(k) = root.open_subkey_with_flags(&key_name, KEY_READ) else { continue };
                let rt = reg_str(&k, "ReleaseType").to_lowercase();
                let hidden = reg_str(&k, "DisplayName").is_empty()
                    || reg_u32(&k, "SystemComponent") == 1
                    || !reg_str(&k, "ParentKeyName").is_empty()
                    || rt.contains("update")
                    || rt.contains("hotfix")
                    || rt.contains("service pack");
                let dir = reg_str(&k, "InstallLocation").trim_matches('"').to_string();
                if hidden && !dir.is_empty() && !is_shared_dir(&dir) {
                    out.push(dir);
                }
            }
        }
    }
    out
}

pub fn installed_apps() -> Vec<InstalledApp> {
    let roots = [
        (HKEY_LOCAL_MACHINE, UNINSTALL, "machine", false),
        (HKEY_LOCAL_MACHINE, UNINSTALL_WOW, "machine", true),
        (HKEY_CURRENT_USER, UNINSTALL, "user", false),
        (HKEY_CURRENT_USER, UNINSTALL_WOW, "user", true),
    ];
    let mut out: Vec<InstalledApp> = Vec::new();
    for (hive, path, scope, x86) in roots {
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) else { continue };
        for key_name in util::sub_keys(&root) {
            let Ok(k) = root.open_subkey_with_flags(&key_name, KEY_READ) else { continue };
            let name = reg_str(&k, "DisplayName");
            if name.is_empty() || reg_u32(&k, "SystemComponent") == 1 || !reg_str(&k, "ParentKeyName").is_empty() {
                continue;
            }
            let rt = reg_str(&k, "ReleaseType").to_lowercase();
            if rt.contains("update") || rt.contains("hotfix") || rt.contains("service pack") {
                continue;
            }
            let install_date = install_date(&reg_str(&k, "InstallDate"));
            let location = reg_str(&k, "InstallLocation").trim_matches('"').to_string();
            let icon = program_exe(&reg_str(&k, "DisplayIcon"));
            let uninst = program_exe(&reg_str(&k, "UninstallString"));
            let dir = if !location.is_empty() {
                location.clone()
            } else {
                uninst.as_ref().or(icon.as_ref()).and_then(|p| p.parent()).map(|d| d.to_string_lossy().to_string()).unwrap_or_default()
            };
            let program = icon.as_deref().filter(|p| !is_setup_exe(p));
            let bits = program.and_then(pe_bits).unwrap_or(0);
            let exe = program.map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            // an installer that never filled in its template ("%version%", 洛克王国 launcher)
            let version = reg_str(&k, "DisplayVersion");
            let version = if version.len() > 2 && version.starts_with('%') && version.ends_with('%') { String::new() } else { version };
            let gone = {
                use crate::registry::{check_command, check_path, PathState};
                let un = reg_str(&k, "UninstallString");
                reg_u32(&k, "WindowsInstaller") != 1
                    && !location.is_empty()
                    && !un.to_lowercase().contains("msiexec")
                    && matches!(check_path(&location, x86), PathState::Missing(_))
                    && (un.is_empty() || matches!(check_command(&un, x86), PathState::Missing(_)))
            };
            let removable = !gone
                && reg_u32(&k, "NoRemove") != 1
                && !crate::uninstall::protected(&name)
                && (!reg_str(&k, "UninstallString").trim().is_empty() || (reg_u32(&k, "WindowsInstaller") == 1 && is_guid_key(&key_name)));
            out.push(InstalledApp {
                name,
                version,
                publisher: reg_str(&k, "Publisher"),
                location,
                install_date,
                size: reg_u32(&k, "EstimatedSize") as u64 * 1024,
                scope: scope.into(),
                x86,
                bits,
                dir,
                key_name,
                msi: reg_u32(&k, "WindowsInstaller") == 1,
                update_id: None,
                exe,
                removable,
                gone,
                squirrel: {
                    let un = reg_str(&k, "UninstallString").to_lowercase();
                    un.contains("\\update.exe") && un.contains("--uninstall")
                },
                ..Default::default()
            });
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.version.cmp(&b.version)));
    out.dedup_by(|a, b| a.name == b.name && a.version == b.version && a.scope == b.scope);
    for a in out.iter_mut().filter(|a| a.scope == "user") {
        a.all_users = python_series(a).is_some_and(|key| matches!(python_registered(&key), (true, false)));
    }
    out
}

/// The PEP 514 key of a Python uninstall entry: "Python 3.14.11 (64-bit)" by the Python Software
/// Foundation → "3.14", "(32-bit)" → "3.14-32".
fn python_series(a: &InstalledApp) -> Option<String> {
    if !a.publisher.eq_ignore_ascii_case("Python Software Foundation") {
        return None;
    }
    let rest = a.name.strip_prefix("Python ")?;
    let (version, bits) = rest.split_once(' ')?;
    let suffix = match bits {
        "(64-bit)" => "",
        "(32-bit)" => "-32",
        _ => return None,
    };
    let mut parts = version.split('.');
    let (major, minor) = (parts.next()?, parts.next()?);
    let digits = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{major}.{minor}{suffix}"))
}

/// The series a Python uninstall entry's name gives, without its bitness ("3.15"), from Python's
/// own installers ("Python 3.14.11 (64-bit)") and from the Python install manager, whose entries
/// carry no bitness ("Python 3.15.3", key `pymanager-pythoncore-3.15-64`, DisplayVersion "3.15-64").
/// Parts such as "Python 3.14.11 Documentation (64-bit)" give none.
fn python_named_series(a: &InstalledApp) -> Option<String> {
    if !a.publisher.eq_ignore_ascii_case("Python Software Foundation") {
        return None;
    }
    let rest = a.name.strip_prefix("Python ")?;
    let (version, bits) = rest.split_once(' ').unwrap_or((rest, ""));
    if !matches!(bits, "" | "(64-bit)" | "(32-bit)") {
        return None;
    }
    let parts: Vec<&str> = version.split('.').collect();
    let digits = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
    (parts.len() >= 2 && parts.iter().all(|p| digits(p))).then(|| format!("{}.{}", parts[0], parts[1]))
}

/// Whether a Python series is registered for all users (HKLM) and for this user (HKCU), by
/// Python's own registration (PEP 514: `SOFTWARE\Python\PythonCore\<key>`; a 32-bit Python
/// for all users is in the 32-bit view). One whose python.exe is gone doesn't count.
fn python_registered(key: &str) -> (bool, bool) {
    let path = format!(r"SOFTWARE\Python\PythonCore\{key}\InstallPath");
    let view = if key.ends_with("-32") { KEY_WOW64_32KEY } else { KEY_WOW64_64KEY };
    let there = |k: std::io::Result<RegKey>| k.is_ok_and(|k| python_there(&reg_str(&k, ""), &reg_str(&k, "ExecutablePath")));
    let machine = there(RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(&path, KEY_READ | view));
    let user = there(RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(&path, KEY_READ));
    (machine, user)
}

/// Whether the Python a registration names (its folder and, when it says so, its exe) is on the PC.
/// One that can't be looked at counts as there. On the 9700X workstation (2026-12-23) 3.15 was
/// still registered in a temp folder deleted long ago.
fn python_there(dir: &str, exe: &str) -> bool {
    let exe = if exe.trim().is_empty() { Path::new(dir.trim()).join("python.exe") } else { exe.trim().into() };
    exe.is_absolute() && exe.try_exists().unwrap_or(true)
}

// ------------------------------------------------------------------ winget table parsing

/// Slice a line by *display* columns (winget pads CJK characters as width 2).
/// How many columns winget gives a character: it counts what is shown as one (grapheme clusters),
/// so a half-width voice mark takes none of its own ("ﾌﾟ" is one column, not two).
fn columns_of(ch: char) -> usize {
    if matches!(ch, '\u{FF9E}' | '\u{FF9F}') { 0 } else { ch.width().unwrap_or(0) }
}

fn cols_by_width(line: &str, starts: &[usize]) -> Vec<String> {
    let mut out = vec![String::new(); starts.len()];
    let mut col = 0usize;
    for ch in line.chars() {
        let idx = starts.iter().rposition(|&s| s <= col).unwrap_or(0);
        out[idx].push(ch);
        col += columns_of(ch);
    }
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// Whether a line under a table is no row of it: its text goes on across the start of a column, where
/// a row has the space that winget pads every cell with. A short table's summary reads as a row
/// otherwise ("1 package(s) have pins that prevent upgrade…" gave "1 pac", id "kage(s)"). Two columns
/// before the start are looked at too, so a character counted one too wide or narrow drops no row.
fn runs_across(line: &str, starts: &[usize]) -> bool {
    let mut cells: Vec<bool> = Vec::new();
    for ch in line.chars() {
        cells.extend(std::iter::repeat_n(!ch.is_whitespace(), columns_of(ch)));
    }
    starts.iter().any(|&s| s >= 2 && cells.get(s - 2..=s).is_some_and(|c| c.iter().all(|x| *x)))
}

fn clean_lines(raw: &str) -> Vec<String> {
    // winget draws a spinner with '\r'; keep only what is left after the last one.
    raw.lines()
        .map(|l| l.rsplit('\r').next().unwrap_or("").trim_end().to_string())
        .collect()
}

/// Parse every table in winget output. Each row is a map from (English) header to value.
/// The bool says whether the table followed a "require explicit targeting" note.
fn parse_tables(raw: &str) -> Vec<(bool, Vec<HashMap<String, String>>)> {
    let lines = clean_lines(raw);
    let is_sep = |l: &str| {
        let t = l.trim();
        t.len() >= 10 && t.chars().all(|c| c == '-')
    };
    let mut tables = Vec::new();
    let mut last_end = 0usize;
    for i in 1..lines.len() {
        if !is_sep(&lines[i]) {
            continue;
        }
        // two separator lines in a row put `last_end` past `i - 1`
        let between = lines[last_end.min(i - 1)..i - 1].join(" ").to_lowercase();
        let explicit = between.contains("explicit");
        let header = &lines[i - 1];
        let mut starts = vec![0usize];
        let mut names = Vec::new();
        let (mut col, mut prev_space, mut cur) = (0usize, true, String::new());
        for ch in header.chars() {
            if !ch.is_whitespace() && prev_space && col > 0 {
                starts.push(col);
                names.push(std::mem::take(&mut cur).trim().to_string());
            }
            if !ch.is_whitespace() || !cur.is_empty() {
                cur.push(ch);
            }
            prev_space = ch.is_whitespace();
            col += columns_of(ch);
        }
        names.push(cur.trim().to_string());
        name_columns(&mut names, &mut starts);
        let mut rows = Vec::new();
        let mut j = i + 1;
        while j < lines.len() {
            let l = &lines[j];
            if l.trim().is_empty() || (j + 1 < lines.len() && is_sep(&lines[j + 1])) {
                break;
            }
            j += 1;
            if runs_across(l, &starts) {
                continue;
            }
            let c = cols_by_width(l, &starts);
            let mut m = HashMap::new();
            for (k, v) in names.iter().zip(c.into_iter()) {
                m.insert(k.clone(), v);
            }
            rows.push(m);
        }
        last_end = j;
        tables.push((explicit, rows));
    }
    tables
}

/// winget's column headers in every language it ships (its own resource files, 1.29.290), as the
/// English name RigWise uses. "Match" is a column of `winget search`.
const COLUMNS: &[(&str, &[&str])] = &[
    ("Name", &["Name", "Nombre", "Nom", "Nome", "Имя", "名称", "名稱", "名前", "이름"]), // i18n-ignore: winget output
    ("Id", &["Id", "ID", "ИД", "識別碼", "장치 ID"]), // i18n-ignore
    ("Version", &["Version", "Versión", "Versione", "Versão", "Версия", "版本", "バージョン", "버전"]), // i18n-ignore
    ("Match", &["Match", "Übereinstimmung", "Coincidencia", "Correspondance", "Corrispondenza", "Correspondência", "Совпадение", "匹配", "相符", "一致", "일치"]), // i18n-ignore
    ("Available", &["Available", "Verfügbar", "Disponible", "Disponibile", "Disponível", "Доступно", "可用", "利用可能", "사용 가능"]), // i18n-ignore
    ("Source", &["Source", "Quelle", "Origen", "Origine", "Origem", "Источник", "源", "來源", "ソース", "원본"]), // i18n-ignore
];

fn column_name(header: &str) -> Option<&'static str> {
    COLUMNS.iter().find(|(_, all)| all.contains(&header)).map(|(en, _)| *en)
}

/// winget is asked for English output (`--output-locale en-US`, see `winget_base`), which App
/// Installer before 1.30 doesn't know: the headers then come in the Windows display language. Known
/// ones are named by `COLUMNS`, two-word ones ("장치 ID", "사용 가능") joined again first, as the
/// header line was split at every space. That also tells a table without a Source column (only one
/// source is set up, so winget leaves the empty column out: "名称 ID 版本 可用") from one without an
/// Available column ("名称 ID 版本 源"). In a language not listed there the columns go by position:
/// winget prints Name, Id, Version, [Available,] Source in this order.
fn name_columns(names: &mut Vec<String>, starts: &mut Vec<usize>) {
    let mut i = 0;
    while i + 1 < names.len() {
        let two = format!("{} {}", names[i], names[i + 1]);
        if column_name(&two).is_some() {
            names[i] = two;
            names.remove(i + 1);
            starts.remove(i + 1);
        }
        i += 1;
    }
    let known: Vec<Option<&str>> = names.iter().map(|n| column_name(n)).collect();
    if known.contains(&Some("Id")) {
        for (n, k) in names.iter_mut().zip(known) {
            if let Some(k) = k {
                *n = k.to_string();
            }
        }
        return;
    }
    let order: &[&str] = match names.len() {
        5 => &["Name", "Id", "Version", "Available", "Source"],
        4 => &["Name", "Id", "Version", "Source"],
        3 => &["Name", "Id", "Version"],
        _ => return,
    };
    for (n, e) in names.iter_mut().zip(order) {
        *n = e.to_string();
    }
}

/// winget's "Failed when searching source; results will not be included: winget", up to the source's
/// name, in every language it ships. `winget upgrade` and `winget list` treat a source they can't
/// read as a warning and end with exit code 0, so nothing else tells "nothing to update" from "never
/// looked". "Failed in attempting to update the source" is `SOURCE_STALE`.
const SOURCE_FAILED: &[&str] = &[
    "Failed when searching source; results will not be included:",
    "Fehler beim Durchsuchen der Quelle. Ergebnisse werden nicht einbezogen:",
    "Error al buscar en el origen, los resultados no se incluirán:",
    "Échec lors de la recherche de la source ; les résultats ne seront pas inclus :",
    "Errore durante la ricerca nell'origine; i risultati non verranno inclusi:",
    "Falha ao pesquisar origem; os resultados não serão incluídos:",
    "Сбой при поиске в источнике; результаты не будут включены:",
    "搜索源时失败;结果将不包括在内：",   // i18n-ignore: winget output
    "搜尋來源時失敗; 將不會包含結果:",     // i18n-ignore
    "ソースの検索中にエラーが発生しました;結果は含まれません:", // i18n-ignore
    "원본을 검색하는 동안 실패했습니다. 결과가 포함되지 않습니다.", // i18n-ignore
];

/// winget's "Failed in attempting to update the source: winget", as above. It then answers from its
/// last copy of the source, again with exit code 0: on 2026-12-23, with the internet connection
/// dropping out, the update pages of the 9950X and BD790i PCs said that everything was up to date,
/// and a scan minutes later found HWiNFO 8.70 and RStudio 2026.12.1.
const SOURCE_STALE: &[&str] = &[
    "Failed in attempting to update the source:",
    "Fehler beim Versuch, die Quelle zu aktualisieren:",
    "Error al intentar actualizar el origen:",
    "Échec de la tentative de mise à jour de la source :",
    "Non è stato possibile aggiornare l'origine:",
    "Falha ao tentar atualizar a origem:",
    "Не удалось обновить источник:",
    "尝试更新源失败：",               // i18n-ignore: winget output
    "嘗試更新來源失敗：",             // i18n-ignore
    "ソースを更新できませんでした:",   // i18n-ignore
    "원본을 업데이트하지 못했습니다.", // i18n-ignore
];

/// Whether winget said that it couldn't search its own "winget" source.
fn winget_source_failed(out: &str) -> bool {
    winget_source_says(out, SOURCE_FAILED)
}

/// Whether winget said that it couldn't bring its own "winget" source up to date.
fn winget_source_stale(out: &str) -> bool {
    winget_source_says(out, SOURCE_STALE)
}

/// Whether winget said one of `texts` about its own "winget" source. Spaces and the width of
/// punctuation don't count: they differ between winget's versions.
fn winget_source_says(out: &str, texts: &[&str]) -> bool {
    let plain = |s: &str| -> String { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let said: Vec<String> = texts.iter().map(|s| plain(s)).collect();
    clean_lines(out).iter().any(|l| {
        let l = plain(l);
        said.iter().any(|s| l.split_once(s.as_str()).is_some_and(|(_, source)| source == "winget"))
    })
}

/// Set once winget has refused `--output-locale`: App Installer 1.29.290 (a Windows 11 PC with a
/// Ryzen 9 7945HX, 2026-12-18) doesn't know the option and rejects the whole command with
/// 0x8A150002 ("Argument name was not recognized for the current command: '--output-locale'"), so
/// every scan reported no updates. Later calls leave it out; the table headers may then come in the
/// display language, which `name_columns` handles.
static NO_OUTPUT_LOCALE: AtomicBool = AtomicBool::new(false);

/// winget's APPINSTALLER_CLI_ERROR_INVALID_CL_ARGUMENTS
const WINGET_BAD_ARGS: u32 = 0x8A150002;

fn winget_base(args: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    v.extend(["--accept-source-agreements", "--disable-interactivity"].iter().map(|s| s.to_string()));
    if !NO_OUTPUT_LOCALE.load(Ordering::Relaxed) {
        v.extend(["--output-locale", "en-US"].iter().map(|s| s.to_string()));
    }
    v
}

/// Whether winget refused the command because it doesn't know `--output-locale`: the option's name
/// is quoted as typed in the message whatever the display language.
fn refused_output_locale(o: &util::CmdOut) -> bool {
    !o.timed_out && o.code_u32() == Some(WINGET_BAD_ARGS) && (o.stdout.contains("--output-locale") || o.stderr.contains("--output-locale"))
}

/// The elevated app points WebView2 at its own data folder through this variable. Installers we
/// start (and apps they launch when done) must not inherit it, or they would use our folder.
const WEBVIEW2_ENV: &str = "WEBVIEW2_USER_DATA_FOLDER";

/// A child process without our WebView2 setting.
fn child_cmd(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.env_remove(WEBVIEW2_ENV);
    c
}

/// winget names its log after the millisecond it starts (`DiagOutputDir\WinGet-2026-12-18-23-42-25.724.log`)
/// and lets no other process write to it while it runs, and a winget that can't open its log exits
/// at once with 0x8A150001 ("internal error"), printing nothing and writing no log. So of two
/// wingets whose clocks read the same millisecond, the second one fails like that. A batch starts
/// the next app's download while one installs: on the 9700X workstation (2026-12-18) GitHub Copilot
/// CLI's `winget upgrade` and VS Code's `winget download` started in the same second, Copilot got
/// 0x8A150001 with no output and left no log, and the same command a few minutes later went on
/// normally. Both halves checked there: a running winget's log refuses a writer whatever sharing it
/// asks for, and with the next seconds' log names held open winget exited 0x8A150001 in 59 ms
/// with no output. So winget starts are spaced out (`winget_start_gap`), and a winget that ended so
/// (`winget_never_ran`) runs once more.
const WINGET_NO_LOG: u32 = 0x8A150001;

/// The least time between two winget starts. The log name's millisecond is read inside the new
/// process, so starts this far apart don't land on the same one unless one process starts far slower.
const WINGET_START_GAP: Duration = Duration::from_millis(50);

/// Wait until `WINGET_START_GAP` has passed since the last winget this app started.
fn winget_start_gap() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(wait) = last.and_then(|t| WINGET_START_GAP.checked_sub(t.elapsed())) {
        std::thread::sleep(wait);
    }
    *last = Some(Instant::now());
}

/// winget stopped before it did anything: 0x8A150001 within seconds and not a word of output (a
/// spinner is no word), see `WINGET_NO_LOG`.
fn winget_never_ran(code: Option<u32>, out: &str, took: Duration) -> bool {
    code == Some(WINGET_NO_LOG) && took < Duration::from_secs(10) && !out.chars().any(char::is_alphanumeric)
}

fn log_winget_never_ran() {
    log(&tr!("winget 刚启动就退出了（0x8A150001，没有任何输出），多半是和同时启动的另一个 winget 撞上了同一个日志文件名，再运行一次"));
}

/// Start winget through `start` after `winget_start_gap`, and once more when it stopped before
/// doing anything (`winget_never_ran`).
pub(crate) fn winget_retry(start: impl Fn() -> Result<util::CmdOut, String>) -> Result<util::CmdOut, String> {
    winget_start_gap();
    let t = Instant::now();
    let o = start()?;
    if o.timed_out || !winget_never_ran(o.code_u32(), &format!("{}{}", o.stdout, o.stderr), t.elapsed()) {
        return Ok(o);
    }
    log_winget_never_ran();
    std::thread::sleep(Duration::from_millis(300));
    winget_start_gap();
    start()
}

fn winget(args: &[&str], timeout: Duration) -> Result<util::CmdOut, String> {
    let exe = crate::winget_exe::program()?;
    let run = || {
        winget_retry(|| {
            let mut cmd = child_cmd(&exe);
            cmd.args(winget_base(args));
            util::run_cmd(cmd, timeout).map_err(|_| tr!("这台电脑上没有 winget。请在 Microsoft Store 里安装或更新“应用安装程序 (App Installer)”。"))
        })
    };
    let mut o = run()?;
    // every call that was refused tries again: calls run side by side (the scan's `winget list`
    // and `winget upgrade`), and the one that didn't flip the flag used to give up
    if refused_output_locale(&o) {
        if !NO_OUTPUT_LOCALE.swap(true, Ordering::Relaxed) {
            log(&tr!("这个版本的 winget 不认识 --output-locale 参数，去掉它再试一次"));
        }
        o = run()?;
    }
    if !o.timed_out && o.code_u32() == Some(WINGET_DATA_CORRUPT) {
        let n = clear_zeroed_winget_cache();
        if n > 0 {
            log(&tr!("winget 的下载缓存里有 {n} 个文件只剩零字节（多半是死机或断电时正在写），已删掉，再试一次", n));
            return run();
        }
    }
    Ok(o)
}

/// Let winget bring its own source up to date once, before the scan's queries start side by side.
/// winget does it by itself when the last time was over 15 minutes ago, but while one winget
/// installs a newer index, another doesn't wait: it says at once that the source couldn't be updated
/// and answers from the older copy. So 0.8.30 said that winget's source couldn't be reached, and
/// scanned again 4 minutes later, at each of the 13900KS's three starts on 2026-12-23 that came
/// that long after the last refresh, although the connection was fine (winget 1.30.320, its logs;
/// with no newer index out, as at 23:20 that day, three queries at once all succeed).
/// `winget source update` waits for its turn. It takes 0.3 s when there is nothing newer and about
/// 2 s otherwise, which one of the queries used to take before it answered. When it fails, the
/// queries try again themselves and say so.
fn refresh_source() {
    let Ok(exe) = crate::winget_exe::program() else { return };
    let done = winget_retry(|| {
        let mut cmd = child_cmd(&exe);
        // not through `winget_base`: this command has no --accept-source-agreements and refuses it
        cmd.args(["source", "update", "--name", "winget", "--disable-interactivity"]);
        util::run_cmd(cmd, Duration::from_secs(90))
    });
    match done {
        Ok(o) if o.ok() => {}
        Ok(o) => log(&format!("winget source update exit {:?}, timed out {}: {} {}", o.code, o.timed_out, clean_lines(&o.stdout).join(" "), clean_lines(&o.stderr).join(" "))),
        Err(e) => log(&format!("winget source update: {e}")),
    }
}

/// winget's "The source data is corrupted or tampered": a cached manifest or version file doesn't
/// match the hash in the source index.
const WINGET_DATA_CORRUPT: u32 = 0x8A15003F;

/// Delete files in winget's own download caches that are nothing but zero bytes: what a freeze or
/// power loss leaves of a file winget was writing. winget keeps serving such a copy from its cache
/// and answers 0x8A15003F for that package from then on, and `winget source update` doesn't help.
/// Seen on the 9700X workstation (2026-12-17) after a freeze: Cursor's manifest `3c09[1]` and its
/// `versionData.mszyml` in winget's WinINet cache were 4491 and 13744 zero bytes. Returns how many
/// files were deleted.
fn clear_zeroed_winget_cache() -> usize {
    let local = PathBuf::from(util::env("LOCALAPPDATA"));
    let roots = [
        local.join(r"Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\AC\INetCache"),
        PathBuf::from(util::env("TEMP")).join(r"WinGet\cache"),
    ];
    roots.iter().map(|r| clear_zeroed_in(r, 8)).sum()
}

fn clear_zeroed_in(dir: &Path, depth: u32) -> usize {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() && depth > 0 {
            n += clear_zeroed_in(&p, depth - 1);
        } else if ft.is_file() && only_zero_bytes(&p) && fs::remove_file(&p).is_ok() {
            n += 1;
        }
    }
    n
}

/// A non-empty file of at most 512 MB that holds nothing but zero bytes (reads until the first other byte).
fn only_zero_bytes(p: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(p) else { return false };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 || len > 512 << 20 {
        return false;
    }
    let mut buf = vec![0u8; 64 << 10];
    loop {
        match f.read(&mut buf) {
            Ok(0) => return true,
            Ok(k) if buf[..k].iter().all(|b| *b == 0) => {}
            _ => return false,
        }
    }
}

/// Full package IDs from `winget export` (used when the table cut an ID short with "…").
fn export_ids() -> Vec<String> {
    let tmp = util::data_dir().join("winget_export.json");
    let _ = fs::remove_file(&tmp);
    let p = tmp.to_string_lossy().to_string();
    let _ = winget_retry(|| {
        let mut cmd = child_cmd(crate::winget_exe::program()?);
        cmd.args(["export", "-o", &p, "--accept-source-agreements", "--disable-interactivity"]);
        util::run_cmd(cmd, WINGET_TIMEOUT)
    });
    let txt = fs::read_to_string(&tmp).unwrap_or_default();
    let _ = fs::remove_file(&tmp);
    let v: serde_json::Value = serde_json::from_str(txt.trim_start_matches('\u{feff}')).unwrap_or_default();
    let mut ids = Vec::new();
    if let Some(srcs) = v["Sources"].as_array() {
        for s in srcs {
            if let Some(pk) = s["Packages"].as_array() {
                for p in pk {
                    if let Some(id) = p["PackageIdentifier"].as_str() {
                        ids.push(id.to_string());
                    }
                }
            }
        }
    }
    ids
}

/// What `winget upgrade` answered.
#[derive(Default)]
struct Offers {
    ups: Vec<AppUpdate>,
    /// What kept the list from being complete, "" = nothing.
    error: String,
    /// winget couldn't reach its own source (`AppScan.offline`).
    offline: bool,
}

/// The updates `winget upgrade` lists, from `source` only when one is given.
fn winget_updates(include_unknown: bool, source: Option<&str>) -> Offers {
    let failed = |error: String, offline: bool| Offers { ups: Vec::new(), error, offline };
    let mut args = vec!["upgrade"];
    if include_unknown {
        args.push("--include-unknown");
    }
    if let Some(s) = source {
        args.extend(["--source", s]);
    }
    let o = match winget(&args, WINGET_TIMEOUT) {
        Ok(o) => o,
        Err(e) => return failed(e, false),
    };
    if o.timed_out {
        return failed(tr!("winget 查询超时（可能网络太慢）"), true);
    }
    let (mut ups, tables) = upgrade_rows(&o.stdout);
    let need_export = ups.iter().any(|u| u.id.ends_with('…'));
    if need_export {
        let all = export_ids();
        for u in ups.iter_mut().filter(|u| u.id.ends_with('…')) {
            let prefix = u.id.trim_end_matches('…');
            let m: Vec<&String> = all.iter().filter(|x| x.starts_with(prefix)).collect();
            if m.len() == 1 {
                u.id = m[0].clone();
            }
        }
        ups.retain(|u| !u.id.ends_with('…'));
    }
    // winget failed and printed no table: say so instead of "everything is up to date".
    // Not errors: "no applicable upgrade" and "no installed package matched".
    if ups.is_empty() && !o.ok() && !o.stdout.contains("No installed package") && o.code_u32() != Some(UPDATE_NOT_APPLICABLE) {
        log(&format!("winget upgrade exit {:?}: {} {}", o.code, o.stdout, o.stderr));
        let out = if o.stdout.trim().is_empty() { &o.stderr } else { &o.stdout };
        return failed(tr!("没能查询软件更新：{e}", e = winget_error_text(o.code_u32().unwrap_or(0), out, "")), false);
    }
    // winget printed a table, but not one row of it could be read
    if ups.is_empty() && tables && !need_export {
        log(&format!("winget upgrade: table not understood: {}", o.stdout));
        return failed(tr!("没能查询软件更新：{e}", e = tr!("看不懂 winget 列出的表格")), false);
    }
    // exit code 0, but its own source was never searched
    if winget_source_failed(&o.stdout) || winget_source_failed(&o.stderr) {
        log(&format!("winget upgrade: source failed: {} {}", o.stdout, o.stderr));
        return Offers { ups, error: tr!("没能查询软件更新：{e}", e = tr!("winget 这次打不开它的软件源。检查网络后重新扫描")), offline: true };
    }
    // exit code 0 and a list, but from winget's last copy of the source
    let offline = winget_source_stale(&o.stdout) || winget_source_stale(&o.stderr);
    if offline {
        log("winget upgrade: the source couldn't be updated, the list comes from winget's last copy");
    }
    Offers { ups, error: String::new(), offline }
}

/// `all`, asked without naming a source, together with `own`, asked for the winget source alone.
/// winget matches a program to one package only, and when that is the Store's entry, which names no
/// version, it offers nothing: WeChat 4.2.1.11 on the BD790i PC (2026-12-23) was matched to
/// XPFCKBRNFZQ62G, while `--source winget` offered 4.2.2.8 as Tencent.WeChat.Universal. A row only
/// `own` has counts when it belongs to an uninstall entry; an app that came from the Store (it has
/// none) stays the Store's. The Store's answer goes over the network each time, so when only `all`
/// failed, `own` is the list.
fn both_sources(all: Offers, own: Offers, installed: &[InstalledApp]) -> Offers {
    if !own.error.is_empty() {
        return all;
    }
    if !all.error.is_empty() {
        log(&format!("winget upgrade failed ({}), the winget source alone answered", all.error));
        return own;
    }
    let mut both = Offers { offline: all.offline || own.offline, ..all };
    for u in own.ups {
        if both.ups.iter().any(|x| x.id.eq_ignore_ascii_case(&u.id)) || match_arp(&u, installed).is_none() {
            continue;
        }
        log(&format!("{} {} → {}: only the winget source offers it", u.id, u.installed, u.available));
        both.ups.push(u);
    }
    both
}

/// The rows of `winget upgrade`'s tables, and whether it printed a table at all.
fn upgrade_rows(out: &str) -> (Vec<AppUpdate>, bool) {
    let mut ups = Vec::new();
    let mut tables = false;
    for (_explicit, rows) in parse_tables(out) {
        // winget prints a table only when it has a row, even if none of them could be read
        tables = true;
        for r in rows {
            let id = r.get("Id").cloned().unwrap_or_default();
            let available = r.get("Available").cloned().unwrap_or_default();
            if id.is_empty() || id.contains(' ') || available.is_empty() {
                continue;
            }
            ups.push(AppUpdate {
                id,
                name: r.get("Name").cloned().unwrap_or_default(),
                installed: r.get("Version").cloned().unwrap_or_default(),
                available,
                source: r.get("Source").cloned().unwrap_or_else(|| "winget".into()),
                publisher: String::new(),
                scope: String::new(),
                ignored: false,
            });
        }
    }
    (ups, tables)
}

// ------------------------------------------------------------------ programs winget has no package for

/// One row of `winget list`.
#[derive(Debug, Clone, Default)]
struct ListRow {
    name: String,
    id: String,
    version: String,
    available: String,
    source: String,
}

fn list_rows(raw: &str) -> Vec<ListRow> {
    let get = |r: &HashMap<String, String>, k: &str| r.get(k).cloned().unwrap_or_default();
    parse_tables(raw)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .filter(|r| !get(r, "Id").is_empty())
        .map(|r| ListRow { name: get(&r, "Name"), id: get(&r, "Id"), version: get(&r, "Version"), available: get(&r, "Available"), source: get(&r, "Source") })
        .collect()
}

/// winget's APPINSTALLER_CLI_ERROR_NO_APPLICATIONS_FOUND: a `winget list` query matched nothing.
const WINGET_NO_MATCH: u32 = 0x8A150014;

/// `winget list`, everything installed, or with `name` only what that name matches among winget's
/// own packages: asking the Store too, as winget does by default, took 3.4-4.0 s per lookup instead
/// of 0.5-0.6 s (13900KS, 2026-12-23), and its rows aren't used (`from_winget_source`). None when
/// winget failed or timed out.
fn winget_list(name: Option<&str>) -> Option<Vec<ListRow>> {
    let mut args = vec!["list"];
    if let Some(n) = name {
        args.extend(["--name", n, "--source", "winget"]);
    }
    let o = winget(&args, Duration::from_secs(180)).ok()?;
    if o.timed_out {
        log(&format!("winget list {name:?} timed out"));
        return None;
    }
    if !o.ok() && o.code_u32() == Some(WINGET_NO_MATCH) {
        return Some(Vec::new());
    }
    // without its own source winget matches no program to a package: "winget has no package for it"
    // would be wrong for every program, and `resolve_unmatched` would believe it for days
    if winget_source_failed(&o.stdout) || winget_source_failed(&o.stderr) {
        log(&format!("winget list {name:?}: source failed"));
        return None;
    }
    let rows = list_rows(&o.stdout);
    if !o.ok() {
        log(&format!("winget list {name:?} exit {:#x?}, {} rows: {} {}", o.code_u32(), rows.len(), o.stdout.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>(), o.stderr));
    }
    (o.ok() || !rows.is_empty()).then_some(rows)
}

/// Whether a row is a package of the winget source. With a single source set up winget leaves the
/// Source column out: then the id tells, "Discord.Discord" (publisher and package) against the
/// Store's "9NBLGGH4NNS1" and the "ARP\…" / "MSIX\…" of a program matched to no package.
fn from_winget_source(r: &ListRow) -> bool {
    if r.source.is_empty() { r.id.contains('.') && !r.id.contains('\\') } else { r.source.eq_ignore_ascii_case("winget") }
}

/// The uninstall entry behind a `winget list` id like "ARP\Machine\X86\Afterburner", which is
/// how winget lists a program it matched no package to: (scope, 32-bit registry view, key name).
fn arp_id(id: &str) -> Option<(&'static str, bool, &str)> {
    let mut p = id.splitn(4, '\\');
    if !p.next()?.eq_ignore_ascii_case("ARP") {
        return None;
    }
    let scope = match p.next()?.to_ascii_lowercase().as_str() {
        "machine" => "machine",
        "user" => "user",
        _ => return None,
    };
    let x86 = p.next()?.eq_ignore_ascii_case("x86");
    let key = p.next()?;
    (!key.is_empty()).then_some((scope, x86, key))
}

/// The game platform that installs and updates this program, by its folder or publisher.
fn launcher_of(a: &InstalledApp) -> Option<&'static str> {
    let dir = format!("{}\\", a.dir.to_lowercase().replace('/', "\\"));
    let publisher = a.publisher.to_lowercase();
    let name = a.name.to_lowercase();
    if steam_managed(a) || dir.contains("\\steamapps\\") {
        Some("Steam")
    } else if dir.contains("\\epic games\\") && !name.starts_with("epic games") {
        Some("Epic Games Launcher")
    } else if publisher.contains("riot games") && name != "riot client" {
        Some("Riot Client")
    } else if publisher.contains("blizzard") && name != "battle.net" {
        Some("Battle.net")
    } else if (publisher.contains("electronic arts") || dir.contains("\\ea games\\")) && name != "ea app" {
        Some("EA app")
    } else if dir.contains("\\ubisoft game launcher\\games\\") {
        Some("Ubisoft Connect")
    } else if dir.contains("\\gog galaxy\\games\\") {
        Some("GOG Galaxy")
    } else if dir.contains("\\wegameapps\\") {
        Some("WeGame")
    } else {
        None
    }
}

/// Programs that check for their own updates and that winget doesn't track (lower case, matched as
/// the whole name or its start before a space). NVIDIA App updated itself only when its tray icon
/// was clicked (BD790i, 2026-12-18).
const SELF_UPDATING: &[&str] = &["rigwise", "nvidia app", "razer synapse", "riot client", "battle.net", "ea app", "ubisoft connect", "gog galaxy", "microsoft visual studio installer"];

/// Parts of Windows that Windows Update keeps current (Update Health Tools is KB4023057).
const WINDOWS_PARTS: &[&str] = &["microsoft update health tools"];

/// A driver or the software that comes with one: the driver page checks NVIDIA's, Intel's and
/// AMD's (graphics, chipset, Killer Wi-Fi suite, Bluetooth).
fn driver_part(a: &InstalledApp) -> bool {
    let n = a.name.to_lowercase();
    ["driver", "驱动", "chipset", "physx", "frameview"].iter().any(|w| n.contains(w)) // i18n-ignore
        || ["amd software", "amd radeon software", "amd install manager", "intel(r) wireless bluetooth", "intel® killer", "intel(r) killer", "killer performance", "nvidia control panel", "nvidia hd audio"]
            .iter()
            .any(|p| n.starts_with(p))
}

/// How a program winget has no package for gets its updates: ("launcher", platform), ("self", ""),
/// ("windows", ""), ("driver", "") or ("other", "").
fn update_route(a: &InstalledApp) -> (&'static str, &'static str) {
    let n = a.name.to_lowercase();
    if let Some(l) = launcher_of(a) {
        ("launcher", l)
    } else if WINDOWS_PARTS.iter().any(|w| n.starts_with(w)) {
        ("windows", "")
    } else if a.squirrel || SELF_UPDATING.iter().any(|s| n == *s || n.starts_with(&format!("{s} "))) {
        ("self", "")
    } else if driver_part(a) {
        ("driver", "")
    } else {
        ("other", "")
    }
}

/// A device or program name without trademark signs, spaces and case: "Intel® Wireless
/// Bluetooth®" and "Intel(R) Wireless Bluetooth(R)" compare equal.
pub(crate) fn plain_name(s: &str) -> String {
    let l = s.to_lowercase().replace("(r)", "").replace("(tm)", "");
    l.chars().filter(|c| !matches!(c, '®' | '™' | '©') && !c.is_whitespace()).collect()
}

/// Give each driver package (`no_update` "driver") the driver a present device of exactly its
/// name runs, when that isn't the entry's version (see `InstalledApp::driver_version`).
fn fill_driver_versions(installed: &mut [InstalledApp]) {
    if !installed.iter().any(|a| a.no_update == "driver") {
        return;
    }
    let devices = crate::system::all_devices();
    for a in installed.iter_mut().filter(|a| a.no_update == "driver") {
        let name = plain_name(&a.name);
        let mut same = devices.iter().filter(|d| !d.version.is_empty() && plain_name(&d.name) == name);
        let Some(d) = same.next() else { continue };
        // devices of one name on different drivers: nothing to say for sure
        if same.any(|o| o.version != d.version) || d.version == a.version {
            continue;
        }
        a.driver_version = d.version.clone();
        a.driver_date = d.date.clone();
    }
}

/// Mark the installed programs that `winget list` shows by their uninstall entry instead of a
/// package id (winget matched no package to them), with how they get their updates. Returns how
/// many were marked.
fn mark_unmatched(installed: &mut [InstalledApp], rows: &[ListRow]) -> usize {
    let mut n = 0;
    for (scope, x86, key) in rows.iter().filter_map(|r| arp_id(&r.id)) {
        let cut = key.ends_with('…');
        let key = key.trim_end_matches('…');
        let fits = |a: &InstalledApp| a.scope == scope && if cut { a.key_name.to_lowercase().starts_with(&key.to_lowercase()) } else { a.key_name.eq_ignore_ascii_case(key) };
        let cands: Vec<usize> = (0..installed.len()).filter(|&i| fits(&installed[i])).collect();
        let pick = match cands.as_slice() {
            [i] => Some(*i),
            many => many.iter().copied().find(|&i| installed[i].x86 == x86),
        };
        if let Some(i) = pick.filter(|&i| installed[i].no_update.is_empty()) {
            let (kind, via) = update_route(&installed[i]);
            installed[i].no_update = kind.into();
            installed[i].via = via.into();
            n += 1;
        }
    }
    n
}

/// How long "winget has no package by that name either" is believed (`resolve_unmatched`).
const UNMATCHED_DAYS: i64 = 3;

fn unmatched_key(a: &InstalledApp) -> String {
    format!("{}|{}|{}|{}", a.scope, a.x86 as u8, a.key_name.to_lowercase(), a.version)
}

/// winget leaves an installed program unmatched in its full listing when more than one of its
/// packages could be it (its log: "Found multiple matches for installed package"): Discord's entry
/// fits Discord.Discord and Discord.Discord.arm64, MSI Afterburner's Guru3D.Afterburner and its
/// Beta. So `winget upgrade` never offered Discord 1.0.9274 over the installed 1.0.9224 (BD790i,
/// 2026-12-18, with or without --include-unknown), while `winget list --name Discord` matched it
/// and showed the new version. So each unmatched program that may have a package (not a game
/// platform's, not a driver) is looked up by its name without version numbers ("MSI Afterburner";
/// the whole "MSI Afterburner 4.6.6" matches nothing), four at a time, 0.6–3.5 s each; a row from
/// the winget source with the same name counts. Store rows don't: the Store matched NVIDIA App
/// to its own listing, which has no version to compare. Programs found nowhere are remembered for
/// `UNMATCHED_DAYS` (per version, in the private folder). Runs beside `winget upgrade`, so it adds
/// next to nothing to the scan (16 lookups in 11 s on the BD790i, the upgrade query takes longer).
/// Returns the updates found this way, and whether every lookup was answered.
fn resolve_unmatched(installed: &mut [InstalledApp]) -> (Vec<AppUpdate>, bool) {
    use std::sync::atomic::AtomicUsize;
    let file = util::private_dir().map(|d| d.join("winget-unmatched.json"));
    let mut cache: HashMap<String, String> = file.as_ref().and_then(|f| fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = chrono::Utc::now();
    let before = cache.len();
    cache.retain(|_, t| chrono::DateTime::parse_from_rfc3339(t).is_ok_and(|t| now.signed_duration_since(t) < chrono::Duration::days(UNMATCHED_DAYS)));
    let mut changed = cache.len() != before;
    let todo: Vec<(usize, String)> = installed
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a.no_update.as_str(), "self" | "other") && !a.gone && !cache.contains_key(&unmatched_key(a)))
        .map(|(i, a)| (i, name_family(&a.name)))
        .filter(|(_, q)| q.chars().count() >= 2)
        .collect();
    let next = AtomicUsize::new(0);
    let found: Mutex<Vec<(usize, Option<Vec<ListRow>>)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..todo.len().min(4) {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some((i, q)) = todo.get(k) else { break };
                let rows = winget_list(Some(q));
                found.lock().unwrap_or_else(|e| e.into_inner()).push((*i, rows));
            });
        }
    });
    let mut ups = Vec::new();
    let mut complete = true;
    for (i, rows) in found.into_inner().unwrap() {
        let Some(rows) = rows else {
            complete = false;
            continue;
        };
        let a = &installed[i];
        let same_name = |r: &ListRow| {
            let n = r.name.trim_end_matches('…').trim();
            if r.name.ends_with('…') { a.name.to_lowercase().starts_with(&n.to_lowercase()) } else { a.name.eq_ignore_ascii_case(n) }
        };
        let hits: Vec<&ListRow> = rows.iter().filter(|r| from_winget_source(r) && !r.id.ends_with('…') && same_name(r)).collect();
        let hit = if hits.len() == 1 { Some(hits[0]) } else { hits.into_iter().find(|r| r.version == a.version) };
        let Some(r) = hit else {
            cache.insert(unmatched_key(a), now.to_rfc3339());
            changed = true;
            continue;
        };
        log(&tr!("{name}：winget 的完整列表里没对上它（有不止一个软件包可能是它），按名字单独查到 {id}", name = a.name, id = r.id));
        if !r.available.is_empty() && !r.available.eq_ignore_ascii_case("unknown") && !ups.iter().any(|u: &AppUpdate| u.id.eq_ignore_ascii_case(&r.id)) {
            ups.push(AppUpdate { id: r.id.clone(), name: r.name.clone(), installed: r.version.clone(), available: r.available.clone(), source: "winget".into(), ..Default::default() });
        }
        let a = &mut installed[i];
        a.no_update.clear();
        a.via.clear();
    }
    if changed {
        if let Some(f) = &file {
            let _ = util::write_atomic(f, serde_json::to_vec_pretty(&cache).unwrap_or_default());
        }
    }
    (ups, complete)
}

// ------------------------------------------------------------------ newer major versions

/// A program whose every major version is its own winget package, installed next to the others
/// (Python.Python.3.14, Python.Python.3.15 …): winget offers only the patches of the series that
/// is installed, never the next series, so the scan looks for that one itself (`new_majors`).
/// Python 3.15.3 had been out since 2026-12-08 while every scan on the 13900KS offered nothing
/// over the installed 3.14.11 (2026-12-18). Only programs listed here: for most other
/// per-version families another version is no upgrade (.NET and Visual C++ runtimes: programs
/// need the very one they were built for) or needs more than an install (MariaDB, PostgreSQL:
/// the data has to be migrated).
struct MajorFamily {
    /// the package ids without the series: "Python.Python." + "3.15"
    prefix: &'static str,
    name: &'static str,
    /// the installer's signer, pinned (install_new's rule), read from python-3.15.3-amd64.exe
    signer: &'static str,
}

const MAJOR_FAMILIES: &[MajorFamily] = &[MajorFamily { prefix: "Python.Python.", name: "Python", signer: "Python Software Foundation" }];

/// A newer major version of an installed program (`MajorFamily`) that isn't installed yet.
#[derive(Serialize, Clone, Debug, Default)]
pub struct NewMajor {
    /// its package, "Python.Python.3.15"
    pub id: String,
    /// "Python"
    pub family: String,
    /// "Python 3.15"
    pub name: String,
    /// winget's newest version of it, "3.15.3"
    pub version: String,
    pub series: String,
    /// the newest series installed, "3.14", and its uninstall entry (the window's row: name,
    /// version, scope, registry view, key name)
    pub old_series: String,
    pub old_name: String,
    pub old_version: String,
    pub scope: String,
    pub x86: bool,
    pub key_name: String,
    /// where to install the new one: "machine", "user", or "" for winget's choice
    #[serde(skip)]
    pub install_scope: String,
}

/// The series of a family's package id ("3.15" of "Python.Python.3.15"): digits and dots only, so
/// a truncated id ("Python.Python.3.1…") or another package that starts the same doesn't count.
fn family_series<'a>(f: &MajorFamily, id: &'a str) -> Option<&'a str> {
    let head = id.get(..f.prefix.len())?;
    if !head.eq_ignore_ascii_case(f.prefix) {
        return None;
    }
    let s = &id[f.prefix.len()..];
    let parts: Vec<&str> = s.split('.').collect();
    (parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))).then_some(s)
}

/// A release, not a preview: "3.15.3", not "3.16.0a2" or "3.16.0rc1".
fn final_release(v: &str) -> bool {
    let v = v.trim();
    !v.is_empty() && v.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// The uninstall entry `winget list` shows in a row: same name (a name winget cut short with "…"
/// by its start), the one at the row's version when the name is there twice.
fn entry_of<'a>(installed: &'a [InstalledApp], r: &ListRow) -> Option<&'a InstalledApp> {
    let cut = r.name.ends_with('…');
    let want = r.name.trim_end_matches('…').trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let same: Vec<&InstalledApp> = installed.iter().filter(|a| if cut { a.name.to_lowercase().starts_with(&want) } else { a.name.to_lowercase() == want }).collect();
    if same.len() == 1 {
        return Some(same[0]);
    }
    same.into_iter().find(|a| a.version == r.version)
}

/// The newer series of family `f`, from `winget list` (`listed`, what is installed) and `winget
/// search --id <prefix>` (`searched`, every series winget has): the newest series with a final
/// release, when it is newer than every series installed.
fn new_major_of(f: &MajorFamily, installed: &[InstalledApp], listed: &[ListRow], searched: &[ListRow]) -> Option<NewMajor> {
    fn newest<'a>(rows: impl Iterator<Item = (&'a str, &'a ListRow)>) -> Option<(&'a str, &'a ListRow)> {
        rows.max_by(|a, b| version_order(a.0, b.0).unwrap_or(std::cmp::Ordering::Equal))
    }
    let (have, row) = newest(listed.iter().filter_map(|r| family_series(f, &r.id).map(|s| (s, r))))?;
    let (best, offer) = newest(searched.iter().filter(|r| final_release(&r.version)).filter_map(|r| family_series(f, &r.id).map(|s| (s, r))))?;
    if version_order(best, have) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    // installed in a way winget doesn't match to its package: the Python install manager's
    // "Python 3.15.3", which winget lists as Python.Python.3.14 (9700X workstation, 2026-12-23).
    // An entry whose folder was deleted by hand doesn't count.
    let left = |a: &InstalledApp| a.gone || (!a.location.is_empty() && !Path::new(&a.location).try_exists().unwrap_or(true));
    if f.prefix == "Python.Python." && installed.iter().any(|a| python_named_series(a).as_deref() == Some(best) && !left(a)) {
        return None;
    }
    let entry = entry_of(installed, row);
    Some(NewMajor {
        id: offer.id.clone(),
        family: f.name.into(),
        name: format!("{} {best}", f.name),
        version: offer.version.trim().to_string(),
        series: best.into(),
        old_series: have.into(),
        old_name: entry.map_or_else(|| row.name.clone(), |a| a.name.clone()),
        old_version: entry.map_or_else(|| row.version.clone(), |a| a.version.clone()),
        scope: entry.map(|a| a.scope.clone()).unwrap_or_default(),
        x86: entry.is_some_and(|a| a.x86),
        key_name: entry.map(|a| a.key_name.clone()).unwrap_or_default(),
        install_scope: String::new(),
    })
}

/// `winget search --id <text>` in the winget source: every package whose id contains it.
fn winget_search_id(text: &str) -> Option<Vec<ListRow>> {
    let o = winget(&["search", "--id", text, "--source", "winget"], Duration::from_secs(120)).ok()?;
    if o.timed_out {
        log(&format!("winget search --id {text} timed out"));
        return None;
    }
    if !o.ok() && o.code_u32() == Some(WINGET_NO_MATCH) {
        return Some(Vec::new());
    }
    let rows = list_rows(&o.stdout);
    (o.ok() || !rows.is_empty()).then_some(rows)
}

/// Where a Python series is installed, from Python's own registration (PEP 514:
/// `SOFTWARE\Python\PythonCore\<series>`, under HKLM = for all users, HKCU = for this user).
/// The uninstall entry can't tell: Python's all-users installer files its bundle under HKCU
/// (13900KS, 2026-12-18: "Python 3.14.11 (64-bit)" under HKCU, its files in Program
/// Files\Python314, the series registered under HKLM). "" when the series isn't registered.
fn python_scope(series: &str) -> &'static str {
    match python_registered(series) {
        (true, _) => "machine",
        (false, true) => "user",
        _ => "",
    }
}

/// The newer major versions of installed programs (`MajorFamily`); one `winget search` per family
/// that has a series installed (about 2 s, beside the upgrade query).
fn new_majors(installed: &[InstalledApp], listed: &[ListRow]) -> Vec<NewMajor> {
    let mut out = Vec::new();
    for f in MAJOR_FAMILIES {
        if !listed.iter().any(|r| family_series(f, &r.id).is_some()) {
            continue;
        }
        let Some(searched) = winget_search_id(f.prefix) else { continue };
        if let Some(mut m) = new_major_of(f, installed, listed, &searched) {
            // Python's own registration (PEP 514) knows the series whatever installed it
            if f.prefix == "Python.Python." && [m.series.clone(), format!("{}-32", m.series)].iter().any(|k| python_registered(k) != (false, false)) {
                log(&format!("{} {}: already registered under SOFTWARE\\Python\\PythonCore, not offered", m.family, m.series));
                continue;
            }
            m.install_scope = if f.prefix == "Python.Python." { python_scope(&m.old_series).into() } else { m.scope.clone() };
            log(&tr!("{name} 已经出了（{v}），winget 把每个大版本当成单独的软件，不会当成 {old} 的更新提示", name = m.name, v = m.version, old = m.old_name));
            out.push(m);
        }
    }
    out
}

/// 另装 on a newer major version (`NewMajor`): install_new's checks with the family's pinned
/// signer, in the scope the installed series has; then the series must be registered.
pub fn install_major(m: &NewMajor, s: &Settings, rep: &Reporter) -> Result<String, String> {
    let f = MAJOR_FAMILIES.iter().find(|f| family_series(f, &m.id) == Some(m.series.as_str())).ok_or_else(|| tr!("找不到可以安装的版本"))?;
    let msg = install_new_scoped(&[m.id.as_str()], &m.name, f.signer, &m.install_scope, s, rep, &m.id)?;
    if f.prefix == "Python.Python." && python_scope(&m.series).is_empty() {
        return Err(tr!("{name} 的安装程序已经运行完，但还找不到 {name} 的注册信息。请重新扫描看看", name = m.name));
    }
    Ok(msg)
}

/// Which registry entry does this winget row belong to?
fn match_arp(u: &AppUpdate, apps: &[InstalledApp]) -> Option<usize> {
    let trunc = u.name.ends_with('…');
    let want = u.name.trim_end_matches('…').trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let cands: Vec<usize> = apps
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            let n = a.name.to_lowercase();
            if trunc { n.starts_with(&want) } else { n == want }
        })
        .map(|(i, _)| i)
        .collect();
    if cands.len() == 1 {
        return Some(cands[0]);
    }
    let by_ver: Vec<usize> = cands.into_iter().filter(|&i| apps[i].version == u.installed).collect();
    if by_ver.len() == 1 { Some(by_ver[0]) } else { None }
}

/// Installed through Steam (its uninstall entry is "Steam App <id>"): Steam updates it.
pub(crate) fn steam_managed(a: &InstalledApp) -> bool {
    a.key_name.to_lowercase().starts_with("steam app ")
}

/// A game a launcher installed whose entry names no folder of its own: `dir` then comes from its
/// uninstaller, which is the launcher's ("C:\Program Files (x86)\Steam\steam.exe"
/// steam://uninstall/3265070), so it is the launcher's folder, not the game's. On the 9800X3D
/// (2026-12-20) "Steam App 3265070" (筑城记：中世纪, no InstallLocation) had Steam's folder, and
/// the startup page said Steam's Run entry belonged to that game.
pub(crate) fn borrowed_dir(a: &InstalledApp) -> bool {
    a.location.trim().is_empty() && launcher_of(a).is_some()
}

/// An app name without its version numbers: "MariaDB 12.3 (x64)" → "mariadb (x64)". Keeps what
/// tells products apart ("(x86)" / "(x64)", "Edge" / "Edge WebView2 Runtime").
pub(crate) fn name_family(s: &str) -> String {
    s.split_whitespace()
        .filter(|w| !w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.').split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Some packages install each major version next to the old one (MariaDB 12.3 and 13.1 both
/// stay). After the new one is in, winget still offers it for the old copy: is the offered
/// version already installed as another entry of the same publisher and product (same name
/// apart from version numbers)?
fn newer_copy_installed(u: &AppUpdate, old: &InstalledApp, apps: &[InstalledApp]) -> bool {
    let family = name_family;
    !u.available.is_empty()
        && !old.publisher.is_empty()
        && apps.iter().any(|a| {
            a.key_name != old.key_name && a.version == u.available && a.publisher == old.publisher && family(&a.name) == family(&old.name)
        })
}

/// Windows' list of every MSIX / Store package on the PC, also those staged but not in use yet;
/// readable without admin rights. Each subkey is a package full name with a `Path` value.
const MSIX_REPOSITORY: &str = r"SOFTWARE\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\PackageRepository\Packages";

struct MsixPackage {
    family: String,
    version: String,
    dir: String,
}

fn msix_packages() -> Vec<MsixPackage> {
    let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(MSIX_REPOSITORY) else { return vec![] };
    util::sub_keys(&k)
        .into_iter()
        .filter_map(|full| {
            let (family, version) = msix_family(&full)?;
            let dir = k.open_subkey(&full).map(|s| reg_str(&s, "Path")).unwrap_or_default();
            Some(MsixPackage { family, version, dir })
        })
        .collect()
}

/// (package family, version) of every MSIX / Store package on the PC (guide.rs: brand apps that
/// come from the Store, such as MSI Center).
pub(crate) fn msix_versions() -> Vec<(String, String)> {
    msix_packages().into_iter().map(|p| (p.family, p.version)).collect()
}

/// "OpenAI.Codex_26.1212.2500.0_x64__2p2nqsd0c76g0" → ("OpenAI.Codex_2p2nqsd0c76g0", "26.1212.2500.0").
/// A full name is name_version_architecture_resourceid_publisherid; names have no "_". A bundle
/// (resource id "~") is left out: its version is the bundle's own, not the app's. The Store's
/// PowerShell on the BD790i (2026-12-18) has the bundle Microsoft.PowerShell_2026.811.2337.0_neutral_~_…
/// beside the package 7.6.5.0 it installed, which read as a newer copy waiting for PowerShell to close.
fn msix_family(full: &str) -> Option<(String, String)> {
    let p: Vec<&str> = full.split('_').collect();
    if p.len() != 5 || p[0].is_empty() || p[1].is_empty() || p[4].is_empty() || p[3] == "~" {
        return None;
    }
    Some((format!("{}_{}", p[0], p[4]), p[1].to_string()))
}

/// The package's own name (`<Properties><DisplayName>` in its AppxManifest.xml); "" when it is a
/// resource reference or can't be read, and for a framework package: Windows never "switches to a
/// newer copy when it is closed" there. A framework another account or the system has staged is
/// simply not this user's yet: the BD790i (2026-12-18) has Microsoft.WindowsAppRuntime.2 2.7.2.0
/// staged for SYSTEM and 2.4.0.0 installed for the user, and the update page told the user to
/// close "WindowsAppRuntime.2" and open it again.
fn msix_display_name(dir: &str) -> String {
    let Ok(x) = fs::read_to_string(Path::new(dir).join("AppxManifest.xml")) else { return String::new() };
    if x.contains("<Framework>true</Framework>") {
        return String::new();
    }
    let Some(i) = x.find("<DisplayName>") else { return String::new() };
    let rest = &x[i + "<DisplayName>".len()..];
    let n = rest.find("</DisplayName>").map(|j| rest[..j].trim()).unwrap_or("");
    if n.starts_with("ms-resource:") {
        return resource_name(dir, &x, n).unwrap_or_default();
    }
    n.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// A manifest's `ms-resource:` display name read from the package's own resources, in the user's
/// language as winget shows it: App Installer's is "ms-resource:appDisplayName", so the Store's staged
/// 1.30.320 was never matched to winget's row "App Installer" and the update page offered 1.29.380,
/// which Windows then refused (9800X3D, 2026-12-21). The package's full name is its folder's name,
/// its name the `<Identity Name=…>` attribute.
fn resource_name(dir: &str, manifest: &str, value: &str) -> Option<String> {
    let full = Path::new(dir).file_name()?.to_string_lossy().to_string();
    let id = manifest.find("<Identity")?;
    let attr = &manifest[id..];
    let start = attr[..attr.find('>')?].find(" Name=\"")? + " Name=\"".len();
    let name = &attr[start..start + attr[start..].find('"')?];
    let key = value.strip_prefix("ms-resource:")?;
    let uri = if key.starts_with("//") {
        format!("ms-resource:{key}")
    } else if key.starts_with('/') {
        format!("ms-resource://{name}{key}")
    } else if key.contains('/') {
        format!("ms-resource://{name}/{key}")
    } else {
        format!("ms-resource://{name}/resources/{key}")
    };
    let mut buf = [0u16; 512];
    unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(&windows::core::HSTRING::from(format!("@{{{full}?{uri}}}")), &mut buf, None) }.ok()?;
    let s = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    (!s.trim().is_empty() && !s.starts_with("ms-resource:")).then(|| s.trim().to_string())
}

fn version_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let parts = |v: &str| v.trim().split('.').map(|x| x.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    let (mut x, mut y) = (parts(a)?, parts(b)?);
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    Some(x.cmp(&y))
}

/// An MSIX app that updates itself: its updater downloads the next version while the app runs, and
/// Windows switches to it only when the app is closed. Until then winget still sees the old version
/// and may offer one that is newer than that but older than the downloaded one, which Windows then
/// refuses (winget reports only 0x80070002 "file not found"). ChatGPT on the 13900KS, 2026-12-17:
/// 26.1212.2500.0 in use, 26.1212.5555.0 downloaded the day before, winget offered 26.1212.4238.0.
/// Returns the downloaded version when one of the same package (same name as winget shows, same
/// version in use) is at least as new as winget's.
fn staged_newer(u: &AppUpdate, pkgs: &[MsixPackage], name_of: impl Fn(&str) -> String) -> Option<String> {
    use std::cmp::Ordering::*;
    let trunc = u.name.ends_with('…');
    let want = u.name.trim_end_matches('…').trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    pkgs.iter().filter(|cur| same_version(&cur.version, &u.installed)).find_map(|cur| {
        let newest = pkgs
            .iter()
            .filter(|p| p.family == cur.family)
            .filter(|p| version_order(&p.version, &u.installed) == Some(Greater) && matches!(version_order(&p.version, &u.available), Some(Greater | Equal)))
            .max_by(|a, b| version_order(&a.version, &b.version).unwrap_or(Equal))?;
        let n = name_of(&cur.dir).to_lowercase();
        let same = !n.is_empty() && if trunc { n.starts_with(&want) } else { n == want };
        same.then(|| newest.version.clone())
    })
}

/// The uninstall entry winget's row stands for already has the offered version, and none of that
/// product (same name apart from version numbers) is left at the version winget reports: winget's
/// view is out of date. winget is a packaged (MSIX) app, and what it reads from HKCU can differ
/// from the registry itself: on the 7950X3D test PC (2026-12-17) it read Ollama's per-user entry
/// as "Ollama version 0.40.22", InstallDate 20261212 (the copy winget had installed for RigWise on
/// 12-12), also with reg query run inside winget's package (Invoke-CommandInDesktopPackage), while
/// the key itself said "Ollama version 0.40.23", 20261217 after RigWise ran the 0.40.23 installer.
/// RigWise then could not confirm the update and offered it again after every scan.
fn registry_already_new(u: &AppUpdate, apps: &[InstalledApp]) -> Option<usize> {
    if u.name.ends_with('…') || u.available.is_empty() || u.installed.is_empty() || winget_range(&u.installed) {
        return None;
    }
    let family = name_family(&u.name);
    if family.is_empty() {
        return None;
    }
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b) || same_version(a, b);
    let cands: Vec<usize> = apps.iter().enumerate().filter(|(_, a)| name_family(&a.name) == family).map(|(i, _)| i).collect();
    if cands.iter().any(|&i| same(&apps[i].version, &u.installed)) {
        return None;
    }
    cands.into_iter().find(|&i| same(&apps[i].version, &u.available))
}

/// Debug builds only, for trying the update page's download progress, 停止 and the overlap of
/// downloads and installs on a PC with few updates: RIGWISE_APPS_PRETEND="VideoLAN.VLC;…" lists
/// these winget packages first as updates even though they aren't installed. Their download and
/// checks run for real; the install step only gets winget's "no installed package" and installs
/// nothing. Release builds never read it.
fn pretend_updates() -> Vec<AppUpdate> {
    if !cfg!(debug_assertions) {
        return vec![];
    }
    let Ok(v) = std::env::var("RIGWISE_APPS_PRETEND") else { return vec![] };
    v.split(';')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| AppUpdate { id: id.into(), name: id.into(), installed: "0".into(), available: String::new(), source: "winget".into(), ..Default::default() })
        .collect()
}

pub fn scan(settings: &Settings) -> AppScan {
    let mut installed = std::thread::scope(|s| {
        s.spawn(refresh_source);
        installed_apps()
    });
    // which programs winget has no package for, and a lookup by name for those it couldn't
    // match (`resolve_unmatched`), beside the upgrade query
    let (all, own, side) = std::thread::scope(|s| {
        let inst = &mut installed;
        let own = s.spawn(|| winget_updates(settings.include_unknown, Some("winget")));
        let side = s.spawn(move || {
            let rows = winget_list(None)?;
            let marked = mark_unmatched(inst, &rows);
            fill_driver_versions(inst);
            let (extra, complete) = resolve_unmatched(inst);
            Some((marked, extra, complete, new_majors(inst, &rows)))
        });
        (winget_updates(settings.include_unknown, None), own.join(), side.join().ok().flatten())
    });
    let own = own.unwrap_or_else(|_| Offers { error: "panicked".into(), ..Default::default() });
    let Offers { ups: mut updates, error: winget_error, offline } = both_sources(all, own, &installed);
    let mut majors = Vec::new();
    let mut complete = false;
    if let Some((marked, extra, all, m)) = side {
        complete = all;
        majors = m;
        let left = installed.iter().filter(|a| !a.no_update.is_empty()).count();
        log(&tr!("软件扫描：winget 没对上的软件 {marked} 个，按名字又查到 {found} 个，其中有新版的 {n} 个；剩下 {left} 个查不到更新", marked, found = marked - left, n = extra.len(), left));
        if winget_error.is_empty() {
            let extra: Vec<AppUpdate> = extra.into_iter().filter(|e| !updates.iter().any(|u| u.id.eq_ignore_ascii_case(&e.id))).collect();
            updates.extend(extra);
        }
    }
    // after the offers found by name are in: they can be remembered ones too
    let mut unchanged = Vec::new();
    if winget_error.is_empty() {
        unchanged = take_unchanged(&mut updates, complete);
        unchanged.extend(take_google_updater(&mut updates));
    }
    // winget matches Steam games and apps to its own standalone package by name; installing
    // that fails ("No applicable installer found") and isn't what the user has anyway
    updates.retain(|u| {
        let steam = match_arp(u, &installed).is_some_and(|i| steam_managed(&installed[i]));
        if steam {
            log(&tr!("{name} 是通过 Steam 安装的，由 Steam 负责更新，不列在这里", name = u.name));
        }
        !steam
    });
    updates.retain(|u| {
        let dup = match_arp(u, &installed).is_some_and(|i| newer_copy_installed(u, &installed[i], &installed));
        if dup {
            log(&tr!("{name}：{v} 已经和旧版本并排装好，不再提示更新旧版本", name = u.name, v = u.available));
        }
        !dup
    });
    // an uninstalled program's leftover entry: an "update" would install it again, or fail when
    // its installer looks for the old copy
    updates.retain(|u| {
        let Some(a) = match_arp(u, &installed).map(|i| &installed[i]).filter(|a| a.gone) else { return true };
        log(&tr!("{name}：Windows 应用列表里这条 {v} 的记录指向的文件夹和卸载程序都已经不在了（软件已经删掉，只剩记录），不提示更新。这条记录可以在“注册表”页清掉", name = u.name, v = shown_old_version(u, Some(a))));
        false
    });
    updates.retain(|u| {
        let Some(i) = match_arp(u, &installed) else { return true };
        if same_version(&installed[i].version, &u.available) {
            return true;
        }
        match files_ahead(&installed[i], &u.available) {
            Some(v) if same_version(&v, &u.available) => {
                log(&tr!("{name}：程序文件已经是 {v}，只是 Windows 应用列表里的版本号还没改，不再提示更新", name = u.name, v = u.available));
                false
            }
            Some(v) => {
                log(&tr!("{name}：程序文件已经是 {v}，比 winget 提供的 {new} 还新（软件自己更新过，Windows 应用列表里还写着 {old}），不提示更新，免得装回旧版本", name = u.name, v, new = u.available, old = installed[i].version));
                false
            }
            None => true,
        }
    });
    updates.splice(0..0, pretend_updates());
    let msix = msix_packages();
    let mut staged = Vec::new();
    updates.retain(|u| match staged_newer(u, &msix, msix_display_name) {
        Some(v) => {
            log(&tr!("{name}：自己已经下载好 {staged}，Windows 等它关掉后换上；winget 的 {v} 不比它新，不再提示", name = u.name, staged = v, v = u.available));
            staged.push(StagedApp { id: u.id.clone(), name: u.name.clone(), installed: u.installed.clone(), staged: v, available: u.available.clone() });
            false
        }
        None => true,
    });
    updates.retain(|u| {
        let done = registry_already_new(u, &installed).is_some();
        if done {
            log(&tr!("{name}：Windows 应用列表里已经是 {v}，winget 看到的还是旧记录，不再提示更新", name = u.name, v = u.available));
        }
        !done
    });
    for u in updates.iter_mut() {
        if let Some(i) = match_arp(u, &installed) {
            installed[i].update_id = Some(u.id.clone());
            u.publisher = installed[i].publisher.clone();
            u.scope = install_scope(&installed[i]).to_string();
        }
        u.ignored = settings.ignored_apps.iter().any(|x| x.eq_ignore_ascii_case(&u.id));
    }
    trust::note_offered(&updates);
    let relaunch = browsers_waiting();
    for b in &relaunch {
        log(&if b.open {
            tr!("{name}：新版本 {staged} 已经装好，开着的还是 {running}，关掉再打开后换上", name = b.name, staged = b.staged, running = b.running)
        } else {
            tr!("{name}：新版本 {staged} 已经装好，{name} 没开着，下次打开时换下 {running}", name = b.name, staged = b.staged, running = b.running)
        });
    }
    log(&tr!("软件扫描：已安装 {installed} 个，可更新 {n} 个", installed = installed.len(), n = updates.len()));
    AppScan { installed, updates, staged, relaunch, unchanged, new_majors: majors, winget_error, offline }
}

/// Whether an installer address carries the version or its first parts: Audacity's
/// "audacity-win-4.0.2-x86_64.msi" for winget's 4.0.2.263060742. Erring towards "yes" only means
/// an install that changed nothing is reported as unconfirmed instead of remembered.
fn url_names_version(url: &str, version: &str) -> bool {
    let parts: Vec<&str> = version.trim().split('.').collect();
    (2..=parts.len()).rev().map(|n| parts[..n].join(".")).filter(|v| v.len() >= 3).any(|v| trust::names_version(url, &v))
}

fn unchanged_file() -> PathBuf {
    util::trust_dir().join("unchanged-updates.json")
}

static UNCHANGED_LOCK: Mutex<()> = Mutex::new(());

fn unchanged_list() -> Vec<UnchangedApp> {
    fs::read_to_string(unchanged_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_unchanged(list: &[UnchangedApp]) {
    if let Ok(t) = serde_json::to_string_pretty(list) {
        let _ = util::write_atomic(&unchanged_file(), t);
    }
}

/// Remember that installing `u` left the program at `now` (see `UnchangedApp`).
fn remember_unchanged(u: &AppUpdate, now: &str) {
    remember_as(u, now, "");
}

/// Remember an offer RigWise won't install, for `kind`'s reason ("deny": the manifest says winget
/// can't upgrade it), shown as a note while winget lists that version.
fn remember_skipped(u: &AppUpdate, kind: &str) {
    remember_as(u, &u.installed, kind);
}

fn remember_as(u: &AppUpdate, now: &str, kind: &str) {
    let _g = UNCHANGED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = unchanged_list();
    list.retain(|x| !x.id.eq_ignore_ascii_case(&u.id));
    let name = u.name.strip_suffix(&format!(" {}", u.installed)).unwrap_or(&u.name).to_string();
    list.push(UnchangedApp { id: u.id.clone(), name, available: u.available.clone(), installed: now.to_string(), date: chrono::Local::now().format("%Y-%m-%d").to_string(), kind: kind.to_string() });
    save_unchanged(&list);
}

/// Take the offers out of `updates` that an earlier install showed to change nothing, and forget
/// the remembered ones winget no longer lists at that version (it moved on, or the program is
/// gone): a new version number may be a real update. When the lookups by name were not all
/// answered (`complete` false), one that isn't listed at all is kept: its offer may be missing
/// only from this scan.
fn take_unchanged(updates: &mut Vec<AppUpdate>, complete: bool) -> Vec<UnchangedApp> {
    let _g = UNCHANGED_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let list = unchanged_list();
    if list.is_empty() {
        return vec![];
    }
    let (out, keep) = split_unchanged(updates, &list, complete);
    if keep.len() != list.len() {
        save_unchanged(&keep);
    }
    out
}

/// `take_unchanged` without the file: (offers taken out, entries to keep).
fn split_unchanged(updates: &mut Vec<AppUpdate>, list: &[UnchangedApp], complete: bool) -> (Vec<UnchangedApp>, Vec<UnchangedApp>) {
    let listed = |x: &UnchangedApp| updates.iter().any(|u| u.id.eq_ignore_ascii_case(&x.id) && u.available == x.available);
    let gone = |x: &UnchangedApp| !updates.iter().any(|u| u.id.eq_ignore_ascii_case(&x.id));
    let out: Vec<UnchangedApp> = list.iter().filter(|x| listed(x)).cloned().collect();
    let keep: Vec<UnchangedApp> = list.iter().filter(|x| listed(x) || (!complete && gone(x))).cloned().collect();
    updates.retain(|u| {
        let Some(x) = out.iter().find(|x| x.id.eq_ignore_ascii_case(&u.id)) else { return true };
        if x.kind == "deny" {
            log(&tr!("{name}：winget 的 {v} 不能用 winget 更新（厂商的清单写明，{date} 试过），不再列出这个版本", name = x.name.clone(), v = x.available.clone(), date = x.date.clone()));
        } else {
            log(&tr!("{name}：winget 的 {v} 之前装过一次（{date}），装完还是 {now}，不再提示这个版本", name = x.name.clone(), v = x.available.clone(), date = x.date.clone(), now = x.installed.clone()));
        }
        false
    });
    (out, keep)
}

/// Versions of Google's updater on this PC: the version folders of GoogleUpdater (and of the old
/// Google Update) machine-wide and for this user, e.g. "160.0.8193.0".
fn google_updater_versions() -> Vec<String> {
    let mut out = Vec::new();
    for base in [util::env("ProgramFiles(x86)"), util::env("ProgramFiles"), util::env("LOCALAPPDATA")] {
        if base.is_empty() {
            continue;
        }
        for sub in ["GoogleUpdater", "Update"] {
            let Ok(rd) = fs::read_dir(Path::new(&base).join("Google").join(sub)) else { continue };
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if e.path().is_dir() && n.split('.').count() >= 3 && n.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
                    out.push(n);
                }
            }
        }
    }
    out
}

/// The versions Google's updater has its apps registered at (`Clients\{app id}\pv`, machine-wide
/// and per user): the versions it keeps current itself.
fn google_registered_versions() -> Vec<String> {
    let mut out = Vec::new();
    for (hive, path) in [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Google\Update\Clients"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Google\Update\Clients"),
        (HKEY_CURRENT_USER, r"Software\Google\Update\Clients"),
    ] {
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(path, KEY_READ) else { continue };
        for k in util::sub_keys(&root) {
            if let Ok(c) = root.open_subkey_with_flags(&k, KEY_READ) {
                let pv = reg_str(&c, "pv");
                if !pv.is_empty() {
                    out.push(pv);
                }
            }
        }
    }
    out
}

/// Offers whose "new version" is the version of Google's updater on this PC, for a program that
/// updater keeps current itself (registered at exactly the installed version). winget's
/// Google.PlayGames lists 160.0.8193.0, which is GoogleUpdater's version (its folder
/// `Google\GoogleUpdater\160.0.8193.0`, service "GoogleUpdaterService160.0.8193.0"), while Play
/// Games is 26.12.154.2, registered as `pv` 26.12.154.2 under its app id, and its installer only asks
/// the updater for the current Play Games (BD790i, 2026-12-19: installed twice, nothing changed;
/// the updater's own check said "noupdate"). Seen without installing anything, unlike `take_unchanged`.
fn take_google_updater(updates: &mut Vec<AppUpdate>) -> Vec<UnchangedApp> {
    if !updates.iter().any(|u| u.id.to_ascii_lowercase().starts_with("google.")) {
        return vec![];
    }
    split_google_updater(updates, &google_updater_versions(), &google_registered_versions())
}

fn split_google_updater(updates: &mut Vec<AppUpdate>, updater: &[String], registered: &[String]) -> Vec<UnchangedApp> {
    let mut out = Vec::new();
    updates.retain(|u| {
        let ours = u.id.to_ascii_lowercase().starts_with("google.")
            && updater.iter().any(|v| same_version(v, &u.available))
            && registered.iter().any(|v| same_version(v, &u.installed));
        if ours {
            let name = u.name.strip_suffix(&format!(" {}", u.installed)).unwrap_or(&u.name).to_string();
            log(&tr!("{name}：winget 的 {v} 是 Google 更新程序自己的版本号，{name} 由它自动更新，登记的版本 {now} 就是装着的，不提示", name = name.clone(), v = u.available.clone(), now = u.installed.clone()));
            out.push(UnchangedApp { id: u.id.clone(), name, available: u.available.clone(), installed: u.installed.clone(), date: String::new(), kind: "google".into() });
        }
        !ours
    });
    out
}

// ------------------------------------------------------------------ update pipeline

#[derive(Clone, Debug, Default)]
struct InstallerInfo {
    file: PathBuf,
    /// PackageVersion of the downloaded manifest.
    version: String,
    sha256: String,
    itype: String,
    nested: String,
    silent: String,
    custom: String,
    /// InstallerSwitches.Upgrade, which winget appends when it updates an installed copy. Visual
    /// Studio's bootstrapper needs its `update`: without it, it runs `install`, finds the product
    /// already there and quits with exit code 1 (VS Community 18.13.1 → 18.13.2, 2026-12-17).
    upgrade: String,
    /// PackageFamilyName of an MSIX package: its running processes are found by their folder.
    family: String,
    scope: String,
    arch: String,
    upgrade_behavior: String,
    elevation: String,
    success_codes: Vec<i64>,
    reboot_codes: Vec<i64>,
    product_codes: Vec<String>,
    /// InstallerUrl: the address winget downloaded it from.
    url: String,
}

fn ystr(v: &Yaml) -> String {
    v.text().to_string()
}

/// winget saves an .msixbundle as "….msix" when its manifest says `InstallerType: msix`, and Windows
/// picks the signature check by the file's extension: PowerShell 7.7.1's bundle (7700X, 2026-12-21)
/// came back as "The form specified for the subject is not one supported or known by the specified
/// trust provider" under that name and as validly signed by Microsoft Corporation as .msixbundle.
/// So a bundle gets its own extension back. Only these checks use the file: winget downloads again.
fn name_bundle(file: PathBuf) -> PathBuf {
    let ext = file.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
    if !matches!(ext.as_str(), "msix" | "appx") || !is_msix_bundle(&file) {
        return file;
    }
    let named = file.with_extension(format!("{ext}bundle"));
    match fs::rename(&file, &named) {
        Ok(()) => named,
        Err(_) => file,
    }
}

/// A bundle holds AppxMetadata/AppxBundleManifest.xml; the zip directory at the end of the file
/// lists it. A single package has AppxManifest.xml instead.
fn is_msix_bundle(file: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = fs::File::open(file)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        let mut b = Vec::new();
        f.take(TAIL).read_to_end(&mut b)?;
        Ok(b)
    };
    let name = b"AppxMetadata/AppxBundleManifest.xml";
    read().is_ok_and(|b| b.windows(name.len()).any(|w| w.eq_ignore_ascii_case(name)))
}

/// Read what `winget download` left in `dir`: the installer file and its manifest.
fn read_download(dir: &Path) -> Result<InstallerInfo, String> {
    let mut yaml = None;
    let mut file = None;
    for e in fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        match p.extension().and_then(|x| x.to_str()).map(|x| x.to_lowercase()).as_deref() {
            Some("yaml") | Some("yml") => yaml = Some(p),
            _ => file = Some(p),
        }
    }
    let file = name_bundle(file.ok_or_else(|| tr!("下载目录里找不到安装包"))?);
    let yaml = yaml.ok_or_else(|| tr!("下载目录里找不到官方清单（manifest）"))?;
    let txt = fs::read_to_string(&yaml).map_err(|e| e.to_string())?;
    let root = Yaml::parse(&txt).map_err(|e| tr!("清单格式错误：{e}", e))?;
    let inst = root["Installers"].items().first().cloned().unwrap_or_default();
    // installer-level value, falling back to the manifest root (winget's inheritance rule)
    let get = |k: &str| -> Yaml {
        let v = &inst[k];
        if v.is_null() { root[k].clone() } else { v.clone() }
    };
    let switches = get("InstallerSwitches");
    let mut info = InstallerInfo {
        file,
        version: ystr(&root["PackageVersion"]),
        sha256: ystr(&get("InstallerSha256")).to_lowercase(),
        itype: ystr(&get("InstallerType")).to_lowercase(),
        nested: ystr(&get("NestedInstallerType")).to_lowercase(),
        silent: ystr(&switches["Silent"]),
        custom: ystr(&switches["Custom"]),
        upgrade: ystr(&switches["Upgrade"]),
        family: ystr(&get("PackageFamilyName")),
        scope: ystr(&get("Scope")).to_lowercase(),
        arch: ystr(&get("Architecture")).to_lowercase(),
        upgrade_behavior: ystr(&get("UpgradeBehavior")),
        elevation: ystr(&get("ElevationRequirement")),
        url: ystr(&get("InstallerUrl")),
        ..Default::default()
    };
    info.success_codes = get("InstallerSuccessCodes").items().iter().filter_map(Yaml::int).collect();
    for e in get("ExpectedReturnCodes").items() {
        if e["ReturnResponse"].text().starts_with("reboot") {
            info.reboot_codes.extend(e["InstallerReturnCode"].int());
        }
    }
    let pc = ystr(&get("ProductCode"));
    if !pc.is_empty() {
        info.product_codes.push(pc);
    }
    for e in get("AppsAndFeaturesEntries").items() {
        let pc = ystr(&e["ProductCode"]);
        if !pc.is_empty() {
            info.product_codes.push(pc);
        }
        if info.itype == "exe" {
            // "exe" wrappers often declare the real type here (e.g. inno)
            let t = ystr(&e["InstallerType"]).to_lowercase();
            if !t.is_empty() {
                info.itype = format!("exe:{t}");
            }
        }
    }
    Ok(info)
}

/// "{8-4-4-4-12 hex}" — how Windows Installer names a product's uninstall entry.
pub(crate) fn is_guid_key(name: &str) -> bool {
    let Some(inner) = name.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else { return false };
    let parts: Vec<&str> = inner.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// "{BCCBDF6A-9448-4838-944B-2CB9539D572E}" → "A6FDBCCB8449838449B4C29B35D975E2": how Windows
/// Installer names a product's keys under ...\Installer\Products.
pub(crate) fn packed_guid(guid: &str) -> Option<String> {
    if !is_guid_key(guid) {
        return None;
    }
    let h: Vec<char> = guid.trim_matches(['{', '}']).chars().filter(|c| *c != '-').map(|c| c.to_ascii_uppercase()).collect();
    let mut out: String = h[0..8].iter().rev().chain(h[8..12].iter().rev()).chain(h[12..16].iter().rev()).collect();
    for pair in h[16..32].chunks(2) {
        out.push(pair[1]);
        out.push(pair[0]);
    }
    Some(out)
}

/// For whom Windows Installer keeps a product: (for every user of the PC, for single users).
fn msi_users(code: &str) -> (bool, bool) {
    const DATA: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData";
    let Some(packed) = packed_guid(code) else { return (false, false) };
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let has = |sid: &str| hklm.open_subkey_with_flags(format!(r"{DATA}\{sid}\Products\{packed}"), KEY_READ).is_ok();
    let Ok(data) = hklm.open_subkey_with_flags(DATA, KEY_READ) else { return (false, false) };
    (has("S-1-5-18"), util::sub_keys(&data).iter().any(|sid| sid != "S-1-5-18" && has(sid)))
}

/// Whether an installed copy is there for every user of the PC. An MSI product's uninstall entry
/// doesn't tell: installed for one user by an elevated program it is under HKLM too (Python Launcher
/// 3.15.3 on the Colorful X870E bench and the 13900KS, 2027-01-01).
fn for_every_user(a: &InstalledApp) -> bool {
    match msi_users(&a.key_name) {
        (false, false) => install_scope(a) == "machine",
        (all, _) => all,
    }
}

/// The property that makes an MSI install for every user, when the copy it updates is there for every
/// user and the manifest leaves it open. Without it such a package may go in for the current user only,
/// whatever `Scope: machine` in its manifest says: Python Launcher 3.15.3 (its manifest has no switches)
/// then stood beside 3.12.10, and `C:\Windows\py.exe`, which comes first in the PATH, stayed old (Colorful
/// X870E bench, 2027-01-01). winget doesn't add it either.
fn every_user_switch(inst: &InstallerInfo, arp: &InstalledApp) -> Option<&'static str> {
    let msi = matches!(inst.itype.split(':').next(), Some("msi" | "wix"));
    let switches = format!("{} {} {}", inst.silent, inst.custom, inst.upgrade).to_uppercase();
    let says = switches.contains("ALLUSERS") || switches.contains("MSIINSTALLPERUSER");
    (msi && !says && inst.scope != "user" && for_every_user(arp)).then_some("ALLUSERS=1")
}

/// The new version went in for the current user only, beside the old one for every user.
fn only_for_one_user(arp: &InstalledApp, product_codes: &[String]) -> bool {
    msi_users(&arp.key_name).0 && product_codes.iter().any(|c| !c.eq_ignore_ascii_case(&arp.key_name) && msi_users(c) == (false, true))
}

/// A machine-wide MSI product whose registration is half gone: Windows Installer still keeps its
/// install data and cached package (UserData\S-1-5-18), but the published product key under
/// Classes\Installer\Products is missing, so it answers "not installed" (1605) to an uninstall
/// and winget can't remove the old version before installing the new one. Seen 2026-12-17 on
/// the 9700X workstation: Blender 5.3.0 and 5.2.2 (8 of 140 machine-wide products, most of them
/// leftovers of removed programs). Returns the cached package, only from Windows' own
/// administrator-only Installer folder.
fn broken_msi_cache(arp: &InstalledApp) -> Option<PathBuf> {
    if arp.scope != "machine" {
        return None;
    }
    let packed = packed_guid(&arp.key_name)?;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if hklm.open_subkey_with_flags(format!(r"SOFTWARE\Classes\Installer\Products\{packed}"), KEY_READ).is_ok() {
        return None;
    }
    let props = hklm
        .open_subkey_with_flags(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products\{packed}\InstallProperties"), KEY_READ)
        .ok()?;
    let pkg = PathBuf::from(reg_str(&props, "LocalPackage"));
    let cache = PathBuf::from(util::env("windir")).join("Installer");
    let in_cache = pkg.parent().is_some_and(|d| d.to_string_lossy().eq_ignore_ascii_case(&cache.to_string_lossy()));
    let is_msi = pkg.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));
    (in_cache && is_msi && pkg.is_file()).then_some(pkg)
}

/// Install the product again from its cached package, which publishes its registration again
/// (files of the same version are left as they are). Checked by hand on Blender 5.3.0 first: the
/// product state went from 2 to 5 and winget's update to 5.3.1 then went through.
fn reregister_msi(pkg: &Path, log_dir: &Path) -> Result<(), String> {
    let log_file = log_dir.join("reregister.log");
    let mut cmd = child_cmd("msiexec.exe");
    cmd.raw_arg(format!("/i \"{}\" ALLUSERS=1 /qn /norestart /l*v \"{}\"", pkg.display(), log_file.display()));
    let o = util::run_cmd(cmd, INSTALL_TIMEOUT)?;
    if o.timed_out {
        return Err(crate::i18n::t(TIMEOUT_MSG));
    }
    match o.code.unwrap_or(-1) as i64 {
        0 | 3010 | 1641 => Ok(()),
        code => Err(msi_code_text(code).unwrap_or_else(|| tr!("安装程序返回错误代码 {code}", code))),
    }
}

/// Is it safe to run the verified installer ourselves (instead of letting winget download it again)?
/// winget's "no applicable update" (APPINSTALLER_CLI_ERROR_UPDATE_NOT_APPLICABLE)
const UPDATE_NOT_APPLICABLE: u32 = 0x8A15002B;

/// The download is of another installer kind than the installed copy (an MSI against an entry
/// that isn't one, the reverse, or an app package: PowerShell 7.7.1, .msixbundle, over 7.6.11, a
/// setup bundle) and doesn't carry its product code: run directly it would install beside the old
/// version, and winget refuses the upgrade.
fn installer_kind_changed(inst: &InstallerInfo, arp: &InstalledApp) -> bool {
    !inst.product_codes.iter().any(|c| c.eq_ignore_ascii_case(&arp.key_name)) && !same_kind(&inst.itype, arp)
}

/// Whether an installer type from winget ("inno", "wix", "zip:portable") is of the kind that an
/// uninstall entry stands for: Windows Installer's or a program of its own, never an app package.
fn same_kind(itype: &str, arp: &InstalledApp) -> bool {
    match itype.split(':').next().unwrap_or("") {
        "msi" | "wix" => arp.msi,
        "msix" | "appx" => false,
        _ => !arp.msi,
    }
}

fn direct_install_ok(inst: &InstallerInfo, arp: Option<&InstalledApp>) -> Result<(), String> {
    let arp = arp.ok_or_else(|| tr!("没能对应到已安装的记录"))?;
    let base_type = inst.itype.split(':').next().unwrap_or("");
    let known = matches!(base_type, "msi" | "wix" | "burn" | "inno" | "nullsoft");
    let exe_ok = base_type == "exe" && !inst.silent.is_empty();
    if !(known || exe_ok) {
        return Err(tr!("安装包类型 {t} 交给 winget 处理更稳妥", t = inst.itype));
    }
    if !inst.nested.is_empty() {
        return Err(tr!("压缩包里的安装程序交给 winget 处理"));
    }
    if inst.upgrade_behavior.eq_ignore_ascii_case("uninstallPrevious") {
        return Err(tr!("需要先卸载旧版，交给 winget 处理"));
    }
    if inst.elevation.eq_ignore_ascii_case("elevationProhibited") {
        return Err(tr!("这个安装包不允许以管理员身份运行，交给 winget 处理"));
    }
    if install_scope(arp) == "machine" && !util::is_admin() {
        // Without admin rights a full-machine installer fails (error 740) or, when silent, cannot
        // ask for permission. winget raises the Windows permission prompt itself.
        return Err(tr!("全机安装的软件需要管理员权限"));
    }
    let pc_match = inst.product_codes.iter().any(|c| c.eq_ignore_ascii_case(&arp.key_name));
    if !pc_match {
        // A download of the other kind (MSI or not) would install side by side instead of upgrading.
        let arp_msi = arp.msi;
        let inst_msi = matches!(base_type, "msi" | "wix");
        if arp_msi != inst_msi {
            let t = if inst.itype.is_empty() { tr!("未知") } else { inst.itype.clone() };
            return Err(tr!("下载到的安装包类型（{t}）和已装的不一致", t));
        }
    }
    if inst.scope.is_empty() {
        if !pc_match {
            return Err(tr!("无法确认安装范围（用户/全机）"));
        }
    } else if inst.scope != install_scope(arp) {
        return Err(tr!("下载到的是 {new} 版，已装的是 {old} 版", new = inst.scope, old = install_scope(arp)));
    }
    if install_scope(arp) == "machine" && !pc_match {
        let inst_x86 = inst.arch == "x86";
        if app_is_x86(arp) != Some(inst_x86) {
            return Err(tr!("位数（32/64 位）可能不一致"));
        }
    }
    Ok(())
}

fn reboot_code(code: i64, inst: &InstallerInfo) -> bool {
    code == 3010 || code == 1641 || inst.reboot_codes.contains(&code)
}

fn msi_code_text(code: i64) -> Option<String> {
    Some(match code {
        1602 | 1223 => tr!("安装被取消"),
        1603 => tr!("安装过程中出现严重错误"),
        1618 => tr!("另一个安装正在进行，请稍后再试"),
        1638 => tr!("已经装了这个产品的另一个版本"),
        1625 => tr!("被系统策略阻止"),
        _ => return None,
    })
}

/// What one install attempt ended with.
struct InstallRun {
    ok: bool,
    reboot: bool,
    message: String,
    /// We stopped waiting; the installer (or one it started) may still be running.
    timed_out: bool,
}

impl InstallRun {
    fn done(ok: bool, reboot: bool, message: impl Into<String>) -> Self {
        InstallRun { ok, reboot, message: message.into(), timed_out: false }
    }
    fn timeout() -> Self {
        InstallRun { ok: false, reboot: false, message: crate::i18n::t(TIMEOUT_MSG), timed_out: true }
    }
}

const TIMEOUT_MSG: &str = tk!("安装超时：1 小时还没装完，机灵不再等它了。安装程序可能还在后台运行，也可能已经被结束，这个软件可能没装好。请重启电脑后重新扫描");

/// Run the installer we downloaded and checked.
fn run_installer(inst: &InstallerInfo, log_dir: &Path) -> InstallRun {
    let file = inst.file.to_string_lossy().to_string();
    let base_type = inst.itype.split(':').next().unwrap_or("").to_string();
    let real_type = inst.itype.split(':').nth(1).unwrap_or(&base_type).to_string();
    let log_file = log_dir.join("installer.log").to_string_lossy().to_string();
    let mut cmd = if matches!(base_type.as_str(), "msi" | "wix") { child_cmd("msiexec.exe") } else { child_cmd(&inst.file) };
    cmd.raw_arg(installer_args(inst, &file, &base_type, &real_type, &log_file));
    // NSIS and Inno unpack their plug-in DLLs into %TEMP% and load them: the user's %TEMP% is
    // writable by every normal-rights program, so the elevated installer gets a short TEMP of its
    // own in the admin-only %ProgramData%\RigWise (see `installer_temp` for why short)
    let temp = util::installer_temp(&log_dir.join("tmp"));
    if temp.is_dir() {
        cmd.env("TEMP", &temp).env("TMP", &temp);
    }
    let o = util::run_cmd(cmd, INSTALL_TIMEOUT);
    // after a timeout the installer may still be using it (`installer_temp` sweeps it later)
    if !matches!(&o, Ok(o) if o.timed_out) {
        let _ = fs::remove_dir_all(&temp);
    }
    let o = match o {
        Ok(o) => o,
        Err(e) => return InstallRun::done(false, false, e),
    };
    if o.timed_out {
        return InstallRun::timeout();
    }
    let code = o.code.unwrap_or(-1) as i64;
    if code == 0 || inst.success_codes.contains(&code) {
        InstallRun::done(true, false, tr!("安装程序已完成"))
    } else if reboot_code(code, inst) {
        InstallRun::done(true, true, tr!("安装完成，需要重启电脑"))
    } else {
        let txt = msi_code_text(code).unwrap_or_else(|| tr!("安装程序返回错误代码 {code}", code));
        InstallRun::done(false, false, txt)
    }
}

/// The installer's command line for an update, as winget builds it: the silent switches (ours when
/// the manifest has none), then the manifest's Custom and Upgrade switches.
fn installer_args(inst: &InstallerInfo, file: &str, base_type: &str, real_type: &str, log_file: &str) -> String {
    let msi = matches!(base_type, "msi" | "wix");
    let default_sw = match (msi, real_type) {
        (true, _) => "/quiet /norestart".to_string(),
        (_, "inno") => format!("/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=\"{log_file}\""),
        (_, "nullsoft") => "/S".to_string(),
        (_, "burn") => "/quiet /norestart".to_string(),
        _ => String::new(),
    };
    let sw = if inst.silent.is_empty() { default_sw } else { inst.silent.clone() };
    let mut parts = vec![];
    if msi {
        parts.push(format!("/i \"{file}\""));
    }
    parts.extend([sw, inst.custom.clone(), inst.upgrade.clone()].into_iter().filter(|p| !p.trim().is_empty()));
    if msi {
        parts.push(format!("/l*v \"{log_file}\""));
    }
    parts.iter().map(|p| p.trim()).collect::<Vec<_>>().join(" ")
}

/// "Installer failed with exit code: 5" → 5. winget before 1.30 knows no --output-locale and says it
/// in the Windows display language ("安装程序失败，退出代码为: 5"): then the last line that ends in a
/// colon and a whole number.
fn installer_exit_code(out: &str) -> Option<i64> {
    let lines = clean_lines(out);
    let english = lines.iter().rev().find_map(|l| {
        let i = l.find("exit code")?;
        l[i + "exit code".len()..].trim_start_matches([':', ' ']).split_whitespace().next()?.parse().ok()
    });
    english.or_else(|| {
        lines.iter().rev().find_map(|l| {
            let i = l.rfind([':', '：'])?; // i18n-ignore
            // a space after a plain colon: "12:30" is no exit code
            let v = &l[i..];
            if !v.starts_with('：') && !v.starts_with(": ") { // i18n-ignore
                return None;
            }
            v.trim_start_matches([':', '：']).trim().parse().ok() // i18n-ignore
        })
    })
}

/// winget reports an HTTP error of the download server as 0x8019xxxx with the status in the low
/// bits (HTTP_E_STATUS_*: 0x80190193 = 403). Seen 2026-12-16 on the AERO 15: Intel's download
/// mirror answered winget's download of Intel XTU 7.14.2.69 with 403, and all the user got was
/// "winget error 0x80190193: 0x80190193 : Forbidden (403)".
fn http_status(code: u32) -> Option<u32> {
    Some(code & 0xFFFF).filter(|s| code & 0xFFFF_0000 == 0x8019_0000 && (100..600).contains(s))
}

/// APPINSTALLER_CLI_ERROR_ADMIN_CONTEXT_ACTION_PROHIBITED: winget won't change a package installed
/// for the current user from an administrator context (GitHub CLI and uv, portable zips, on the
/// 8700G 2026-12-17). The update then runs winget again with the user's normal rights.
const ADMIN_CONTEXT_PROHIBITED: u32 = 0x8A15007D;
/// APPINSTALLER_CLI_ERROR_INSTALLER_HASH_MISMATCH
const HASH_MISMATCH: u32 = 0x8A150011;

/// What to say when winget refused a download whose hash didn't match its manifest: often the
/// maker put a new version at an address without a version number (trust::hash_mismatch).
fn hash_mismatch_text(id: &str, version: &str) -> String {
    match trust::hash_mismatch(id, version) {
        trust::HashMismatch::Replaced(t) => {
            let date = t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string();
            tr!("没有安装：厂商在 {date} 换掉了官方下载地址上的文件，winget 记录的还是原来那个文件的校验值，所以对不上。这个下载地址不带版本号，多半是厂商在原地放上了新版本，不像被篡改；不过机灵只装和 winget 官方记录一致的文件。等 winget 更新记录后再试（一般要几天），或者去厂商官网下载", date)
        }
        trust::HashMismatch::Unversioned => tr!("没有安装：下载的文件和 winget 官方记录的校验值对不上。这个软件的下载地址不带版本号，厂商在原地换上新版本后，winget 的记录要过几天才跟得上，多半是这种情况；不过机灵只装和官方记录一致的文件。过几天再试，或者去厂商官网下载"),
        trust::HashMismatch::Rejected => tr!("没有安装：厂商的下载服务器拒绝了自动下载，给 winget 的是一个拒绝访问的网页而不是安装包，所以校验值对不上。这个软件没法通过 winget 安装或更新，请去厂商官网下载"),
        trust::HashMismatch::Unknown => tr!("下载失败：{e}", e = winget_error_text(HASH_MISMATCH, "", id)),
    }
}

/// `hash_mismatch_text`, plus, for a program that brings its own updater, that opening it gets the
/// new version without winget: WeMod (Squirrel), whose maker replaced the file at the unversioned
/// address on 2026-12-17 while winget's manifest still had the old file's hash (BD790i, 2026-12-18).
fn hash_mismatch_for(u: &AppUpdate, arp: Option<&InstalledApp>) -> String {
    let text = hash_mismatch_text(&u.id, &u.available);
    match arp.filter(|a| a.squirrel) {
        Some(a) => {
            let name = a.name.strip_suffix(&format!(" {}", a.version)).unwrap_or(&a.name);
            tr!("{text}。{name} 带着自己的更新程序：打开 {name}，它会自己下载新版本，关掉再打开一次就换上了，不用等 winget", text, name)
        }
        None => text,
    }
}

/// `id` is the package (may be empty), so a message can name the exact command.
/// An MSIX update Windows refused because a newer version of the same package is already on the PC:
/// (package name, that version). ChatGPT's own updater had put 26.1212.5555.0 there (not yet in use,
/// so winget still saw 26.1212.2500.0 and offered 26.1212.4238.0); winget then only reports
/// 0x80070002 "file not found", with or without admin rights (13900KS, 2026-12-17). Windows' AppX
/// deployment log has it as event 735, whose fields don't depend on the display language.
fn msix_newer_present(version: &str, within: Duration) -> Option<(String, String)> {
    let q = format!("/q:*[System[EventID=735 and TimeCreated[timediff(@SystemTime) <= {}]]]", within.as_millis());
    let out = util::run("wevtutil", &["qe", "Microsoft-Windows-AppXDeploymentServer/Operational", &q, "/f:xml", "/rd:true", "/c:20"], Duration::from_secs(20)).ok()?;
    if !out.ok() {
        return None;
    }
    msix_newer_in(&out.stdout, version)
}

/// Event 735 records as wevtutil prints them: the first whose refused version is `version`, apart
/// from trailing zeros: AppX writes four parts, winget often three (App Installer 1.29.380 against
/// "1.29.380.0", 9800X3D, 2026-12-21, so the result said only "0x80070002 file not found").
fn msix_newer_in(xml: &str, version: &str) -> Option<(String, String)> {
    let field = |ev: &str, name: &str| -> Option<String> {
        let start = [format!("<Data Name='{name}'>"), format!("<Data Name=\"{name}\">")].into_iter().find_map(|k| ev.find(&k).map(|i| i + k.len()))?;
        let len = ev[start..].find("</Data>")?;
        Some(ev[start..start + len].trim().to_string())
    };
    xml.split("</Event>").find_map(|ev| {
        if !same_version(&field(ev, "PackageVersion")?, version) {
            return None;
        }
        Some((field(ev, "PackageName")?, field(ev, "PackageVersion2")?))
    })
}

/// The WinINet error of a download that never reached the server, as winget's code or in its
/// output: 0x80072EE7 the host name doesn't resolve, 0x80072EFD / 0x80072EFE no connection or a
/// dropped one, 0x80072EE2 a timeout. On the 9800X3D (2026-12-21) OpenAL's download got
/// "0x80072EE7 : The server name or address could not be resolved" and Windows Terminal's
/// (its UI.Xaml dependency from GitHub) 0x8A150068 with "0x80072efd : A connection with the
/// server could not be established", shown as winget's raw English line.
fn net_error(code: u32, out: &str) -> Option<u32> {
    const NET: [u32; 4] = [0x80072EE7, 0x80072EFD, 0x80072EFE, 0x80072EE2];
    if NET.contains(&code) {
        return Some(code);
    }
    let low = out.to_ascii_lowercase();
    NET.into_iter().find(|c| low.contains(&format!("0x{c:08x}")))
}

fn winget_error_text(code: u32, out: &str, id: &str) -> String {
    if let Some(net) = net_error(code, out) {
        let code = format!("0x{net:08X}");
        return if net == 0x80072EE7 {
            tr!("连不上安装包所在的网站：这台电脑解析不了它的域名（{code}）。可能是那个网站已经停用了，也可能是这台电脑的网络或 DNS 访问不了它。过一会儿再试，或者到厂商官网下载", code)
        } else {
            tr!("连不上安装包所在的服务器（{code}）。常见原因是这台电脑的网络或代理访问不了那个下载地址（比如 GitHub），或者网络临时断了。检查网络或代理后再试，或者到厂商官网下载", code)
        };
    }
    if let Some(status) = http_status(code) {
        return match status {
            401 | 403 => tr!("软件厂商的下载服务器拒绝了这次下载（HTTP {status}）。winget 清单里的官方下载地址暂时下载不了，问题在厂商那边：过一段时间再试，或者到厂商官网下载", status),
            404 | 410 => tr!("软件厂商的下载地址已经失效（HTTP {status}）。等 winget 清单更新后再试，或者到厂商官网下载", status),
            _ => tr!("软件厂商的下载服务器出错了（HTTP {status}），请过一段时间再试", status),
        };
    }
    if code == WINGET_DATA_CORRUPT {
        return tr!("winget 说它的软件源数据坏了或者被改过（0x8A15003F）。常见于死机或断电之后，winget 的缓存里留下了坏文件；机灵已经清理过一遍还是不行。可以以管理员身份打开命令行，运行 winget source reset --force，然后再试");
    }
    if code == 0x8A150030 && out.contains("1605") {
        return tr!("winget 要先卸载旧版本，可是 Windows Installer 说旧版本没有安装（1605）：旧版本在 Windows Installer 里的登记已经不完整了，常见于注册表清理工具删过 Installer 下的项。可以到软件官网下载新版本直接安装");
    }
    if code == ADMIN_CONTEXT_PROHIBITED && !id.is_empty() {
        return tr!("这个软件是按“仅当前用户”装的，winget 不允许以管理员身份更新它。请在普通的命令行窗口（不是管理员）里运行 winget upgrade --id {id} -e 更新它", id);
    }
    if winget_never_ran(Some(code), out, Duration::ZERO) {
        return tr!("winget 刚启动就退出了（0x8A150001，没有任何输出），机灵已经重新运行过一次，还是这样。多半是另一个 winget 正好同时启动，稍等一下再试");
    }
    if code == 0x8A150006 {
        // Seen 2026-12-12: Git's installer refused because Git Bash processes were running, and
        // all the user got was the raw code. The reason itself is only in the installer's own log.
        return match installer_exit_code(out) {
            Some(c) => tr!("安装程序自己报错退出了（安装程序退出码 {c}）。最常见的原因是这个软件或它带的组件正在运行、文件被占用：关掉它（包括相关的命令行窗口）后再试一次", c),
            None => tr!("安装程序自己报错退出了。最常见的原因是这个软件或它带的组件正在运行、文件被占用：关掉它（包括相关的命令行窗口）后再试一次"),
        };
    }
    let t = match code {
        0x8A150008 => tk!("下载失败，请检查网络后再试"),
        0x8A150010 => tk!("没有适合这台电脑的安装包"),
        0x8A150101 | 0x8A150103 | 0x8A150111 => tk!("软件正在运行，请先关掉它再试"),
        0x8A150102 => tk!("另一个安装正在进行，请稍后再试"),
        0x8A150104 => tk!("缺少依赖组件"),
        0x8A150105 => tk!("磁盘空间不足"),
        0x8A150107 => tk!("需要联网"),
        0x8A15010A => tk!("需要先重启电脑再安装"),
        0x8A15010C => tk!("安装被取消"),
        0x8A15010E => tk!("已经装了更高的版本"),
        0x8A15010F => tk!("被系统策略阻止"),
        0x8A150113 => tk!("这台电脑不支持这个版本"),
        0x8A150114 => tk!("这个软件不支持直接升级"),
        UPDATE_NOT_APPLICABLE => tk!("没有找到适用的更新（可能已经是最新）"),
        ADMIN_CONTEXT_PROHIBITED => tk!("这个软件是按“仅当前用户”装的，winget 不允许以管理员身份更新它。请在普通的命令行窗口（不是管理员）里运行 winget upgrade 更新它"),
        HASH_MISMATCH => tk!("下载的文件哈希和官方清单不一致，已拒绝安装"),
        _ => "",
    };
    if !t.is_empty() {
        return crate::i18n::t(t);
    }
    let last = clean_lines(out)
        .into_iter()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    if last.trim().is_empty() {
        return tr!("winget 错误 0x{code}", code = format!("{code:08X}"));
    }
    tr!("winget 错误 0x{code}：{last}", code = format!("{code:08X}"), last = last.trim())
}

/// (name, version, available) of every installed copy of `id`, as winget sees them. Some
/// packages install each major version next to the old one (MariaDB 12.3 and 13.1 both stay),
/// so there can be several.
fn version_now(id: &str, source: &str) -> Vec<(String, String, String)> {
    let Ok(o) = winget(&["list", "--id", id, "-e", "--source", source], Duration::from_secs(180)) else { return Vec::new() };
    parse_tables(&o.stdout)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .filter(|r| r.get("Id").map(|x| x.eq_ignore_ascii_case(id)).unwrap_or(false))
        .map(|r| {
            let f = |k: &str| r.get(k).cloned().unwrap_or_default();
            (f("Name"), f("Version"), f("Available"))
        })
        .collect()
}

/// `version_now` right after an install. While Windows swaps winget's own package, winget doesn't answer
/// or still gives the old version: App Installer 1.30.320 ended as "not confirmed" a fifth of a second
/// before Windows had finished (Colorful X870E bench, 2027-01-01), so it is asked for up to half a minute.
/// Any other program is asked again only when there is no row at all.
fn version_after(u: &AppUpdate) -> Vec<(String, String, String)> {
    let own = u.id.eq_ignore_ascii_case("Microsoft.AppInstaller");
    let there = |c: &[(String, String, String)]| if own { c.iter().any(|(_, v, _)| same_version(v, &u.available)) } else { !c.is_empty() };
    ask_until(|| version_now(&u.id, &u.source), there, if own { 10 } else { 2 }, Duration::from_secs(3))
}

/// The last answer: the first that is `good`, or the one after `more` further tries.
fn ask_until<T>(mut ask: impl FnMut() -> Vec<T>, good: impl Fn(&[T]) -> bool, more: u32, pause: Duration) -> Vec<T> {
    let mut a = ask();
    for _ in 0..more {
        if good(&a) {
            break;
        }
        std::thread::sleep(pause);
        a = ask();
    }
    a
}

/// Which of winget's rows for the package says whether the update landed: the new version if it
/// is there, else the copy that was updated (still on the old version), else the first. Another
/// entry of the same package (an old version's leftover record, Blender 5.2.1 next to 5.2.2 and
/// 5.3.0 on the 9700X workstation) must not decide it: listed first, it made a finished update
/// look as if it hadn't happened.
fn judged_copy<'a>(copies: &'a [(String, String, String)], installed: &str, available: &str) -> Option<&'a (String, String, String)> {
    let is = |v: &str, want: &str| v == want || same_version(v, want);
    copies
        .iter()
        .find(|c| is(&c.1, available))
        .or_else(|| copies.iter().find(|c| is(&c.1, installed)))
        .or_else(|| copies.first())
}

/// winget's "< 3.15.2" / "> 2.0": the installed version isn't in any manifest, so winget only
/// says where it falls. The Windows "Apps" list has the real number (3.14.10150.0).
fn winget_range(v: &str) -> bool {
    v.starts_with('<') || v.starts_with('>')
}

/// The old version as the user can find it in Windows "Apps".
fn shown_old_version(u: &AppUpdate, arp: Option<&InstalledApp>) -> String {
    match arp {
        Some(a) if winget_range(&u.installed) && !a.version.is_empty() => a.version.clone(),
        _ => u.installed.clone(),
    }
}

/// Is `%TEMP%\WinGet\<name>` this package's download folder ("<id>" or "<id>.<version>")?
/// A bare prefix match would also hit other packages: "Microsoft.Edge" vs.
/// "Microsoft.EdgeWebView2Runtime" or "Microsoft.Edge.Dev".
fn is_temp_dir_of(name: &str, id: &str) -> bool {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    if name == id {
        return true;
    }
    let Some(rest) = name.strip_prefix(&id) else { return false };
    let mut ch = rest.chars();
    matches!(ch.next(), Some('.') | Some('_')) && ch.next().is_some_and(|c| c.is_ascii_digit())
}

fn remove_winget_temp(id: &str) {
    let d = PathBuf::from(util::env("TEMP")).join("WinGet");
    if let Ok(rd) = fs::read_dir(&d) {
        for e in rd.flatten() {
            if is_temp_dir_of(&e.file_name().to_string_lossy(), id) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}

// ------------------------------------------------------------------ installers that hand off or restart

/// Visual Studio installers (bootstrappers such as vs_BuildTools.exe). With only `--quiet` the
/// bootstrapper starts the real installer and exits at once, and that installer restarts Windows
/// by itself when a file is in use. Seen 2026-12-12: winget's VS Build Tools update was reported
/// done after 4 s and the PC rebooted two minutes later. `--wait` keeps the bootstrapper until the
/// install is finished; `--norestart` turns the restart into exit code 3010.
fn is_vs_installer(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.starts_with("microsoft.visualstudio.") && ["buildtools", "community", "professional", "enterprise"].iter().any(|e| id.contains(e))
}

/// `--wait --norestart`, minus what the manifest's own switches already pass.
fn vs_args(already: &str) -> String {
    let have: Vec<String> = already.split_whitespace().map(|a| a.to_ascii_lowercase()).collect();
    ["--wait", "--norestart"].iter().filter(|a| !have.iter().any(|h| h == *a)).copied().collect::<Vec<_>>().join(" ")
}

/// An installer process, as opposed to the program an installer starts when it is done.
fn installer_like(name: &str, path: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let p = path.to_ascii_lowercase();
    // msiexec, Inno Setup's is-XXXXX.tmp, Visual Studio's vs_*.exe
    if n == "msiexec.exe" || n.ends_with(".tmp") || n.starts_with("vs_") {
        return true;
    }
    if p.is_empty() {
        return ["setup", "install", "unins"].iter().any(|k| n.contains(k));
    }
    [r"\temp\", r"\package cache\", r"\rigwise\downloads\", r"\microsoft visual studio\installer\"].iter().any(|k| p.contains(k))
}

/// Add to `tree` (pid → creation time) every process started after `t0` by a process already in
/// it. Repeats until nothing new turns up, because a child can come before its parent in the list.
/// The creation-time check keeps a reused pid from pulling in an unrelated process.
fn grow_tree(tree: &mut HashMap<u32, u64>, procs: &[(u32, u32, u64)], t0: u64) {
    loop {
        let mut added = false;
        for &(pid, parent, created) in procs {
            if created < t0 || tree.get(&pid) == Some(&created) {
                continue;
            }
            if tree.get(&parent).is_some_and(|&pc| pc <= created) {
                tree.insert(pid, created);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
}

fn filetime_now() -> u64 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Follows every process an install starts. "The installer exited" is not "the install is done":
/// some installers hand off to another process and exit.
struct InstallWatch {
    stop: Arc<AtomicBool>,
    running: Arc<Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InstallWatch {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::new(Mutex::new(Vec::new()));
        let (st, run) = (stop.clone(), running.clone());
        let t0 = filetime_now().saturating_sub(10_000_000); // 1 s of slack
        let thread = std::thread::spawn(move || {
            let me = std::process::id();
            let mut tree = HashMap::from([(me, 0u64)]);
            let mut tracker = crate::procs::Tracker::new();
            while !st.load(Ordering::Relaxed) {
                let ps = tracker.sample();
                let ids: Vec<(u32, u32, u64)> = ps.iter().map(|p| (p.pid, p.parent, p.created)).collect();
                grow_tree(&mut tree, &ids, t0);
                let live: Vec<String> = ps
                    .iter()
                    .filter(|p| p.pid != me && tree.get(&p.pid) == Some(&p.created) && installer_like(&p.name, &p.path))
                    .map(|p| p.name.clone())
                    .collect();
                if let Ok(mut r) = run.lock() {
                    *r = live;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        InstallWatch { stop, running, thread: Some(thread) }
    }

    /// Wait until no installer process started by this install is left, at most until `deadline`.
    /// Returns the names still running when time ran out (empty = all done).
    fn wait(&self, deadline: Instant, mut on_wait: impl FnMut(&[String])) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(1000)); // a few fresh samples after the installer exited
        let mut told = false;
        loop {
            let live = self.running.lock().map(|r| r.clone()).unwrap_or_default();
            if live.is_empty() || Instant::now() >= deadline {
                return live;
            }
            if !told {
                on_wait(&live);
                told = true;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

impl Drop for InstallWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What `prepare` leaves for `install`: the downloaded and checked installer, or the final result
/// when there is nothing to install (held, refused, failed or stopped).
pub struct Prepared {
    res: ItemResult,
    work: PathBuf,
    direct: Option<InstallerInfo>,
    manifest_switches: String,
    msix_family: String,
    signed_by: Option<String>,
    /// the download's installer type when the installed copy came from the other kind (MSI vs. not)
    kind_change: Option<String>,
    /// the download's address carries no version number (Google's tagged installer, an "/latest" link)
    unversioned: bool,
    /// Office as it was before the update, when `direct` runs with its configuration (office.rs)
    office: Option<Office>,
    /// `every_user_switch`, for when winget installs; `direct` has it among its own switches
    every_user: Option<&'static str>,
    /// the product codes of the download's manifest
    product_codes: Vec<String>,
    finished: bool,
}

impl Prepared {
    /// `res` is final; the download isn't needed any more.
    fn done(res: ItemResult, work: PathBuf) -> Self {
        let _ = fs::remove_dir_all(&work);
        Prepared { res, work, direct: None, manifest_switches: String::new(), msix_family: String::new(), signed_by: None, kind_change: None, unversioned: false, office: None, every_user: None, product_codes: vec![], finished: true }
    }

    /// The user stopped it: delete what was downloaded, also winget's half-done file.
    fn stopped(res: ItemResult, work: PathBuf, rep: &Reporter) -> Self {
        let res = stopped_result(res, rep);
        remove_winget_temp(&res.id);
        Prepared::done(res, work)
    }

    /// Not installed after all (the batch stopped after a timeout): delete the download.
    pub fn discard(self) {
        let _ = fs::remove_dir_all(&self.work);
        if !self.finished {
            remove_winget_temp(&self.res.id);
        }
    }
}

pub(crate) fn stopped_result(mut res: ItemResult, rep: &Reporter) -> ItemResult {
    res.ok = false;
    res.verified = false;
    res.cancelled = true;
    res.action = None;
    res.message = tr!("已停止，没有安装");
    log(&tr!("{id}：{message}", id = res.id, message = res.message));
    rep.send(&res.id, "cancelled", &res.message);
    res
}

// ------------------------------------------------------------------ stopping an update (停止)

/// The updates the user stopped, and the ones whose installer has started: those can't be stopped
/// any more (an installer cut off half-way can leave the program broken).
#[derive(Default)]
struct Stops {
    stop: std::collections::HashSet<String>,
    installing: std::collections::HashSet<String>,
}

static STOPS: std::sync::LazyLock<Mutex<Stops>> = std::sync::LazyLock::new(Default::default);

fn stops() -> std::sync::MutexGuard<'static, Stops> {
    STOPS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The user's 停止 for `id`'s update. False when its installer is already running.
pub fn request_stop(id: &str) -> bool {
    let mut s = stops();
    if s.installing.contains(id) {
        return false;
    }
    s.stop.insert(id.to_string());
    true
}

fn stop_requested(id: &str) -> bool {
    stops().stop.contains(id)
}

/// Mark `id` as installing (no 停止 from now on); false when the user stopped it first.
pub fn begin_install(id: &str) -> bool {
    let mut s = stops();
    if s.stop.contains(id) {
        return false;
    }
    s.installing.insert(id.to_string());
    true
}

/// Forget a batch's stop requests (at its start and end).
pub fn clear_stops(ids: &[String]) {
    let mut s = stops();
    for id in ids {
        s.stop.remove(id);
        s.installing.remove(id);
    }
}

/// `winget download` in a pseudo console: winget draws its progress bar ("12.0 MB / 63.4 MB") only
/// there (conpty.rs). Each change goes to the window, at most about twice a second. `stop` ends
/// winget (and the download) at once.
fn winget_download(args: &[String], item: &str, rep: &Reporter, stop: &dyn Fn() -> bool) -> Result<util::CmdOut, String> {
    let refs: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    let full = winget_base(&refs);
    let mut tail = String::new();
    // winget may first refresh its own source with a progress bar of its own: count from the
    // "Downloading <installer URL>" line on (told by the address in another display language)
    let mut installer = false;
    let mut last: Option<(u64, u64)> = None;
    let mut last_pct = -100.0f64;
    let mut sent = Instant::now();
    let mut on_text = |piece: &str| {
        tail.push_str(piece);
        if tail.len() > 4096 {
            let mut cut = tail.len() - 1024;
            while !tail.is_char_boundary(cut) {
                cut += 1;
            }
            tail.drain(..cut);
        }
        if !installer {
            match tail.rfind("Downloading ").or_else(|| tail.rfind("https://")).or_else(|| tail.rfind("http://")) { // i18n-ignore
                Some(i) => {
                    tail.drain(..i);
                    installer = true;
                }
                None => return,
            }
        }
        let Some((done, all)) = conpty::parse_progress(&tail) else { return };
        let pct = done as f64 * 100.0 / all as f64;
        if last == Some((done, all)) || (pct - last_pct < 1.0 && sent.elapsed() < Duration::from_millis(500) && done < all) {
            return;
        }
        rep.progress(item, "download", &tr!("正在下载：{done} / {all}", done = util::fmt_size(done), all = util::fmt_size(all)), Some(pct));
        last = Some((done, all));
        last_pct = pct;
        sent = Instant::now();
    };
    let mut cleared = false;
    let mut again = false;
    let exe = crate::winget_exe::program()?.to_string_lossy().to_string();
    loop {
        winget_start_gap();
        let started = Instant::now();
        match conpty::run(&exe, &full, WINGET_TIMEOUT, &mut on_text, stop) {
            Ok(o) => {
                let out = util::CmdOut { code: o.code, stdout: o.text, stderr: String::new(), timed_out: o.timed_out };
                // started in the same millisecond as another winget, as in `winget()`: once
                if !again && !out.timed_out && winget_never_ran(out.code_u32(), &out.stdout, started.elapsed()) {
                    again = true;
                    log_winget_never_ran();
                    std::thread::sleep(Duration::from_millis(300));
                    continue;
                }
                // a zero-filled manifest in winget's cache, as in `winget()`: once
                if !cleared && !out.timed_out && out.code_u32() == Some(WINGET_DATA_CORRUPT) {
                    cleared = true;
                    let n = clear_zeroed_winget_cache();
                    if n > 0 {
                        log(&tr!("winget 的下载缓存里有 {n} 个文件只剩零字节（多半是死机或断电时正在写），已删掉，再试一次", n));
                        continue;
                    }
                }
                return Ok(out);
            }
            // no pseudo console (Windows 10 before 1809): without progress
            Err(e) => {
                log(&tr!("{id}：没能在伪控制台里运行 winget（{e}），改用普通方式，不显示下载进度", id = item, e));
                return winget(&refs, WINGET_TIMEOUT);
            }
        }
    }
}

/// Update one package: `prepare`, then `install` (the window's batches run the two overlapped,
/// lib.rs `update_apps`). The bool is true when the rest of the batch must not run: the installer
/// timed out and may still be running, so the next one would only fail with "another installation
/// is running" (1618).
#[cfg(test)]
pub fn update_one(u: &AppUpdate, arp: Option<&InstalledApp>, s: &Settings, rep: &Reporter) -> (ItemResult, bool) {
    let p = prepare(u, arp, s, rep, &|| false);
    install(u, arp, s, rep, p, &[])
}

/// Steps 3–5: install what `prepare` left, confirm the new version, delete the installer. The bool
/// is true when the rest of the batch must not run (see `update_one`).
/// `close`: the exe names of the installed version's programs that the user agreed to close
/// (关闭并更新, or 关闭这些程序并重试, whose download may have given them time to come back); they
/// are closed right before the installer starts (`close_running`).
pub fn install(u: &AppUpdate, arp: Option<&InstalledApp>, s: &Settings, rep: &Reporter, p: Prepared, close: &[String]) -> (ItemResult, bool) {
    let mut stop_batch = false;
    let mut r = if p.finished {
        p.res
    } else if !begin_install(&u.id) {
        let Prepared { res, work, .. } = p;
        Prepared::stopped(res, work, rep).res
    } else {
        let (machine, user) = in_use_dirs(u, arp);
        let before = crate::blockers::own_programs(&machine, &user);
        let was_open = crate::blockers::take_closed_for_retry(&u.id);
        let autostart = crate::startup::snapshot();
        // the retry: the installer has just refused because of the programs the user was shown
        let loaders = was_open || refuses_loaded(&u.id);
        let stopped = if close.is_empty() { vec![] } else { close_running(u, arp, &p.msix_family, close, loaders, rep) };
        let mut r = install_inner(u, arp, s, rep, p, &mut stop_batch);
        r.checks.splice(0..0, stopped);
        if r.ok && r.blockers.is_empty() && !was_open {
            r.opened = crate::blockers::opened_since(&u.id, &before, &machine, &user);
            if !r.opened.is_empty() {
                let apps = r.opened.iter().map(|b| format!("{} / {}", b.label, b.exe)).collect::<Vec<_>>().join(", ");
                log(&tr!("{id}：更新前没开，装完后开着：{apps}", id = u.id, apps));
            }
        }
        // after a timeout the installer may still be at work
        if !stop_batch {
            note_autostart(&mut r, &autostart);
        }
        r
    };
    // services blockers.rs stopped for this retry run again, whatever the outcome
    r.checks.extend(crate::blockers::restart_services(&u.id));
    let closed = crate::blockers::left_closed(&u.id);
    if !closed.is_empty() {
        r.checks.push(tr!("⚠ 占着它文件的别的软件也关掉了：{names}。机灵不会自动重新打开，要用的时候请自己打开", names = crate::blockers::folded(closed)));
    }
    (r, stop_batch)
}

/// The installed version's programs that are running now: an installer closes them without
/// asking (Windows Installer's Restart Manager does in silent mode: Node.js 26.15.1 ended every
/// node.exe on the 13900KS, 2026-12-17), so the window names them before an update starts. Remembers
/// which other programs are among them (blockers::note_shown).
pub fn running_programs(u: &AppUpdate, arp: Option<&InstalledApp>) -> Vec<crate::blockers::Blocker> {
    let (machine, user) = in_use_dirs(u, arp);
    let found = crate::blockers::search(&machine, &user, &[]);
    crate::blockers::note_shown(&u.id, &found);
    found
}

/// Startup items the update switched on, for the result and the log.
fn note_autostart(r: &mut ItemResult, before: &crate::startup::Scan) {
    let after = crate::startup::snapshot_after(before, crate::startup::snapshot);
    r.startup = crate::startup::switched_on(before, &after);
    if !r.startup.is_empty() {
        let list = r.startup.iter().map(|s| format!("{} ({}{})", s.name, s.id, if s.again { ", was off" } else { "" })).collect::<Vec<_>>().join(", ");
        log(&tr!("{id}：更新后开机启动打开了：{list}", id = r.id, list));
    }
}

/// The installed version's own programs and services, closed right before its installer starts,
/// once the user agreed to it: windows are asked to close, services stopped through the service
/// manager, and what still runs after ten seconds is ended (blockers::close). Before 2026-12-23
/// programs with windows were left to the installer, and one that doesn't close them (HWiNFO's, exit
/// code 5, on the 7700X and the 13900KS) failed at the first try although the user had said yes. A
/// program that only loaded one of the app's files is somebody else's: it is named beforehand,
/// because Windows Installer may close it, but ended here only with `loaders`: when the installer
/// can't do with it (`refuses_loaded`) or has just failed because of it. Until 0.11.6 it was never
/// ended here, so OBS Studio failed at every first try although the user had said yes, and again at
/// the retry when the program had come back while the installer was downloaded (Ollama's server on
/// the 7950X3D, 2027-01-01). Never ended is a program the dialog didn't name (`named`): a game
/// started from Steam's folder while other apps were downloading.
///
/// The services too: an installer that removes its service itself may race the service's process.
/// NZXT CAM 4.75.4's uninstaller, which the 4.76.9 installer runs first, deletes CAMService with
/// `service.exe uninstall` and then moves the program folder away while the service's process is
/// still ending; that fails (exit code 2), and every retry then stops at `service.exe uninstall`,
/// which fails for the service that is now gone (BD790i, 2026-12-18). `install` starts the stopped
/// services again afterwards, unless the new version's installer already did or removed them
/// (blockers::restart_services). Check lines for the result.
fn close_running(u: &AppUpdate, arp: Option<&InstalledApp>, msix_family: &str, named: &[String], loaders: bool, rep: &Reporter) -> Vec<String> {
    let own = agreed(find_blockers(u, arp, msix_family), named, |b| loaders && crate::blockers::was_shown(&u.id, b));
    if own.is_empty() {
        return vec![];
    }
    rep.send(&u.id, "install", &tr!("正在关闭它正在运行的程序（{names}），关好再安装…", names = crate::blockers::folded(own.iter().map(crate::blockers::shown))));
    let r = crate::blockers::close(&u.id, &own);
    let mut out = vec![];
    if !r.closed.is_empty() {
        out.push(tr!("✔ 安装前已关闭：{names}", names = crate::blockers::folded(r.closed)));
    }
    out.extend(r.failed.iter().map(|f| tr!("⚠ 安装前没能关闭：{why}", why = f)));
    out
}

/// The app's own programs among those the user was asked about, by exe name, because the dialog shows
/// a window's title, which changes; of the others, which only loaded one of its files, those `other`
/// says yes to.
fn agreed(running: Vec<crate::blockers::Blocker>, named: &[String], other: impl Fn(&crate::blockers::Blocker) -> bool) -> Vec<crate::blockers::Blocker> {
    running.into_iter().filter(|b| named.iter().any(|n| n.eq_ignore_ascii_case(&b.exe)) && (b.own() || other(b))).collect()
}

/// An app package (MSIX) whose new version is on the PC already: Windows switches to it once nothing
/// of the old version runs any more. What 关闭这些程序并重试 needs to have it switch right away.
#[derive(Clone)]
struct Waiting {
    id: String,
    name: String,
    family: String,
    version: String,
    /// whose installer it was, remembered (trust.rs) once the new version is really in use
    signer: Option<String>,
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(Vec::new());

fn waiting() -> std::sync::MutexGuard<'static, Vec<Waiting>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The newest version of an app package on this PC, when it is newer than the one in use.
fn ready_version(pkgs: &[MsixPackage], family: &str, installed: &str) -> Option<String> {
    use std::cmp::Ordering::*;
    pkgs.iter()
        .filter(|p| p.family.eq_ignore_ascii_case(family) && version_order(&p.version, installed) == Some(Greater))
        .max_by(|a, b| version_order(&a.version, &b.version).unwrap_or(Equal))
        .map(|p| p.version.clone())
}

/// After an update that running programs kept out: is it only a matter of switching?
fn note_waiting(u: &AppUpdate, family: &str, signer: Option<&String>) {
    let mut w = waiting();
    w.retain(|x| x.id != u.id);
    if family.is_empty() {
        return;
    }
    if let Some(version) = ready_version(&msix_packages(), family, &u.installed) {
        log(&tr!("{id}：新版本 {v} 已经在这台电脑上，旧版本的程序退出后直接换上，不用再下载", id = u.id, v = version.clone()));
        w.push(Waiting { id: u.id.clone(), name: u.name.clone(), family: family.into(), version, signer: signer.cloned() });
    }
}

pub fn waits_for_close(id: &str) -> bool {
    waiting().iter().any(|w| w.id == id)
}

/// The second half of 关闭这些程序并重试 for an app package that only waits to be switched to: None
/// for every other app, whose update runs again. The update itself can't run again: once the new
/// version is on the PC, the scan after the update no longer lists it, and the retry ended there
/// without a word (ChatGPT on the 7950X3D, 2026-12-23), its programs closed for nothing. And there is
/// nothing to download again (816 MB).
pub fn switch_package(id: &str, rep: &Reporter) -> Option<ItemResult> {
    let w = waiting().iter().find(|w| w.id == id).cloned()?;
    rep.send(id, "install", &tr!("正在换上已经下载好的新版本 {v}…", v = w.version.clone()));
    let mut res = ItemResult { id: id.into(), name: w.name.clone(), ..Default::default() };
    match register_family(&w.family) {
        Ok(now) if matches!(version_order(&now, &w.version), Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)) => {
            waiting().retain(|x| x.id != id);
            res.ok = true;
            res.verified = true;
            res.checks.push(tr!("✔ 已确认：Windows 已经换上之前下载好的 {v}，没有重新下载", v = now.clone()));
            res.message = tr!("已更新到 {v}", v = now);
            if let Some(signer) = &w.signer {
                trust::remember_publisher(id, signer, &w.version);
            }
        }
        r => {
            res.message = match r {
                Ok(now) => tr!("还没换上：现在仍是 {v}。新版本 {new} 已经下载好，重启电脑后 Windows 会换上它", v = now, new = w.version.clone()),
                Err(e) => tr!("没能换上已经下载好的新版本 {v}：{e}", v = w.version.clone(), e),
            };
            res.blockers = crate::blockers::find(id, &[], &[], &crate::blockers::msix_prefix(&w.family).into_iter().collect::<Vec<_>>());
        }
    }
    res.checks.extend(crate::blockers::restart_services(id));
    log(&tr!("{id}：{message}", id, message = res.message));
    rep.send(id, if res.verified { "done" } else { "error" }, &res.message);
    Some(res)
}

/// "OpenAI.Codex_2p2nqsd0c76g0"
pub(crate) fn is_family(f: &str) -> bool {
    f.split_once('_').is_some_and(|(n, p)| !n.is_empty() && !p.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Have Windows switch this user's app package to the newest version on the PC, as it does by itself
/// once nothing of the old version runs. Returns the version in use afterwards.
/// -ForceTargetApplicationShutdown ends this package's programs (only its own) that came back since
/// the user agreed to close them: Chrome started ChatGPT's extension-host.exe again after 5 s
/// (7950X3D, 2026-12-23).
fn register_family(family: &str) -> Result<String, String> {
    if !is_family(family) {
        return Err(tr!("内部错误"));
    }
    let script = "$f=$env:KU_ARG0;$n=$f.Split('_')[0];\
        $have={Get-AppxPackage -Name $n|Where-Object{$_.PackageFamilyName -eq $f}|Select-Object -First 1};\
        if(-not(& $have)){'none';exit 0};\
        try{Add-AppxPackage -RegisterByFamilyName -MainPackage $f -ForceTargetApplicationShutdown -ErrorAction Stop}catch{'failed '+($_.Exception.Message -replace '\\s+',' ')};\
        'version '+(& $have).Version";
    let out = util::powershell(script, &[family], Duration::from_secs(300))?;
    if out.timed_out {
        return Err(tr!("超时"));
    }
    registered(&out.stdout)
}

/// What `register_family`'s script printed: the version in use, or why Windows didn't switch.
fn registered(out: &str) -> Result<String, String> {
    let line = |k: &str| out.lines().find_map(|l| l.trim().strip_prefix(k)).map(|v| v.trim().to_string());
    if let Some(e) = line("failed ") {
        let code = e.find("0x").and_then(|i| e.get(i..i + 10)).and_then(|h| u32::from_str_radix(&h[2..], 16).ok()).unwrap_or(0);
        log(&format!("Add-AppxPackage: {e}"));
        return Err(match code {
            // ERROR_PACKAGES_IN_USE, ERROR_PACKAGED_SERVICE_REQUIRES_ADMIN_PRIVILEGES
            0x80073D02 => tr!("它的程序还在运行"),
            0x80073D28 => tr!("它带有后台服务，要以管理员身份打开机灵才能换上"),
            0 => e,
            c => tr!("Windows 返回错误 {code}", code = format!("0x{c:08X}")),
        });
    }
    match line("version ") {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(tr!("这个 Windows 账户里没有装它")),
    }
}

/// Result for a package that was not attempted because an earlier one timed out.
pub fn skipped_after_timeout(u: &AppUpdate, rep: &Reporter) -> ItemResult {
    let msg = tr!("没有安装：前一个软件安装超时，它的安装程序可能还在后台运行。请等几分钟或重启电脑后再更新这个");
    rep.send(&u.id, "error", &msg);
    ItemResult {
        id: u.id.clone(),
        name: u.name.clone(),
        ok: false,
        verified: false,
        reboot: false,
        message: msg,
        checks: vec![],
        ..Default::default()
    }
}

/// Steps 1 and 2 of an update: the waiting time, the download and every check of the installer.
/// Runs ahead of `install` for the next apps in a batch while one installs. `abort` ends it early
/// (the batch stopped); so does the user's 停止 for this app (`request_stop`).
pub fn prepare(u: &AppUpdate, arp: Option<&InstalledApp>, s: &Settings, rep: &Reporter, abort: &dyn Fn() -> bool) -> Prepared {
    let mut res = ItemResult {
        id: u.id.clone(),
        name: u.name.clone(),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    };
    let item = u.id.as_str();
    let is_winget_src = u.source.eq_ignore_ascii_case("winget");
    let work = sub_dir("downloads").join(format!("{}_{}", util::safe_name(&u.id), util::stamp()));
    // the elevated app runs what it checked from here: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        res.message = tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序");
        rep.send(item, "error", &res.message);
        return Prepared::done(res, work);
    }
    let _ = fs::create_dir_all(&work);
    let stop = || abort() || stop_requested(&u.id);
    if stop() {
        return Prepared::stopped(res, work, rep);
    }

    // 1+2. download and check (winget source only; Microsoft Store apps are checked by the Store)
    let mut direct: Option<InstallerInfo> = None;
    // the manifest's installer switches, also when winget installs it (Visual Studio fix below)
    let mut manifest_switches = String::new();
    // an MSIX package's family name, to find its running processes when the update doesn't go in
    let mut msix_family = String::new();
    let (mut every_user, mut product_codes) = (None, vec![]);
    // the installer's publisher, remembered after a successful install (trust.rs)
    let mut signed_by: Option<String> = None;
    let mut kind_change: Option<String> = None;
    let mut unversioned = false;
    let mut as_it_is: Option<Office> = None;
    let known_version = !u.available.is_empty() && !u.available.eq_ignore_ascii_case("unknown");
    if is_winget_src && known_version && s.release_wait_days() > 0 {
        // waiting time for new versions (trust.rs)
        if trust::new_version_approved(&u.id, &u.available) {
            res.checks.push(tr!("⚠ 没等满设置的天数，你已确认现在就装"));
        } else {
            rep.send(item, "search", &tr!("正在查这个版本发布多久了…"));
            let (hours, from_catalog) = trust::release_age_hours(&u.id, &u.available);
            let days = s.release_wait_days();
            if let Some(left) = trust::days_left(hours, days) {
                // first seen here just now isn't "out for 0 hours"
                res.message = if !from_catalog {
                    tr!("先不装：没查到这个版本是什么时候发布的，就从这台电脑第一次看到它算起，按设置要满 {days} 天（还差约 {left} 天）", days, left)
                } else if hours < 48 {
                    tr!("先不装：这个版本才发布 {hours} 小时，按设置要满 {days} 天（还差约 {left} 天）", hours, days, left)
                } else {
                    tr!("先不装：这个版本才发布 {age} 天，按设置要满 {days} 天（还差约 {left} 天）", age = hours / 24, days, left)
                };
                res.checks.push(if from_catalog {
                    tr!("ℹ 发布时间按它进入微软 winget 官方清单的时间算")
                } else {
                    tr!("ℹ 网络好了再更新一次，会重新去查它的发布时间")
                });
                res.checks.push(tr!("ℹ 官方网站被黑、安装包被人下毒的事，一般几小时到几天内就会被发现并撤下。等几天再装，能避开这段最危险的时间。不想等可以点“现在就装”"));
                res.action = Some(ItemAction { kind: "wait".into(), value: u.available.clone(), same_kind: String::new() });
                log(&tr!("{id}：{message}", id = u.id, message = res.message));
                rep.send(item, "hold", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
            res.checks.push(if from_catalog {
                tr!("✔ 这个版本进入微软 winget 官方清单已经 {days} 天", days = hours / 24)
            } else {
                tr!("✔ 这台电脑 {days} 天前就发现了这个版本", days = hours / 24)
            });
        }
    }
    // Office: winget's own configuration would undo what the user set up (office.rs), and one of ours
    // is only safe in the admin-only folder
    let suite = if is_winget_src && u.id.eq_ignore_ascii_case(office::WINGET_ID) { office::installed() } else { None };
    if !util::is_admin() && suite.as_ref().is_some_and(|o| o.how(false, true) == How::Refuse) {
        res.message = tr!("没有更新：普通权限下只能用微软的通用配置更新 Office，它会把你去掉的程序装回来，或者改动装了哪些程序。请以管理员身份重新打开机灵再更新");
        log(&tr!("{id}：{message}", id = u.id, message = res.message));
        rep.send(item, "error", &res.message);
        return Prepared::done(res, work);
    }
    if is_winget_src {
        rep.send(item, "download", &tr!("正在从官方地址下载安装包…"));
        let dir = work.to_string_lossy().to_string();
        let mut args: Vec<String> = ["download", "--id", &u.id, "-e", "--source", "winget", "-d", &dir, "--accept-package-agreements"]
            .iter()
            .map(|x| x.to_string())
            .collect();
        if is_winget_src && !u.available.is_empty() && u.available != "Unknown" {
            args.push("--version".into());
            args.push(u.available.clone());
        }
        let mut with_scope = args.clone();
        if let Some(a) = arp {
            with_scope.push("--scope".into());
            with_scope.push(install_scope(a).to_string());
            if install_scope(a) == "machine" && app_is_x86(a) == Some(true) {
                with_scope.push("--architecture".into());
                with_scope.push("x86".into());
            }
        }
        let run_dl = |a: &Vec<String>| winget_download(a, item, rep, &stop);
        let mut dl = run_dl(&with_scope);
        // a download that stalled isn't tried again without the selectors: it would only stall again
        if dl.as_ref().map(|o| !o.ok() && !o.timed_out).unwrap_or(true) && arp.is_some() && !stop() {
            let _ = fs::remove_dir_all(&work);
            let _ = fs::create_dir_all(&work);
            dl = run_dl(&args);
        }
        if stop() {
            return Prepared::stopped(res, work, rep);
        }
        match dl {
            Ok(o) if o.ok() => {
                res.checks.push(tr!("✔ 已从官方地址下载，winget 已核对哈希"));
            }
            Ok(o) if o.timed_out => {
                res.message = tr!("下载失败：{n} 分钟没有任何进展，已停止。可能是网络断了或很慢，请稍后再试", n = WINGET_TIMEOUT.as_secs() / 60);
                rep.send(item, "error", &res.message);
                remove_winget_temp(&u.id);
                return Prepared::done(res, work);
            }
            Ok(o) => {
                let code = o.code_u32().unwrap_or(0);
                res.message = if code == HASH_MISMATCH && known_version {
                    hash_mismatch_for(u, arp)
                } else {
                    tr!("下载失败：{e}", e = winget_error_text(code, &o.stdout, &u.id))
                };
                rep.send(item, "error", &res.message);
                remove_winget_temp(&u.id);
                return Prepared::done(res, work);
            }
            Err(e) => {
                res.message = e;
                rep.send(item, "error", &res.message);
                return Prepared::done(res, work);
            }
        }

        rep.send(item, "verify", &tr!("正在检查安装包：哈希、数字签名、病毒扫描…"));
        let mut inst = match read_download(&work) {
            Ok(i) => i,
            Err(e) => {
                res.message = e;
                rep.send(item, "error", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
        };
        // The maker says this package can't be upgraded through winget (`UpgradeBehavior: deny`),
        // and winget itself refuses: Corsair's iCUE web installer, run with its silent switch over
        // 5.49.34, logged "Quiet mode installation currently doesn't support repair" and crashed
        // with 0xC0000005 (9800X3D, 2026-12-20). Not run; remembered, so the next scans show a note
        // instead of the offer while winget lists this version.
        if inst.upgrade_behavior.eq_ignore_ascii_case("deny") {
            res.message = tr!("厂商在 winget 清单里写明不能用 winget 更新这个软件（它的安装程序在已经装着旧版时不会静默更新），没有运行安装程序。请打开它，用它自己的更新功能，或从厂商官网下载安装程序");
            log(&tr!("{id}：{message}", id = u.id, message = res.message));
            remember_skipped(u, "deny");
            rep.send(item, "error", &res.message);
            let _ = fs::remove_dir_all(&work);
            return Prepared::done(res, work);
        }
        // (a) SHA-256 against the official manifest
        let hash = match verify::sha256_file(&inst.file) {
            Ok(h) if !inst.sha256.is_empty() && h == inst.sha256 => {
                res.checks.push(tr!("✔ SHA-256 与官方清单一致（{hash}…）", hash = &h[..12]));
                h
            }
            Ok(h) => {
                res.message = tr!("安装包哈希和官方清单不一致（{hash}），已拒绝安装", hash = &h[..12.min(h.len())]);
                rep.send(item, "error", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
            Err(e) => {
                res.message = e;
                rep.send(item, "error", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
        };
        // (b) digital signature
        let sig = verify::authenticode(&inst.file);
        match sig.state {
            SigState::Valid => res.checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer)),
            // strict mode: only a signature Windows confirms as valid counts (an untrusted or
            // self-signed certificate comes back as "UnknownError", not as "NotSigned")
            SigState::NotSigned | SigState::Unknown if s.require_signature => {
                res.message = if sig.state == SigState::NotSigned {
                    tr!("安装包没有数字签名（设置里开了“只安装有数字签名的安装包”），已跳过")
                } else {
                    tr!("安装包的数字签名没法确认有效（{detail}）。设置里开了“只安装有数字签名的安装包”，已跳过", detail = sig.detail)
                };
                rep.send(item, "error", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
            SigState::NotSigned => res.checks.push(tr!("⚠ 安装包没有数字签名（但哈希与官方清单一致）")),
            SigState::Bad => {
                res.message = tr!("数字签名无效（{detail}），可能被篡改，已拒绝安装", detail = sig.detail);
                rep.send(item, "error", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
            SigState::Unknown if !sig.signer.is_empty() => {
                res.checks.push(tr!("⚠ 数字签名没法确认有效（签名者 {signer}：{detail}），但哈希与官方清单一致", signer = sig.signer, detail = sig.detail))
            }
            SigState::Unknown => res.checks.push(tr!("⚠ 这种文件没法检查数字签名")),
        }
        // (b2) the same publisher as the installed program or the last update (trust.rs)
        let mut nameless = false;
        if inst.itype.eq_ignore_ascii_case("zip") {
            res.checks.push(tr!("ℹ 压缩包没法比对签名者"));
            nameless = sig.state != SigState::Valid;
        } else {
            match trust::compare(&trust::expected_signers(&u.id, arp), &sig.state, &sig.signer) {
                SignerCheck::Same(_) => res.checks.push(tr!("✔ 和已装的版本是同一个签名者")),
                SignerCheck::NoReference => {
                    res.checks.push(tr!("ℹ 已装的版本没有数字签名（或找不到它的文件），没法比对签名者"));
                    nameless = sig.state != SigState::Valid;
                }
                SignerCheck::Changed { expected, actual } => {
                    let old = expected.join(" / ");
                    if let Some((from, source)) = trust::known_rename(&u.id, &expected, &sig) {
                        res.checks.push(tr!("✔ 签名者从“{old}”换成了“{new}”：软件作者在官网上公布过这次更换（{source}）", old = from, new = actual, source));
                    } else if trust::signer_approved(&u.id, &hash) {
                        res.checks.push(tr!("⚠ 签名者和以前不同（以前是“{old}”），你已确认可以安装这个安装包", old));
                    } else {
                        res.message = if actual.is_empty() && sig.state == SigState::Unknown {
                            // Windows couldn't say (a check that failed, or a certificate it doesn't trust)
                            tr!("已拒绝安装：没法确认新安装包的数字签名（{detail}），也就没法和已装版本的“{old}”比对", detail = sig.detail, old)
                        } else if actual.is_empty() {
                            tr!("已拒绝安装：已装的版本有“{old}”的数字签名，新安装包却没有有效签名。官方网站被黑、安装包被下毒时常见这种情况", old)
                        } else {
                            tr!("已拒绝安装：签名者变了，已装的版本是“{old}”，新安装包是“{new}”。官方网站被黑、安装包被下毒时常见这种情况", old, new = actual)
                        };
                        res.checks.push(tr!("ℹ 也可能只是软件公司改了名字或换了证书。如果你在它的官方网站上确认过，可以点“仍然安装”（只对这一个安装包有效）"));
                        res.action = Some(ItemAction { kind: "signer".into(), value: hash.clone(), same_kind: String::new() });
                        log(&tr!("{id}：{message}", id = u.id, message = res.message));
                        rep.send(item, "error", &res.message);
                        let _ = fs::remove_dir_all(&work);
                        return Prepared::done(res, work);
                    }
                }
            }
            if sig.state == SigState::Valid {
                signed_by = Some(sig.signer.clone());
            }
        }
        // only the list winget keeps vouches for this file, and that list is made from whatever the
        // maker's site served: the user says once per program that this is normal for it
        if nameless {
            if trust::unsigned_approved(&u.id) {
                res.checks.push(tr!("ℹ 没有签名能说明它是谁做的，你已确认信任这个软件"));
            } else {
                res.message = tr!("还没有安装：没有数字签名能说明这个安装包是谁做的，已装的版本也没有签名可以比对，只知道它和 winget 官方清单登记的是同一个文件");
                res.checks.push(tr!("ℹ 不少免费的小软件一直没有签名。信得过它就点“仍然安装”，以后更新它不再为这个问你"));
                res.action = Some(ItemAction { kind: "unsigned".into(), value: trust::ANY_VERSION.into(), same_kind: String::new() });
                log(&tr!("{id}：{message}", id = u.id, message = res.message));
                rep.send(item, "hold", &res.message);
                let _ = fs::remove_dir_all(&work);
                return Prepared::done(res, work);
            }
        }
        if stop() {
            return Prepared::stopped(res, work, rep);
        }
        // (c) Defender
        if s.defender_scan {
            rep.send(item, "verify", &verify::scan_message(&inst.file));
            match trust::scanned(&inst.file, &u.id, &hash) {
                Ok(line) => res.checks.push(line),
                Err(stopped) => {
                    stopped.put(&mut res, item, rep);
                    log(&tr!("{id}：{message}", id = u.id, message = res.message));
                    let _ = fs::remove_dir_all(&work);
                    return Prepared::done(res, work);
                }
            }
        }
        if stop() {
            return Prepared::stopped(res, work, rep);
        }
        manifest_switches = format!("{} {}", inst.silent, inst.custom);
        msix_family = inst.family.clone();
        kind_change = arp.filter(|a| installer_kind_changed(&inst, a)).map(|_| inst.itype.clone());
        unversioned = !inst.url.is_empty() && !url_names_version(&inst.url, &inst.version);
        // the setup takes Office's own configuration instead of winget's; it fits every bitness
        let fits = inst.nested.is_empty() && inst.itype.eq_ignore_ascii_case("exe") && inst.silent.contains("/configure");
        let how = suite.as_ref().map(|o| o.how(util::is_admin(), fits));
        if how == Some(How::Refuse) {
            res.message = tr!("没有更新：winget 里 Office 的安装包换了写法，机灵没法按你现在的样子更新它，而通用配置会改动装了哪些程序。请打开 Word 或 Excel，在“文件 → 账户 → 更新选项”里点“立即更新”");
            log(&tr!("{id}：{message}", id = u.id, message = res.message));
            rep.send(item, "error", &res.message);
            return Prepared::done(res, work);
        }
        if let Some(o) = suite.filter(|_| how == Some(How::Own)) {
            match o.ready(&inst.file, &work) {
                Ok((exe, args)) => {
                    (inst.file, inst.silent, inst.custom, inst.upgrade) = (exe, args, String::new(), String::new());
                    res.checks.push(tr!("ℹ 按 Office 现在的样子更新：产品、语言和装了哪些程序都不变"));
                    as_it_is = Some(o);
                }
                Err(e) => {
                    res.message = tr!("安装失败：{msg}", msg = e);
                    rep.send(item, "error", &res.message);
                    return Prepared::done(res, work);
                }
            }
        }
        product_codes = inst.product_codes.clone();
        every_user = arp.and_then(|a| every_user_switch(&inst, a));
        if let Some(switch) = every_user {
            log(&format!("{}: the installed copy is there for every user, so the installer gets {switch}", u.id));
        }
        match if as_it_is.is_some() { Ok(()) } else { direct_install_ok(&inst, arp) } {
            Ok(()) => {
                inst.custom = format!("{} {}", inst.custom, every_user.unwrap_or_default()).trim().to_string();
                direct = Some(inst);
            }
            Err(why) => {
                log(&tr!("{id}：{why}，改用 winget 安装", id = u.id, why));
                res.checks.push(tr!("ℹ {why}，由 winget 安装（它会再次强制核对官方哈希）", why));
            }
        }
    }
    if stop() {
        return Prepared::stopped(res, work, rep);
    }
    Prepared { res, work, direct, manifest_switches, msix_family, signed_by, kind_change, unversioned, office: as_it_is, every_user, product_codes, finished: false }
}

fn install_inner(u: &AppUpdate, arp: Option<&InstalledApp>, s: &Settings, rep: &Reporter, p: Prepared, stop_batch: &mut bool) -> ItemResult {
    let Prepared { mut res, work, mut direct, manifest_switches, msix_family, signed_by, kind_change, unversioned, office, every_user, product_codes, .. } = p;
    let removed_apps = office.as_ref().map(|o| o.removed()).unwrap_or_default();
    let item = u.id.as_str();
    let is_winget_src = u.source.eq_ignore_ascii_case("winget");
    let mut offer_replace = false;
    // 3. install
    if is_vs_installer(&u.id) {
        if let Some(i) = direct.as_mut() {
            i.custom = format!("{} {}", i.custom, vs_args(&manifest_switches)).trim().to_string();
        }
        res.checks.push(tr!("ℹ Visual Studio 安装程序：已要求它装完再返回，并且不自己重启电脑"));
    }
    let installing = if direct.is_some() {
        tr!("正在安装（静默，不会弹窗）…")
    } else if !util::is_admin() && arp.map_or(true, |a| install_scope(a) == "machine") {
        // winget starts a full-machine installer that asks for permission itself. With our window
        // in the background, Windows only flashes that prompt in the taskbar.
        tr!("正在由 winget 安装：Windows 可能会弹出权限确认，请点“是”（没看到的话，看看任务栏里有没有闪烁的图标）…")
    } else {
        // winget can only ask for silent mode; a few installers (Office setup.exe) still open their own window
        tr!("正在由 winget 安装（有的安装程序会自己开一个窗口，别关它）…")
    };
    // the program's own updater's download of this version (or an older one) would be offered
    // again after the install and run at the next sign-in
    res.checks.extend(clear_stale_staged(u));
    rep.send(item, "install", &installing);
    let started = Instant::now();
    let watch = InstallWatch::start();
    let mut run = if let Some(inst) = &direct {
        run_installer(inst, &work)
    } else {
        let mut args: Vec<String> = ["upgrade", "--id", &u.id, "-e", "--source", &u.source, "--silent", "--accept-package-agreements"]
            .iter()
            .map(|x| x.to_string())
            .collect();
        if is_winget_src && !u.available.is_empty() && u.available != "Unknown" {
            args.push("--version".into());
            args.push(u.available.clone());
        }
        if u.installed.eq_ignore_ascii_case("unknown") {
            args.push("--include-unknown".into());
        }
        let extra = vs_args(&manifest_switches);
        if is_vs_installer(&u.id) && !extra.is_empty() {
            args.push("--custom".into());
            args.push(extra);
        }
        if let Some(switch) = every_user {
            args.push("--custom".into());
            args.push(switch.into());
        }
        let refs: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
        let mut out = winget(&refs, INSTALL_TIMEOUT);
        // winget removes the old version first (UpgradeBehavior uninstallPrevious) and Windows
        // Installer answers 1605, "not installed": the old version's registration is half gone.
        // Publish it again from Windows' own cached package, then try once more.
        let old_unknown = out.as_ref().is_ok_and(|o| !o.timed_out && o.code_u32() == Some(0x8A150030) && o.stdout.contains("1605"));
        if let Some(pkg) = arp.filter(|_| old_unknown).and_then(broken_msi_cache) {
            rep.send(item, "install", &tr!("旧版本在 Windows Installer 里的登记不完整，winget 卸不掉它。正在用 Windows 缓存的旧版本安装包补回登记…"));
            match reregister_msi(&pkg, &work) {
                Ok(()) => {
                    let m = tr!("✔ 旧版本 {old} 在 Windows Installer 里的登记不完整（winget 先卸载旧版本时得到 1605），已用 Windows 缓存的安装包补回登记，再装了一次", old = shown_old_version(u, arp));
                    log(&tr!("{id}：{message}", id = u.id, message = m));
                    res.checks.push(m);
                    rep.send(item, "install", &installing);
                    out = winget(&refs, INSTALL_TIMEOUT);
                }
                Err(e) => {
                    log(&tr!("{id}：补回旧版本的 Windows Installer 登记失败：{e}", id = u.id, e = e.clone()));
                    res.checks.push(tr!("⚠ 旧版本在 Windows Installer 里的登记不完整，补回登记没成功：{e}", e));
                }
            }
        }
        if util::is_admin() && matches!(&out, Ok(o) if !o.timed_out && o.code_u32() == Some(ADMIN_CONTEXT_PROHIBITED)) {
            let m = tr!("这个软件是按“仅当前用户”装的，winget 不让以管理员身份更新它，改用普通权限运行 winget…");
            log(&tr!("{id}：{message}", id = u.id, message = m));
            rep.send(item, "install", &m);
            match winget_retry(|| crate::elevation::run_as_user("winget", &winget_base(&refs), INSTALL_TIMEOUT)) {
                Ok(o) => {
                    res.checks.push(tr!("ℹ 这个软件是按“仅当前用户”装的，已改用普通权限运行 winget 更新它"));
                    out = Ok(o);
                }
                Err(e) => log(&tr!("{id}：没能改用普通权限运行 winget：{e}", id = u.id, e)),
            }
        }
        match out {
            // winget was stopped, but the installer it started keeps running on its own
            Ok(o) if o.timed_out => InstallRun::timeout(),
            Ok(o) => {
                let code = o.code_u32().unwrap_or(1);
                match code {
                    0 => InstallRun::done(true, false, tr!("winget 安装完成")),
                    0x8A150109 | 0x8A15010B => InstallRun::done(true, true, tr!("安装完成，需要重启电脑")),
                    HASH_MISMATCH if !u.available.is_empty() && !u.available.eq_ignore_ascii_case("unknown") => InstallRun::done(false, false, hash_mismatch_for(u, arp)),
                    // winget never upgrades across installer technologies: its list offers the
                    // version, its upgrade answers "no applicable update" (Audacity 3.7.8, Inno →
                    // 4.0.2, an MSI; BD790i, 2026-12-18), or it doesn't find the installed copy at
                    // all: PowerShell 7.6.11 from Windows Update, a setup bundle, against 7.7.1, only
                    // published as .msixbundle and .zip (7700X, 2026-12-21)
                    UPDATE_NOT_APPLICABLE | WINGET_NO_MATCH if kind_change.is_some() => {
                        // the button 卸载旧版并装上新版 (`replace`), for this version only
                        offer_replace = arp.is_some() && is_winget_src;
                        InstallRun::done(
                            false,
                            false,
                            if offer_replace {
                                tr!(
                                    "{name} 的新版本 {v} 换成了另一种安装包（{t}），和已装的 {old} 不是同一种，winget 没法把旧版直接升级上去。可以点“卸载旧版并装上新版”：机灵先下载新版本、做完全部检查，再打开旧版本自己的卸载程序，卸掉以后装上新版本",
                                    // "Audacity 3.7.8": the entry's name carries the old version
                                    name = u.name.strip_suffix(&format!(" {}", u.installed)).unwrap_or(&u.name),
                                    v = u.available,
                                    t = kind_change.clone().unwrap_or_default(),
                                    old = shown_old_version(u, arp)
                                )
                            } else {
                                tr!(
                                    "{name} 的新版本 {v} 换成了另一种安装包（{t}），和已装的 {old} 不是同一种，winget 没法把旧版直接升级上去。要换新版，请先卸载旧版（下面“这台电脑上的全部软件”列表里的“卸载”按钮），再从官网下载新版安装",
                                    name = u.name.strip_suffix(&format!(" {}", u.installed)).unwrap_or(&u.name),
                                    v = u.available,
                                    t = kind_change.clone().unwrap_or_default(),
                                    old = shown_old_version(u, arp)
                                )
                            },
                        )
                    }
                    _ => InstallRun::done(false, false, winget_error_text(code, &o.stdout, &u.id)),
                }
            }
            Err(e) => InstallRun::done(false, false, e),
        }
    };
    // the installer exited: wait for any installer it handed off to
    if run.ok {
        let left = watch.wait(started + INSTALL_TIMEOUT, |names| {
            let m = tr!("安装程序还在后台运行（{names}），等它装完…", names = names.join(&tr!("、")));
            log(&tr!("{id}：{message}", id = u.id, message = m));
            rep.send(item, "install", &m);
        });
        if !left.is_empty() {
            run = InstallRun::timeout();
        }
    }
    drop(watch);
    if run.timed_out {
        // Leave the files alone: the installer may still be using them.
        *stop_batch = true;
        res.message = tr!("{message}。剩下的软件先不装了，请等它装完或重启电脑后再试", message = run.message);
        log(&tr!("{id}：{message}", id = u.id, message = res.message));
        rep.send(item, "error", &res.message);
        return res;
    }
    let (ok, reboot, msg) = (run.ok, run.reboot, run.message);
    res.reboot = reboot;
    if !ok && offer_replace {
        offer_replacing(&u.id, &u.available);
        let same_kind = arp.and_then(|a| same_kind_version(u, a)).unwrap_or_default();
        if !same_kind.is_empty() {
            offer_version(&u.id, &same_kind);
        }
        res.message = if same_kind.is_empty() {
            msg
        } else {
            tr!("{msg}。也可以先不换：{v} 还是原来那种安装包，可以直接更新上去", msg, v = same_kind.clone())
        };
        res.action = Some(ItemAction { kind: "replace".into(), value: u.available.clone(), same_kind });
        log(&tr!("{id}：{message}", id = u.id, message = res.message));
        rep.send(item, "error", &res.message);
        if s.delete_installers {
            let _ = fs::remove_dir_all(&work);
        }
        remove_winget_temp(&u.id);
        return res;
    }
    if !ok {
        let mut dirs: Vec<PathBuf> = arp.filter(|a| !a.dir.is_empty() && !is_shared_dir(&a.dir)).map(|a| PathBuf::from(&a.dir)).into_iter().collect();
        dirs.extend(extra_in_use_dirs(&u.id));
        let users = crate::procs::using_files_in(&dirs);
        res.blockers = name_blockers(u, arp, &msix_family);
        note_waiting(u, if res.blockers.is_empty() { "" } else { &msix_family }, signed_by.as_ref());
        let newer = msix_newer_present(&u.available, started.elapsed() + Duration::from_secs(60));
        res.message = if let Some((package, have)) = newer {
            log(&tr!("{id}：这台电脑上已经有 {package} 的较新版本 {have}", id = u.id, package, have));
            tr!("没有装：这台电脑上已经有更新的版本 {have}（多半是 {name} 自己下载好、还没换上的更新），Windows 不让装回旧一点的 {v}。关掉 {name} 再打开，它就会换上新版本。", have, name = u.name, v = u.available)
        } else if users.is_empty() {
            tr!("安装失败：{msg}", msg)
        } else {
            log(&tr!("{id}：这些程序正在使用它的文件：{apps}", id = u.id, apps = users.join(", ")));
            tr!("安装失败：{msg}。这些程序正在使用它的文件：{apps}。退出它们（也看看右下角托盘）后再试", msg, apps = users.join(&tr!("、")))
        };
        rep.send(item, "error", &res.message);
        if s.delete_installers {
            let _ = fs::remove_dir_all(&work);
        }
        remove_winget_temp(&u.id);
        return res;
    }

    // 4. confirm the new version
    rep.send(item, "check", &tr!("正在确认新版本是否装好…"));
    let mut unconfirmed = String::new();
    // the version the result names: the offered one, unless a later one was confirmed instead
    let mut now_v = u.available.clone();
    let copies = version_after(u);
    let new_copy = copies.iter().find(|(_, v, _)| *v == u.available);
    let old_copy = copies.iter().find(|(_, v, _)| *v == u.installed);
    let side_by_side = copies.len() > 1 && new_copy.is_some() && old_copy.is_some();
    let old_shown = shown_old_version(u, arp);
    let one_user = arp.is_some_and(|a| only_for_one_user(a, &product_codes));
    let judged = judged_copy(&copies, &u.installed, &u.available);
    let others: Vec<&str> = copies.iter().filter(|c| Some(*c) != judged).map(|c| c.1.as_str()).collect();
    if !side_by_side && !others.is_empty() {
        res.checks.push(tr!("ℹ 这个软件在 Windows 的应用列表里还有别的记录（版本 {list}），这次没有动它们", list = others.join(&tr!("、"))));
    }
    match judged.map(|(_, v, a)| (v.clone(), a.clone())) {
        _ if one_user => {
            unconfirmed = tr!("新版本 {v} 只装给了当前的 Windows 用户，给整台电脑装的旧版本 {old} 没有被换掉，打开的可能还是旧版本。这台电脑只有你一个人用的话，卸载旧版本 {old} 就行", v = u.available, old = old_shown.clone());
            res.checks.push(format!("⚠ {unconfirmed}"));
        }
        _ if side_by_side => {
            res.verified = true;
            res.checks.push(tr!("✔ 已确认：新版本 {v} 已装好", v = u.available));
            // MariaDB 12.3 / 13.1: each major version is its own product. Python Launcher: same
            // name twice, the installer just didn't replace the old entry.
            let own_product = new_copy.zip(old_copy).is_some_and(|(n, o)| !n.0.eq_ignore_ascii_case(&o.0));
            res.checks.push(if own_product {
                tr!("ℹ 这个软件每个大版本单独安装，旧版本 {old} 还在。确认新版本能用以后（数据库之类的先迁移数据），可以在 Windows 的“应用”设置里卸载旧版本", old = old_shown)
            } else {
                tr!("ℹ Windows 的应用列表里还有旧版本 {old} 的记录：安装程序另装了一份新版本，没有替换旧的", old = old_shown)
            });
        }
        Some((v, avail)) => {
            // a version short of the one picked is a partial update, not a confirmed one (0.8.18
            // review: 0.40.22 → 0.40.23 with 0.40.25 picked counted as confirmed)
            if v == u.available || same_version(&v, &u.available) || (avail.is_empty() && reached(&v, &u.installed, &u.available)) {
                res.verified = true;
                if !same_version(&v, &u.available) && v != u.available {
                    now_v = v.clone();
                }
                res.checks.push(tr!("✔ 已确认：现在的版本是 {v}", v));
            } else if let Some(fv) = arp.and_then(|a| files_ahead(a, &u.available)) {
                res.verified = true;
                res.checks.push(tr!("✔ 已确认：程序文件已经是 {v}", v = if same_version(&fv, &u.available) { u.available.clone() } else { fv }));
                res.checks.push(tr!("ℹ Windows 的应用列表里还写着 {old}（这条记录没跟着改），不影响使用", old = v));
            } else if registry_already_new(u, &installed_apps()).is_some() {
                res.verified = true;
                res.checks.push(tr!("✔ 已确认：Windows 应用列表里已经是 {v}", v = u.available));
                res.checks.push(tr!("ℹ winget 读到的还是旧版本 {old} 的记录（它自己留的一份旧数据），不影响使用", old = v));
            } else if moved_on(&v, &u.installed) && older_version(&v, &u.available) && !reboot {
                unconfirmed = tr!("从 {old} 更新到了 {v}，但还不是选的 {new}：重新扫描看看，可能要再更新一次", old = u.installed.clone(), v, new = u.available);
                res.checks.push(format!("⚠ {unconfirmed}"));
            } else if reboot {
                res.checks.push(tr!("ℹ 现在显示版本 {v}，重启后才会生效", v));
            } else {
                res.blockers = name_blockers(u, arp, &msix_family);
                note_waiting(u, if res.blockers.is_empty() { "" } else { &msix_family }, signed_by.as_ref());
                // the installer from an address without a version ran to the end and the program
                // kept its version: what it serves is what is already here (see `UnchangedApp`).
                // Not Visual Studio, whose installer may still be finishing in the background.
                let unchanged = res.blockers.is_empty() && unversioned && same_version(&v, &u.installed) && !is_vs_installer(&u.id);
                // no version to read before or after (see `UnchangedApp.kind` "unknown"): winget
                // would offer it again at every scan, whatever the installer did
                let no_version = res.blockers.is_empty() && u.installed.eq_ignore_ascii_case("unknown") && v.eq_ignore_ascii_case("unknown");
                unconfirmed = if no_version {
                    remember_as(u, &v, "unknown");
                    log(&tr!("{id}：这个软件没有登记版本号，安装程序已运行完，以后不再提示 winget 的 {new}", id = u.id, new = u.available));
                    tr!("安装程序已经运行完，但这个软件在 Windows 里没有登记版本号，没法确认装上的是不是 {new}，winget 也没法比较版本，所以每次扫描都会列出它。以后不再提示这个版本，winget 的版本号变了再提示", new = u.available)
                } else if unchanged {
                    remember_unchanged(u, &v);
                    log(&tr!("{id}：安装程序从不带版本号的地址下载，装完版本没变（{v}），以后不再提示 winget 的 {new}", id = u.id, v = v.clone(), new = u.available));
                    tr!("安装程序已经运行完，版本还是 {v}：它的下载地址不带版本号，装上的总是厂商现在的版本，也就是这台电脑上已经有的这个。winget 写的 {new} 多半不是这个软件自己的版本号（比如是安装器的）。以后不再提示这个版本，winget 的版本号变了再提示", v, new = u.available)
                } else if res.blockers.is_empty() {
                    tr!("安装程序已结束，但现在显示的版本还是 {v}，没能确认已更新（可能软件正在运行，关掉它或重启后再看）", v)
                } else {
                    let apps = crate::blockers::folded(res.blockers.iter().map(crate::blockers::shown));
                    log(&tr!("{id}：旧版本还在运行：{apps}", id = u.id, apps));
                    tr!("安装程序已结束，但现在还是 {v}：旧版本的这些程序还在运行，Windows 要等它们退出才换上新版本：{apps}", v, apps)
                };
                res.checks.push(format!("⚠ {unconfirmed}"));
            }
        }
        None => {
            unconfirmed = tr!("安装程序已结束，但没能读到新的版本号，没法确认已更新");
            res.checks.push(format!("⚠ {unconfirmed}"));
        }
    }

    if let Some(o) = office.filter(|_| !removed_apps.is_empty()) {
        let back = o.back(&removed_apps);
        res.checks.push(if back.is_empty() {
            tr!("✔ 已确认：你去掉的 {apps} 没有被装回来", apps = removed_apps.join(&tr!("、")))
        } else {
            tr!("⚠ 更新后 {apps} 又被装回来了", apps = back.join(&tr!("、")))
        });
    }

    // 5. delete the installer
    if s.delete_installers {
        let _ = fs::remove_dir_all(&work);
        remove_winget_temp(&u.id);
        res.checks.push(tr!("✔ 安装包已删除"));
    } else {
        res.checks.push(tr!("ℹ 安装包保留在 {dir}", dir = work.display()));
    }
    res.ok = true;
    // only once the new version is really there (or waits for the restart): when the old one is
    // still running, the approvals stay for the retry (关闭这些程序并重试)
    if let Some(signer) = signed_by.as_ref().filter(|_| res.verified || reboot) {
        trust::remember_publisher(&u.id, signer, &u.available);
    }
    // a browser that stayed open runs the old version until it is opened again
    let waiting = if res.verified { browser_waits(&u.id) } else { None };
    if let Some(b) = waiting.as_ref().filter(|b| b.open) {
        log(&tr!("{name}：新版本 {staged} 已经装好，开着的还是 {running}，关掉再打开后换上", name = b.name, staged = b.staged, running = b.running));
        res.checks.push(tr!("ℹ {name} 还开着，用的仍是旧版本 {old}：新版本 {v} 已经放在旁边，关掉 {name} 的所有窗口再打开（或在它的“关于”页点“重新启动”）才会换上", name = u.name, old = b.running, v = b.staged));
    } else if let Some(b) = &waiting {
        log(&tr!("{name}：新版本 {staged} 已经装好，{name} 没开着，下次打开时换下 {running}", name = b.name, staged = b.staged, running = b.running));
        res.checks.push(tr!("ℹ 新版本 {v} 已经放在旧版本 {old} 旁边，下次打开 {name} 时自动换上", name = u.name, old = b.running, v = b.staged));
    }
    // the old version may have finished downloading the same version after `clear_stale_staged`
    // ran and before the installer closed it; the new version, already started by the installer,
    // then offers it. Not deleted now: clicking "Restart to update" without it stops Ollama's server.
    let base = util::env("LOCALAPPDATA");
    if res.verified && !base.is_empty() {
        for (rel, v, _) in stale_staged(&u.id, &now_v, Path::new(&base), exe_version) {
            log(&tr!("{id}：装的时候它自己又下载好了 {v}（{path}）", id = u.id, v = v.clone(), path = Path::new(&base).join(rel).display()));
            // an older download would put the old version back (0.8.18 review: the line said it
            // only installs the same version again)
            res.checks.push(if older_version(&v, &now_v) {
                tr!("⚠ {name} 自己下载好的旧版本 {v} 还在：托盘里会提示“Restart to update”，点了会装回旧的 {v}，别点；下次登录 Windows 时它也可能自己装回去，重新扫描后再更新一次就会删掉", name = u.name, v)
            } else {
                tr!("ℹ 装的时候 {name} 自己又下载好了一份 {v}：托盘里会提示“Restart to update”，点了只会把 {v} 再装一遍，不点也没关系", name = u.name, v)
            });
        }
    }
    res.message = if let Some(b) = &waiting {
        tr!("已更新到 {v}，关掉 {name} 再打开后生效", v = b.staged, name = u.name)
    } else if res.verified {
        tr!("已更新到 {v}", v = now_v)
    } else if !unconfirmed.is_empty() {
        unconfirmed
    } else {
        msg
    };
    if side_by_side && !one_user {
        res.message = tr!("新版本 {v} 已装好，旧版本 {old} 还在", v = u.available, old = old_shown);
    }
    if reboot {
        crate::system::mark_reboot_needed(&tr!("{name} 更新", name = u.name));
    }
    // "unsure" = installed, but the new version did not show up (yet): amber in the list, like the result table
    rep.send(item, if res.verified { "done" } else { "unsure" }, &res.message);
    res
}

// ------------------------------------------------------------------ replacing an old version

/// (id, version) pairs an update result offered 卸载旧版并装上新版 for: `replace` acts only on these,
/// not on whatever a page script names.
static REPLACEABLE: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// (id, version) pairs a result offered as a pinned update instead of winget's newest version
/// (`same_kind_version`): lib.rs `update_apps` pins only these.
static PINNABLE: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn offer_version(id: &str, version: &str) {
    let mut l = PINNABLE.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|(i, _)| !i.eq_ignore_ascii_case(id));
    l.push((id.to_string(), version.to_string()));
}

/// The version to install for `id` instead of winget's newest, when a result offered it.
pub fn pinned_version(id: &str, version: &str) -> bool {
    PINNABLE.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(i, v)| i.eq_ignore_ascii_case(id) && v == version)
}

/// The newest version after the installed one that still comes in the installed copy's kind of
/// installer (MSI or not), for when winget's newest changed kind and can't go over it. Audacity:
/// 4.0.2 is an MSI, 3.7.8 was installed with Inno Setup, and 3.7.9, the patch MuseHub offered,
/// is Inno again (BD790i, 2026-12-18). Looks at up to 6 versions with `winget show`.
fn same_kind_version(u: &AppUpdate, arp: &InstalledApp) -> Option<String> {
    let o = winget(&["show", "--id", &u.id, "-e", "--source", "winget", "--versions"], Duration::from_secs(120)).ok().filter(|o| o.ok())?;
    let versions = versions_listed(&o.stdout);
    for v in versions.iter().filter(|v| **v != u.available && version_order(v, &u.installed) == Some(std::cmp::Ordering::Greater)).take(6) {
        let Ok(s) = winget(&["show", "--id", &u.id, "-e", "--source", "winget", "--version", v], Duration::from_secs(120)) else { continue };
        let Some(t) = shown_type(&s.stdout) else { continue };
        if same_kind(&t, arp) {
            log(&tr!("{id}：{v} 还是原来那种安装包（{t}），可以直接更新", id = u.id, v = v.clone(), t));
            return Some(v.clone());
        }
    }
    None
}

/// The versions under `winget show --versions`' dashed line, newest first.
fn versions_listed(out: &str) -> Vec<String> {
    out.lines()
        .skip_while(|l| !l.trim_start().starts_with("---"))
        .skip(1)
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && l.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .collect()
}

fn offer_replacing(id: &str, version: &str) {
    let mut l = REPLACEABLE.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|(i, _)| !i.eq_ignore_ascii_case(id));
    l.push((id.to_string(), version.to_string()));
}

/// 卸载旧版并装上新版, for an update winget can't apply because the new version comes in another
/// kind of installer: Audacity 3.7.8 (Inno Setup) → 4.0.2 (an MSI), BD790i, 2026-12-18. In order:
/// the new installer is downloaded and checked like any update (the waiting time unless approved,
/// the manifest's SHA-256, signed by the installed copy's publisher, Defender) and must still be of
/// the other kind; then the old version's own uninstaller runs with its window (uninstall.rs, with
/// its rules for entries and folders a normal-rights program could change); only when its entry is
/// gone does the checked installer run. Nothing is installed when the uninstall is cancelled or
/// fails, so the old version stays usable.
pub fn replace(u: &AppUpdate, arp: &InstalledApp, s: &Settings, rep: &Reporter) -> ItemResult {
    let mut res = ItemResult {
        id: u.id.clone(),
        name: u.name.clone(),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    };
    let item = u.id.as_str();
    let name = u.name.strip_suffix(&format!(" {}", u.installed)).unwrap_or(&u.name).to_string();
    let old = shown_old_version(u, Some(arp));
    let fail = |mut res: ItemResult, msg: String| {
        log(&tr!("{id}：{message}", id = u.id, message = msg.clone()));
        rep.send(item, "error", &msg);
        res.message = msg;
        res
    };
    let offered = REPLACEABLE.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(i, v)| i.eq_ignore_ascii_case(&u.id) && *v == u.available);
    if !offered || !u.source.eq_ignore_ascii_case("winget") {
        return fail(res, tr!("这个软件现在不能这样替换，请重新扫描后再试"));
    }
    if util::private_dir().is_none() {
        return fail(res, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"));
    }
    let signers = trust::expected_signers(&u.id, Some(arp));
    if signers.is_empty() {
        return fail(res, tr!("没有替换：已装的 {old} 的程序文件没有有效的数字签名，没法确认新安装包出自同一个厂商。旧版本没有动；要换新版，请自己卸载旧版，再从官网下载新版安装", old));
    }
    log(&tr!("{id}：卸载旧版 {old} 并装上新版 {v}", id = u.id, old = old.clone(), v = u.available));
    let work = sub_dir("downloads").join(format!("{}_{}", util::safe_name(&u.id), util::stamp()));
    let _ = fs::create_dir_all(&work);
    let approved = trust::new_version_approved(&u.id, &u.available);
    let (mut inst, sig) = match fetch_checked(&u.id, Some(&u.available), "", &signers, approved, s, rep, item, &work) {
        Ok(x) => x,
        Err(stopped) => {
            let _ = fs::remove_dir_all(&work);
            remove_winget_temp(&u.id);
            let stopped = match stopped {
                Stop::No(e) => Stop::No(tr!("{e}。旧版本没有动", e)),
                Stop::Ask(e, a) => Stop::Ask(tr!("{e}。旧版本没有动", e), a),
            };
            stopped.put(&mut res, item, rep);
            log(&tr!("{id}：{message}", id = u.id, message = res.message));
            return res;
        }
    };
    if !installer_kind_changed(&inst, arp) {
        let _ = fs::remove_dir_all(&work);
        return fail(res, tr!("没有替换：下载到的 {v} 和已装的是同一种安装包，可以直接更新，不用先卸载。请重新扫描后再更新", v = inst.version));
    }
    res.checks.push(tr!("✔ 新版本 {v} 已下载并检查过：官方哈希、{signer} 的数字签名、病毒扫描", v = inst.version, signer = sig.signer));
    // asked while the old version is still there
    if let Some(switch) = every_user_switch(&inst, arp) {
        inst.custom = format!("{} {switch}", inst.custom).trim().to_string();
    }

    let target = crate::uninstall::Target { key_name: arp.key_name.clone(), scope: arp.scope.clone(), x86: arp.x86 };
    let autostart = crate::startup::snapshot();
    match crate::uninstall::uninstall_as(&target, rep, item) {
        Ok(m) if !crate::uninstall::entry_exists(&target) => res.checks.push(format!("✔ {m}")),
        Ok(m) => {
            let _ = fs::remove_dir_all(&work);
            return fail(res, tr!("{m}。新版本先没有装：重启电脑后再更新", m));
        }
        Err(e) if e == "NEED_ADMIN" => {
            let _ = fs::remove_dir_all(&work);
            return fail(res, e);
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&work);
            return fail(res, tr!("没有装新版本：{e}。旧版本还在，可以照常用", e));
        }
    }

    let mut keep = false;
    match install_checked(&u.id, &inst, rep, item, &work, &mut keep) {
        Ok(reboot) => res.reboot = reboot,
        Err(e) => {
            if !keep {
                let _ = fs::remove_dir_all(&work);
            }
            return fail(res, tr!("旧版本 {old} 已经卸载，但新版本没装上：{e}。请从 {name} 的官网下载新版本安装", old, e, name));
        }
    }
    note_autostart(&mut res, &autostart);
    trust::remember_publisher(&u.id, &sig.signer, &inst.version);
    REPLACEABLE.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, _)| !i.eq_ignore_ascii_case(&u.id));
    rep.send(item, "check", &tr!("正在确认新版本是否装好…"));
    let copies = version_after(u);
    res.verified = copies.iter().any(|(_, v, _)| same_version(v, &u.available));
    if !res.verified && !copies.is_empty() {
        let list: Vec<&str> = copies.iter().map(|c| c.1.as_str()).collect();
        res.checks.push(tr!("⚠ Windows 的应用列表里现在是 {list}", list = list.join(&tr!("、"))));
    }
    if s.delete_installers {
        let _ = fs::remove_dir_all(&work);
        remove_winget_temp(&u.id);
        res.checks.push(tr!("✔ 安装包已删除"));
    }
    if res.reboot {
        crate::system::mark_reboot_needed(&tr!("{name} 更新", name = u.name));
    }
    res.ok = true;
    res.message = if res.verified {
        tr!("已卸载旧版本 {old}，装上了 {v}", old, v = u.available)
    } else {
        tr!("已卸载旧版本 {old}，新版本的安装程序也已结束，但还没在应用列表里看到 {v}，没法确认", old, v = u.available)
    };
    log(&tr!("{id}：{message}", id = u.id, message = res.message.clone()));
    rep.send(item, if res.verified { "done" } else { "unsure" }, &res.message);
    res
}

// ------------------------------------------------------------------ first install of a vendor tool

/// Which winget source a package id belongs to. winget-pkgs identifiers always have a dot
/// (Publisher.Name, required by the manifest schema); Microsoft Store product ids never do
/// (XPDDT99J9GKB5C, 9NBLGGH4NNS1).
pub fn winget_source(id: &str) -> &'static str {
    if id.contains('.') {
        "winget"
    } else {
        "msstore"
    }
}

/// The value of a "Label: value" line, whatever the label's language ("版本: 1.2", "版本：1.2").
fn labelled(l: &str) -> Option<&str> {
    let i = l.find([':', '：'])?;
    Some(l[i..].trim_start_matches([':', '：']).trim()).filter(|v| !v.is_empty())
}

/// The version in `winget show`'s output. winget before 1.30 writes the labels in the Windows
/// display language: there it is the first labelled line under "Found Name [Id]".
fn shown_version(out: &str, id: &str) -> Option<String> {
    let lines = clean_lines(out);
    if let Some(v) = lines.iter().find_map(|l| l.trim().strip_prefix("Version:")) {
        return Some(v.trim().to_string());
    }
    let tag = format!("[{}]", id.to_ascii_lowercase());
    let v = lines.iter().skip_while(|l| !l.to_ascii_lowercase().contains(&tag)).skip(1).find(|l| !l.trim().is_empty()).and_then(|l| labelled(l))?;
    v.starts_with(|c: char| c.is_ascii_digit()).then(|| v.to_string())
}

/// The installer type in `winget show`'s output, lower case ("inno"); in another display language
/// (see `shown_version`) the last line whose value is one of winget's type names.
fn shown_type(out: &str) -> Option<String> {
    let lines = clean_lines(out);
    if let Some(t) = lines.iter().find_map(|l| l.trim().strip_prefix("Installer Type:")) {
        return Some(t.trim().to_ascii_lowercase());
    }
    let types = ["msi", "wix", "burn", "inno", "nullsoft", "exe", "msix", "appx", "zip", "portable", "font", "pwa"];
    lines.iter().rev().filter_map(|l| labelled(l)).map(|v| v.to_ascii_lowercase()).find(|v| types.contains(&v.split_whitespace().next().unwrap_or("")))
}

/// The newest version a source lists for a package (`winget show`), None when it can't say.
fn listed_version(id: &str) -> Option<String> {
    let o = winget(&["show", "--id", id, "-e", "--source", winget_source(id)], Duration::from_secs(120)).ok()?;
    if !o.ok() {
        return None;
    }
    let v = shown_version(&o.stdout, id)?;
    (!v.is_empty() && !v.eq_ignore_ascii_case("unknown")).then_some(v)
}

/// Of several packages of one program, the one whose source lists the newest version: a maker may
/// publish to winget and to the Microsoft Store, and one of them may lag. Samsung Magician on
/// 2026-12-17: Samsung's own download page offered 7.1.1.820, the Store 9.0.1.950. Packages
/// whose version can't be read count last; ties keep the given order.
fn newest_package(found: &[(String, Option<String>)]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, (_, v)) in found.iter().enumerate() {
        let Some(v) = v else { continue };
        let better = match best.and_then(|b| found[b].1.as_deref()) {
            None => true,
            Some(b) => version_order(v, b) == Some(std::cmp::Ordering::Greater),
        };
        if better {
            best = Some(i);
        }
    }
    best.or((!found.is_empty()).then_some(0))
}

/// Install a program that isn't on this PC yet, from whichever of `ids` (winget or Microsoft Store
/// packages of the same program, vendortools.rs and guide.rs) lists the newest version, with the
/// update checks: the waiting time, SHA-256 against the manifest, a valid signature by `signer`
/// (pinned: there is no installed copy to compare with), and Defender.
pub fn install_new(ids: &[&str], name: &str, signer: &str, s: &Settings, rep: &Reporter, item: &str) -> Result<String, String> {
    install_new_scoped(ids, name, signer, "", s, rep, item)
}

/// `install_new` in a given scope ("machine" / "user"; "" = winget's choice, which is the per-user
/// installer even in the elevated app when a package has both: Python's).
#[allow(clippy::too_many_arguments)]
fn install_new_scoped(ids: &[&str], name: &str, signer: &str, scope: &str, s: &Settings, rep: &Reporter, item: &str) -> Result<String, String> {
    if util::private_dir().is_none() {
        return Err(tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"));
    }
    let id = if ids.len() > 1 {
        rep.send(item, "search", &tr!("正在比较各个官方来源的最新版本…"));
        let found: Vec<(String, Option<String>)> = ids.iter().map(|id| (id.to_string(), listed_version(id))).collect();
        log(&format!("install_new {name}: {found:?}"));
        newest_package(&found).map(|i| ids[i]).ok_or_else(|| tr!("找不到可以安装的版本"))?
    } else {
        ids.first().copied().ok_or_else(|| tr!("找不到可以安装的版本"))?
    };
    let work = sub_dir("downloads").join(format!("{}_{}", util::safe_name(id), util::stamp()));
    let _ = fs::create_dir_all(&work);
    let mut keep = false;
    let r = install_new_in(id, name, signer, scope, s, rep, item, &work, &mut keep);
    if !keep && (s.delete_installers || r.is_err()) {
        let _ = fs::remove_dir_all(&work);
        remove_winget_temp(id);
    }
    match &r {
        Ok(m) => {
            log(&tr!("{id}：{message}", id, message = m));
            rep.send(item, "done", m);
        }
        Err(e) => {
            log(&tr!("{id}：{message}", id, message = e));
            rep.send(item, "error", e);
        }
    }
    r
}

/// Download a program's installer into `work` and check it: waiting time (winget packages, unless
/// the user approved this version), SHA-256 against the manifest, a valid signature by one of
/// `signers`, Defender. `version`: that version instead of winget's newest; `scope`: the installer
/// for that scope ("machine" / "user"), "" for winget's choice.
#[allow(clippy::too_many_arguments)]
fn fetch_checked(id: &str, version: Option<&str>, scope: &str, signers: &[String], approved: bool, s: &Settings, rep: &Reporter, item: &str, work: &Path) -> Result<(InstallerInfo, verify::SigInfo), Stop> {
    rep.send(item, "download", &tr!("正在从官方地址下载安装包…"));
    let dir = work.to_string_lossy().to_string();
    let source = winget_source(id);
    let expected = signers.join(" / ");
    // in the pseudo console, for the MB done / total line (as for updates)
    let mut args: Vec<String> = ["download", "--id", id, "-e", "--source", source, "-d", &dir, "--accept-package-agreements"].iter().map(|x| x.to_string()).collect();
    if let Some(v) = version.filter(|_| source == "winget") {
        args.push("--version".into());
        args.push(v.to_string());
    }
    if matches!(scope, "machine" | "user") && source == "winget" {
        args.push("--scope".into());
        args.push(scope.to_string());
    }
    let o = winget_download(&args, item, rep, &|| false)?;
    if !o.ok() {
        // the maker replaced the file at an unversioned address and winget's record lags behind
        // (Crucial.StorageExecutive 11.11.112025.00 on 2026-12-17): say so, as for updates
        if o.code_u32() == Some(HASH_MISMATCH) && source == "winget" {
            if let Some(v) = listed_version(id) {
                return Err(hash_mismatch_text(id, &v).into());
            }
        }
        return Err(tr!("下载失败：{e}", e = winget_error_text(o.code_u32().unwrap_or(0), &o.stdout, id)).into());
    }
    let inst = read_download(work)?;
    // the waiting time, as for updates (trust.rs); like updates, not for Microsoft Store packages,
    // which the Store reviews and which have no winget-pkgs history to date them by
    if source == "winget" && s.release_wait_days() > 0 && !inst.version.is_empty() && !approved {
        let (hours, from_catalog) = trust::release_age_hours(id, &inst.version);
        let days = s.release_wait_days();
        if let Some(left) = trust::days_left(hours, days) {
            return Err(Stop::No(if !from_catalog {
                tr!("先不装：没查到最新版 {v} 是什么时候发布的，就从这台电脑第一次看到它算起，按设置要满 {days} 天（还差约 {left} 天）。过几天再来装", v = inst.version, days, left)
            } else if hours < 48 {
                tr!("先不装：最新版 {v} 才发布 {hours} 小时，按设置要满 {days} 天（还差约 {left} 天）。过几天再来装", v = inst.version, hours, days, left)
            } else {
                tr!("先不装：最新版 {v} 才发布 {age} 天，按设置要满 {days} 天（还差约 {left} 天）。过几天再来装", v = inst.version, age = hours / 24, days, left)
            }));
        }
    }
    rep.send(item, "verify", &tr!("正在检查安装包：哈希、数字签名、病毒扫描…"));
    let hash = verify::sha256_file(&inst.file)?;
    if inst.sha256.is_empty() || hash != inst.sha256 {
        return Err(tr!("安装包哈希和官方清单不一致（{hash}），已拒绝安装", hash = &hash[..12.min(hash.len())]).into());
    }
    let sig = verify::authenticode(&inst.file);
    if sig.state != SigState::Valid {
        return Err(tr!("已拒绝安装：安装包没有有效的数字签名（应该由“{expected}”签名）", expected = expected.clone()).into());
    }
    if !signers.iter().any(|x| trust::same_publisher(&sig.signer, x)) {
        return Err(tr!("已拒绝安装：安装包应该由“{expected}”签名，实际是“{actual}”", expected, actual = sig.signer).into());
    }
    if s.defender_scan {
        rep.send(item, "verify", &verify::scan_message(&inst.file));
        trust::scanned(&inst.file, id, &hash)?;
    }
    Ok((inst, sig))
}

#[allow(clippy::too_many_arguments)]
fn install_new_in(id: &str, name: &str, signer: &str, scope: &str, s: &Settings, rep: &Reporter, item: &str, work: &Path, keep: &mut bool) -> Result<String, String> {
    let (inst, sig) = fetch_checked(id, None, scope, &[signer.to_string()], false, s, rep, item, work).map_err(|e| trust::hold(id, e))?;
    let reboot = install_checked(id, &inst, rep, item, work, keep)?;
    trust::remember_publisher(id, &sig.signer, &inst.version);
    if reboot {
        crate::system::mark_reboot_needed(&tr!("{name} 安装", name));
        Ok(tr!("{name} 已安装，需要重启电脑", name))
    } else {
        Ok(tr!("{name} 已安装", name))
    }
}

/// Install a downloaded and checked installer (`fetch_checked`): run that file when the elevated
/// app can, else through winget (which asks for permission itself and checks the same manifest
/// hash again). Ok(true) = a restart finishes it. A timeout sets `keep` (the installer may still
/// be using the files).
fn install_checked(id: &str, inst: &InstallerInfo, rep: &Reporter, item: &str, work: &Path, keep: &mut bool) -> Result<bool, String> {
    let source = winget_source(id);
    rep.send(item, "install", &tr!("正在安装（静默，不会弹窗）…"));
    let base = inst.itype.split(':').next().unwrap_or("");
    // run the file we checked; without admin rights winget installs it (it asks for permission
    // itself and checks the same manifest hash again)
    let direct = util::is_admin()
        && inst.nested.is_empty()
        && !inst.elevation.eq_ignore_ascii_case("elevationProhibited")
        && (matches!(base, "msi" | "wix" | "burn" | "inno" | "nullsoft") || (base == "exe" && !inst.silent.is_empty()));
    let started = Instant::now();
    let watch = InstallWatch::start();
    let mut run = if direct {
        run_installer(&inst, work)
    } else {
        let mut args = vec!["install", "--id", id, "-e", "--source", source, "--silent", "--accept-package-agreements"];
        // the Store lists one version per package and has no --version
        if source == "winget" && !inst.version.is_empty() {
            args.extend(["--version", inst.version.as_str()]);
        }
        match winget(&args, INSTALL_TIMEOUT) {
            Ok(o) if o.timed_out => InstallRun::timeout(),
            Ok(o) => match o.code_u32().unwrap_or(1) {
                0 => InstallRun::done(true, false, tr!("winget 安装完成")),
                0x8A150109 | 0x8A15010B => InstallRun::done(true, true, tr!("安装完成，需要重启电脑")),
                code => InstallRun::done(false, false, winget_error_text(code, &o.stdout, id)),
            },
            Err(e) => InstallRun::done(false, false, e),
        }
    };
    if run.ok {
        let left = watch.wait(started + INSTALL_TIMEOUT, |names| {
            rep.send(item, "install", &tr!("安装程序还在后台运行（{names}），等它装完…", names = names.join(&tr!("、"))));
        });
        if !left.is_empty() {
            run = InstallRun::timeout();
        }
    }
    drop(watch);
    if run.timed_out {
        *keep = true;
        return Err(run.message);
    }
    if !run.ok {
        return Err(tr!("安装失败：{msg}", msg = run.message));
    }
    Ok(run.reboot)
}

#[cfg(test)]
mod tests {
    /// A Steam game whose entry names no folder has Steam's folder as `dir` (its uninstaller is
    /// steam.exe): that folder is borrowed, so it must not make the game the owner of Steam's files.
    #[test]
    fn a_launchers_game_without_a_folder_borrows_it() {
        use super::{borrowed_dir, InstalledApp};
        let steam_dir = r"C:\Program Files (x86)\Steam".to_string();
        let game = InstalledApp { name: "筑城记：中世纪".into(), key_name: "Steam App 3265070".into(), dir: steam_dir.clone(), ..Default::default() };
        assert!(borrowed_dir(&game));
        let placed = InstalledApp { location: r"D:\SteamLibrary\steamapps\common\Reus".into(), dir: r"D:\SteamLibrary\steamapps\common\Reus".into(), ..game.clone() };
        assert!(!borrowed_dir(&placed));
        let steam = InstalledApp { name: "Steam".into(), key_name: "Steam".into(), publisher: "Valve Corporation".into(), dir: steam_dir, ..Default::default() };
        assert!(!borrowed_dir(&steam));
    }

    /// A first install's download and checks, without installing (read-only apart from the
    /// download, which is deleted): RIGWISE_NEW="<package id>=<signer>", default the Store's
    /// Samsung Magician; RIGWISE_NEW_SCOPE=machine|user picks that scope's installer.
    /// cargo test --lib live_new_app_checks -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_new_app_checks() {
        let spec = std::env::var("RIGWISE_NEW").unwrap_or_else(|_| "XPDDT99J9GKB5C=Samsung Electronics Co., Ltd.".into());
        let (id, signer) = spec.split_once('=').expect("id=signer");
        let s = crate::settings::Settings::default();
        let rep = crate::progress::Reporter::silent("apps");
        let work = super::sub_dir("downloads").join(format!("live_new_{}", crate::util::stamp()));
        std::fs::create_dir_all(&work).unwrap();
        let scope = std::env::var("RIGWISE_NEW_SCOPE").unwrap_or_default();
        let r = super::fetch_checked(id, None, &scope, &[signer.to_string()], false, &s, &rep, id, &work);
        match &r {
            Ok((i, sig)) => println!("{id}: {} {} · {} · sha256 ok · signer {:?} · silent {:?}", i.version, i.itype, i.file.display(), sig.signer, i.silent),
            Err(e) => println!("{id}: {e:?}"),
        }
        let _ = std::fs::remove_dir_all(&work);
        assert!(r.is_ok());
    }

    /// Google Play Games (BD790i, 2026-12-18): winget lists 160.0.8193.0, the installer's version,
    /// and its installer leaves 26.12.154.2. The remembered offer is dropped while winget lists that
    /// version; a new number from winget is offered again and the memory of it forgotten.
    #[test]
    fn google_updater_version_is_not_an_update() {
        let up = |id: &str, installed: &str, available: &str| AppUpdate { id: id.into(), name: "Google Play Games".into(), installed: installed.into(), available: available.into(), ..Default::default() };
        let updater = vec!["160.0.8193.0".to_string()];
        let registered = vec!["26.12.154.2".to_string(), "143.0.7499.170".to_string()];
        // BD790i, 2026-12-19
        let mut ups = vec![up("Google.PlayGames.Beta", "26.12.154.2", "160.0.8193.0"), up("Google.Chrome", "143.0.7499.170", "143.0.7499.193")];
        let out = split_google_updater(&mut ups, &updater, &registered);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].kind.as_str(), out[0].installed.as_str()), ("google", "26.12.154.2"));
        // a real Chrome update stays
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].id, "Google.Chrome");
        // the updater's version for a program it doesn't keep at that version: an offer as usual
        let mut ups = vec![up("Google.PlayGames.Beta", "26.8.237.1", "160.0.8193.0")];
        assert!(split_google_updater(&mut ups, &updater, &registered).is_empty());
        // not a Google package
        let mut ups = vec![up("Other.App", "26.12.154.2", "160.0.8193.0")];
        assert!(split_google_updater(&mut ups, &updater, &registered).is_empty());
    }

    #[test]
    fn unchanged_offer_stays_hidden_until_winget_moves_on() {
        let gpg = |v: &str| AppUpdate { id: "Google.PlayGames.Beta".into(), name: "Google Play Games".into(), installed: "26.12.154.2".into(), available: v.into(), source: "winget".into(), ..Default::default() };
        let other = AppUpdate { id: "Git.Git".into(), available: "2.56.1.2".into(), ..Default::default() };
        let mem = vec![UnchangedApp { id: "google.playgames.beta".into(), name: "Google Play Games".into(), available: "160.0.8193.0".into(), installed: "26.12.154.2".into(), date: "2026-12-18".into(), kind: String::new() }];

        let mut ups = vec![gpg("160.0.8193.0"), other.clone()];
        let (out, keep) = split_unchanged(&mut ups, &mem, true);
        assert_eq!(ups.len(), 1);
        assert_eq!(ups[0].id, "Git.Git");
        assert_eq!(out.len(), 1);
        assert_eq!(keep.len(), 1);

        let mut ups = vec![gpg("161.0.1.0"), other.clone()];
        let (out, keep) = split_unchanged(&mut ups, &mem, false);
        assert_eq!(ups.len(), 2, "a new version from winget is offered");
        assert!(out.is_empty() && keep.is_empty(), "and the old memory is dropped");

        // not listed at all: gone for good only when every lookup by name was answered
        let mut ups = vec![other];
        let (out, keep) = split_unchanged(&mut ups, &mem, false);
        assert!(out.is_empty() && keep.len() == 1 && ups.len() == 1);
        assert!(split_unchanged(&mut ups, &mem, true).1.is_empty());
    }

    /// With only the winget source set up, `winget list` has no Source column.
    #[test]
    fn a_single_source_still_counts_as_winget() {
        let raw = "Name       Id                      Version  Available\r\n-----------------------------------------------------\r\nDiscord    Discord.Discord         1.0.9224 1.0.9274\r\nOther      ARP\\User\\X64\\Other.App 1.0\r\nStore app  9NBLGGH4NNS1            2.0\r\n";
        let rows = list_rows(raw);
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert_eq!(rows.iter().map(from_winget_source).collect::<Vec<_>>(), [true, false, false]);
        let named = |s: &str| ListRow { id: "Discord.Discord".into(), source: s.into(), ..Default::default() };
        assert!(from_winget_source(&named("winget")) && !from_winget_source(&named("msstore")));
    }

    #[test]
    fn versions_from_winget_show() {
        let out = "Found Audacity [Audacity.Audacity]\r\nVersion\r\n---------------\r\n4.0.2.263060742\r\n4.0.2\r\n3.7.9\r\n3.7.8\r\n";
        assert_eq!(versions_listed(out), vec!["4.0.2.263060742", "4.0.2", "3.7.9", "3.7.8"]);
        assert!(versions_listed("No package found matching input criteria.").is_empty());
    }

    /// An installer address with the version in it is not "unversioned"; Google's tagged one is.
    #[test]
    fn trademark_signs_dont_count() {
        assert_eq!(plain_name("Intel® Wireless Bluetooth®"), plain_name("Intel(R) Wireless Bluetooth(R)"));
        assert_eq!(plain_name("Intel(R) Wireless Bluetooth(R)"), "intelwirelessbluetooth");
        assert_ne!(plain_name("Intel(R) Wireless Bluetooth(R)"), plain_name("Intel(R) Wi-Fi 6E AX211 160MHz"));
    }

    #[test]
    fn unversioned_installer_addresses() {
        let gpg = "https://dl.google.com/tag/s/appguid%3D%7B47B07D71-505D-4665-AFD4-4972A30C6530%7D%26appname%3DGPG%26needsadmin%3Dtrue%26ap%3Dbeta/play/games/Install-GooglePlayGames.exe";
        assert!(!url_names_version(gpg, "160.0.8193.0"));
        assert!(url_names_version("https://github.com/audacity/audacity/releases/download/Audacity-4.0.2/audacity-win-4.0.2-x86_64.msi", "4.0.2.263060742"));
        assert!(url_names_version("https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/Git-2.56.1.2-64-bit.exe", "2.56.1.2"));
        // WeMod's address names no version either
        assert!(!url_names_version("https://api.wemod.com/client/channels/stable/download", "12.77.0"));
    }

    #[test]
    fn newest_of_several_sources() {
        use super::{newest_package, winget_source};
        assert_eq!(winget_source("Samsung.Magician"), "winget");
        assert_eq!(winget_source("XPDDT99J9GKB5C"), "msstore");
        assert_eq!(winget_source("9NBLGGH4NNS1"), "msstore");
        let p = |v: &[(&str, Option<&str>)]| newest_package(&v.iter().map(|(i, v)| (i.to_string(), v.map(|x| x.to_string()))).collect::<Vec<_>>());
        // the Store's newer version wins over an older winget one, in either order
        assert_eq!(p(&[("Samsung.Magician", Some("7.1.1.820")), ("XPDDT99J9GKB5C", Some("9.0.1.950"))]), Some(1));
        assert_eq!(p(&[("XPDDT99J9GKB5C", Some("9.0.1.950")), ("Samsung.Magician", Some("7.1.1.820"))]), Some(0));
        // a source that couldn't be asked counts last; the same version keeps the given order
        assert_eq!(p(&[("A.B", None), ("XPAAAAAAAAAAAA", Some("1.0"))]), Some(1));
        assert_eq!(p(&[("A.B", Some("2.0.0")), ("XPAAAAAAAAAAAA", Some("2.0"))]), Some(0));
        assert_eq!(p(&[("A.B", None), ("C.D", None)]), Some(0));
        assert_eq!(p(&[]), None);
    }

    #[test]
    fn install_date_only_real_days() {
        assert_eq!(super::install_date("20261217"), "2026-12-17");
        assert_eq!(super::install_date(" 20240229 "), "2024-02-29");
        assert_eq!(super::install_date("20242416"), ""); // Discord's entry on the G513QY
        assert_eq!(super::install_date("20230229"), "");
        assert_eq!(super::install_date("2026121"), "");
        assert_eq!(super::install_date("2026-12-17"), "");
        assert_eq!(super::install_date(""), "");
    }

    #[test]
    fn msix_refused_for_a_newer_copy() {
        // wevtutil's XML of the ChatGPT case (13900KS, 2026-12-17), one older event for another package
        let xml = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>735</EventID></System><EventData><Data Name='PackageName'>OpenAI.Codex</Data><Data Name='PackageVersion'>26.1212.4238.0</Data><Data Name='PackageVersion2'>26.1212.5555.0</Data></EventData></Event>\
                   <Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>735</EventID></System><EventData><Data Name='PackageName'>Other.App</Data><Data Name='PackageVersion'>1.0.0.0</Data><Data Name='PackageVersion2'>2.0.0.0</Data></EventData></Event>";
        assert_eq!(super::msix_newer_in(xml, "26.1212.4238.0"), Some(("OpenAI.Codex".into(), "26.1212.5555.0".into())));
        assert_eq!(super::msix_newer_in(xml, "1.0.0.0"), Some(("Other.App".into(), "2.0.0.0".into())));
        assert_eq!(super::msix_newer_in(xml, "26.1212.2500.0"), None);
        assert_eq!(super::msix_newer_in("", "1.0"), None);
        // winget's three-part version against AppX's four (App Installer, 9800X3D, 2026-12-21)
        let ai = "<Event><EventData><Data Name='PackageName'>Microsoft.DesktopAppInstaller</Data><Data Name='PackageVersion'>1.29.380.0</Data><Data Name='PackageVersion2'>1.30.320.0</Data></EventData></Event>";
        assert_eq!(super::msix_newer_in(ai, "1.29.380"), Some(("Microsoft.DesktopAppInstaller".into(), "1.30.320.0".into())));
        assert_eq!(super::msix_newer_in(ai, "1.29.38"), None);
    }

    #[test]
    fn msix_downloaded_by_the_app_itself() {
        use super::{msix_family, staged_newer, AppUpdate, MsixPackage};
        assert_eq!(msix_family("OpenAI.Codex_26.1212.2500.0_x64__2p2nqsd0c76g0"), Some(("OpenAI.Codex_2p2nqsd0c76g0".into(), "26.1212.2500.0".into())));
        assert_eq!(msix_family("Microsoft.VCLibs.140.00_14.0.33519.0_x64__8wekyb3d8bbwe").map(|f| f.0), Some("Microsoft.VCLibs.140.00_8wekyb3d8bbwe".into()));
        assert_eq!(msix_family("not a package"), None);
        // a bundle's version isn't the app's (BD790i, 2026-12-18)
        assert_eq!(msix_family("Microsoft.PowerShell_2026.811.2337.0_neutral_~_8wekyb3d8bbwe"), None);
        let pkg = |full: &str, dir: &str| {
            let (family, version) = msix_family(full).unwrap();
            MsixPackage { family, version, dir: dir.into() }
        };
        // the 13900KS on 2026-12-17
        let pkgs = vec![
            pkg("OpenAI.Codex_26.1212.2500.0_x64__2p2nqsd0c76g0", "codex2500"),
            pkg("OpenAI.Codex_26.1212.5555.0_x64__2p2nqsd0c76g0", "codex5555"),
            pkg("Other.App_26.1212.2500.0_x64__abc", "other"),
        ];
        let names = |dir: &str| match dir {
            "codex2500" | "codex5555" => "ChatGPT".to_string(),
            "other" => "Other".to_string(),
            _ => String::new(),
        };
        let up = |name: &str, installed: &str, available: &str| AppUpdate { id: "OpenAI.ChatGPT".into(), name: name.into(), installed: installed.into(), available: available.into(), source: "winget".into(), ..Default::default() };
        assert_eq!(staged_newer(&up("ChatGPT", "26.1212.2500.0", "26.1212.4238.0"), &pkgs, names), Some("26.1212.5555.0".into()));
        assert_eq!(staged_newer(&up("ChatG…", "26.1212.2500.0", "26.1212.5555.0"), &pkgs, names), Some("26.1212.5555.0".into()));
        // winget has a newer one than the download: offer it
        assert_eq!(staged_newer(&up("ChatGPT", "26.1212.2500.0", "26.1213.100.0"), &pkgs, names), None);
        // another program that happens to have the same version
        assert_eq!(staged_newer(&up("Something Else", "26.1212.2500.0", "26.1212.4238.0"), &pkgs, names), None);
        // nothing downloaded
        assert_eq!(staged_newer(&up("ChatGPT", "26.1212.2500.0", "26.1212.4238.0"), &pkgs[..1], names), None);
        // a name Windows only has as a resource reference: no guess
        assert_eq!(staged_newer(&up("ChatGPT", "26.1212.2500.0", "26.1212.4238.0"), &pkgs, |_: &str| String::new()), None);
        // a framework package has no name to match, so a staged copy of it is never "waiting for a restart"
        let dir = std::env::temp_dir().join(format!("rigwise-msix-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = |framework: &str| format!("<Package><Properties><DisplayName>WindowsAppRuntime.2</DisplayName><Framework>{framework}</Framework></Properties></Package>");
        std::fs::write(dir.join("AppxManifest.xml"), manifest("true")).unwrap();
        assert_eq!(super::msix_display_name(dir.to_str().unwrap()), "");
        std::fs::write(dir.join("AppxManifest.xml"), manifest("false")).unwrap();
        assert_eq!(super::msix_display_name(dir.to_str().unwrap()), "WindowsAppRuntime.2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browser_waits_for_relaunch() {
        let dir = std::env::temp_dir().join(format!("rigwise-staged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // the versions as the 7950X3D's Chrome folder had them (2026-12-19)
        let ver = |p: &std::path::Path| match p.file_name()?.to_str()? {
            "chrome.exe" => Some("159.0.8154.108".to_string()),
            "new_chrome.exe" => Some("159.0.8154.113".to_string()),
            "msedge.exe" | "new_msedge.exe" => Some("159.0.4402.70".to_string()),
            _ => None,
        };
        // nothing waiting: no new_ file
        std::fs::write(dir.join("chrome.exe"), b"").unwrap();
        assert_eq!(super::staged_beside(&dir, "chrome.exe", ver), None);
        std::fs::write(dir.join("new_chrome.exe"), b"").unwrap();
        assert_eq!(super::staged_beside(&dir, "chrome.exe", ver), Some(("159.0.8154.108".into(), "159.0.8154.113".into())));
        // a leftover of the same version is no update
        std::fs::write(dir.join("msedge.exe"), b"").unwrap();
        std::fs::write(dir.join("new_msedge.exe"), b"").unwrap();
        assert_eq!(super::staged_beside(&dir, "msedge.exe", ver), None);
        // unreadable versions say nothing
        std::fs::write(dir.join("brave.exe"), b"").unwrap();
        std::fs::write(dir.join("new_brave.exe"), b"").unwrap();
        assert_eq!(super::staged_beside(&dir, "brave.exe", ver), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_self_update_downloads() {
        let base = std::env::temp_dir().join(format!("rigwise-selfupd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let stage = base.join(r"Ollama\updates_v2");
        // the folder names stand for the version of the installer in them
        for (dir, len) in [("same", 7usize), ("older", 3), ("newer", 5), ("unknown", 1)] {
            std::fs::create_dir_all(stage.join(dir)).unwrap();
            std::fs::write(stage.join(dir).join("OllamaSetup.exe"), vec![0u8; len]).unwrap();
        }
        std::fs::create_dir_all(stage.join("empty")).unwrap();
        std::fs::write(stage.join("stray.exe"), b"").unwrap(); // not in a folder of its own
        let ver = |p: &std::path::Path| match p.parent()?.file_name()?.to_str()? {
            "same" => Some("0.40.25.0".to_string()),
            "older" => Some("0.40.24.0".to_string()),
            "newer" => Some("0.40.26.0".to_string()),
            "stage" | "updates_v2" => Some("0.1.0.0".to_string()),
            _ => None,
        };
        let mut got = super::stale_staged("Ollama.Ollama", "0.40.25", &base, ver);
        got.sort();
        let rel = |d: &str| std::path::Path::new(r"Ollama\updates_v2").join(d);
        assert_eq!(got, vec![(rel("older"), "0.40.24.0".to_string(), 3), (rel("same"), "0.40.25".to_string(), 7)]);
        // other programs have no such folder
        assert!(super::stale_staged("Ollama.Ollama.Beta", "0.40.25", &base, ver).is_empty());
        assert!(super::stale_staged("Google.Chrome", "1.0", &base, ver).is_empty());
        // and a version winget can't name compares with nothing
        assert!(super::stale_staged("Ollama.Ollama", "Unknown", &base, ver).is_empty());
        // the elevated delete empties the folder itself …
        assert_eq!(crate::util::clear_dir_under(&base, &rel("same")).1, 1);
        assert!(stage.join("same").is_dir() && !stage.join(r"same\OllamaSetup.exe").exists());
        // … but not through a junction a normal-rights program put above it
        let target = base.join("theirs");
        std::fs::create_dir_all(target.join("x")).unwrap();
        std::fs::write(target.join(r"x\keep.exe"), b"theirs").unwrap();
        let o = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(base.join("Swapped")).arg(&target).output().unwrap();
        assert!(o.status.success(), "mklink: {}", String::from_utf8_lossy(&o.stdout));
        assert_eq!(crate::util::clear_dir_under(&base, std::path::Path::new(r"Swapped\x")), (0, 0, 0));
        assert_eq!(std::fs::read(target.join(r"x\keep.exe")).unwrap(), b"theirs");
        std::fs::remove_dir(base.join("Swapped")).unwrap(); // the junction itself
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Ollama's own updater downloads under %LOCALAPPDATA% that an update to RIGWISE_OLLAMA_VERSION
    /// (default 0.40.25) would delete before its installer runs; RIGWISE_CLEAR=1 deletes them (point
    /// LOCALAPPDATA at a scratch folder for that).
    #[test]
    #[ignore]
    fn live_stale_staged() {
        let v = std::env::var("RIGWISE_OLLAMA_VERSION").unwrap_or_else(|_| "0.40.25".into());
        let base = crate::util::env("LOCALAPPDATA");
        println!("{base}: {:?}", super::stale_staged("Ollama.Ollama", &v, std::path::Path::new(&base), super::exe_version));
        if std::env::var("RIGWISE_CLEAR").is_ok_and(|x| x == "1") {
            let u = super::AppUpdate { id: "Ollama.Ollama".into(), name: "Ollama".into(), available: v.clone(), ..Default::default() };
            for line in super::clear_stale_staged(&u) {
                println!("{line}");
            }
            println!("after: {:?}", super::stale_staged("Ollama.Ollama", &v, std::path::Path::new(&base), super::exe_version));
        }
    }

    /// Browsers whose new version waits for a relaunch on this PC; with RIGWISE_STAGED_DIR also
    /// that folder's chrome.exe / new_chrome.exe through the real version reader.
    #[test]
    #[ignore]
    fn live_browser_relaunch() {
        println!("{:?}", super::browsers_waiting());
        if let Ok(d) = std::env::var("RIGWISE_STAGED_DIR") {
            println!("{d}: {:?}", super::staged_beside(std::path::Path::new(&d), "chrome.exe", super::exe_version));
        }
    }

    #[test]
    fn a_package_that_only_waits_to_be_switched_to() {
        use super::{is_family, msix_family, ready_version, registered, MsixPackage};
        let pkg = |full: &str| {
            let (family, version) = msix_family(full).unwrap();
            MsixPackage { family, version, dir: String::new() }
        };
        // the 7950X3D on 2026-12-23: the old ChatGPT ran, the new one was there
        let pkgs = [pkg("OpenAI.Codex_26.1218.5643.0_x64__2p2nqsd0c76g0"), pkg("OpenAI.Codex_26.1218.6710.0_x64__2p2nqsd0c76g0"), pkg("Other.App_99.0.0.0_x64__abc")];
        let family = "OpenAI.Codex_2p2nqsd0c76g0";
        assert_eq!(ready_version(&pkgs, family, "26.1218.5643.0"), Some("26.1218.6710.0".into()));
        // nothing newer on the PC (the deployment put it off without keeping it), or switched already
        assert_eq!(ready_version(&pkgs[..1], family, "26.1218.5643.0"), None);
        assert_eq!(ready_version(&pkgs, family, "26.1218.6710.0"), None);
        assert!(is_family(family) && is_family("Microsoft.VCLibs.140.00_8wekyb3d8bbwe"));
        for bad in ["", "_", "OpenAI.Codex", "OpenAI.Codex_", "a b_c", "x_y';calc", "x_y$(z)", "x_y_z"] {
            assert!(!is_family(bad), "{bad}");
        }
        // what the script prints: the version in use at the end, also when Windows said no
        assert_eq!(registered("version 26.1218.6710.0\r\n"), Ok("26.1218.6710.0".into()));
        assert!(registered("none\r\n").is_err() && registered("").is_err() && registered("version \r\n").is_err());
        let busy = "failed Deployment failed with HRESULT: 0x80073D02, The package could not be installed because resources it modifies are currently in use.\r\nversion 26.1218.5643.0\r\n";
        assert_eq!(registered(busy), Err("它的程序还在运行".into()));
        assert!(registered("failed Deployment failed with HRESULT: 0x80073CF6, Package could not be registered.\r\nversion 1.0\r\n").unwrap_err().contains("0x80073CF6"));
        assert_eq!(registered("failed something without a code\r\n"), Err("something without a code".into()));
    }

    /// Has Windows register the newest version of an app package that is on this PC
    /// (RIGWISE_FAMILY=Microsoft.WindowsCalculator_8wekyb3d8bbwe). With one version there it changes
    /// nothing, but it ends the package's running programs. Without the variable: a family that isn't there.
    #[test]
    #[ignore]
    fn live_register_family() {
        println!("not installed: {:?}", super::register_family("Contoso.NotThere_8wekyb3d8bbwe"));
        if let Ok(f) = std::env::var("RIGWISE_FAMILY") {
            let have: Vec<String> = super::msix_packages().into_iter().filter(|p| p.family.eq_ignore_ascii_case(&f)).map(|p| p.version).collect();
            println!("{f}: on this PC {have:?}, in use afterwards {:?}", super::register_family(&f));
        }
    }

    /// Lists MSIX packages that have a second, newer copy on this PC (no admin rights needed).
    #[test]
    #[ignore]
    fn live_msix_staged() {
        let pkgs = super::msix_packages();
        println!("{} packages", pkgs.len());
        for p in &pkgs {
            if pkgs.iter().any(|q| q.family == p.family && super::version_order(&q.version, &p.version) == Some(std::cmp::Ordering::Greater)) {
                println!("{} {} {:?} {}", p.family, p.version, super::msix_display_name(&p.dir), p.dir);
            }
        }
    }

    /// Reads the AppX deployment log (no admin rights needed) for a refused version.
    #[test]
    #[ignore]
    fn live_msix_newer() {
        let v = std::env::var("RIGWISE_MSIX_VERSION").unwrap_or_else(|_| "26.1212.4238.0".into());
        println!("{:?}", super::msix_newer_present(&v, std::time::Duration::from_secs(86400)));
    }

    #[test]
    fn stale_uninstall_entry() {
        assert!(super::same_version("3.34.8", "3.34.8.0"));
        assert!(super::same_version(" 3.34.8 ", "3.34.8"));
        assert!(!super::same_version("3.34.8", "3.34.80"));
        assert!(!super::same_version("3.33.34", "3.34.8"));
        // one part, dates and tags never match
        assert!(!super::same_version("1", "1.0"));
        assert!(!super::same_version("2026-12", "2026.12"));
        assert!(!super::same_version("", ""));
    }

    #[test]
    fn newer_in_the_same_numbering() {
        // Cursor updated itself past winget's newest version
        assert!(at_least("3.35.2.0", "3.34.23"));
        assert!(at_least("3.34.23", "3.34.23.0"));
        // Docker's file version carries a build number after the release
        assert!(at_least("4.103.0.247714", "4.103.0"));
        assert!(!at_least("4.101.0.247714", "4.103.0"));
        assert!(!at_least("4.103.0", "4.103.1"));
        // Python's file version is 3.14.6 build 150, not a version after 3.14.11
        assert!(!at_least("3.14.6150.0", "3.14.11"));
        // another major version may be another product; tags and dates never compare
        assert!(!at_least("2.0.1", "1.9.0"));
        assert!(!at_least("v1.0.57", "1.0.14"));
        assert!(!at_least("2026-12", "2026.11"));
        // the binary version block must say what the text one says
        assert!(versions_agree("4.101.0.0", "4.101.0.247714"));
        assert!(versions_agree("3.20.21.0", "3.20.21"));
        assert!(versions_agree("10.0.26100.9818", "10.0.26100.1 (WinBuild.160101.0800)"));
        assert!(!versions_agree("3.14.6150.0", "3.14.6"));
        assert!(!versions_agree("1.107.0.0", "1.21.9"));
        assert!(!versions_agree("1.107.0.0", ""));
    }

    #[test]
    fn a_leftover_entry_does_not_decide_the_result() {
        let row = |v: &str, a: &str| ("Blender".to_string(), v.to_string(), a.to_string());
        // the leftover 5.2.2 entry is listed first; 5.3.0 was updated to 5.3.1
        let after = [row("5.2.2", ""), row("5.3.1", ""), row("5.2.1", "")];
        assert_eq!(judged_copy(&after, "5.3.0", "5.3.1").map(|c| c.1.as_str()), Some("5.3.1"));
        // the update didn't land: the copy that was updated decides, not the leftover
        let failed = [row("5.2.2", ""), row("5.3.0", "5.3.1")];
        assert_eq!(judged_copy(&failed, "5.3.0", "5.3.1").map(|c| c.1.as_str()), Some("5.3.0"));
        assert_eq!(judged_copy(&[row("5.3.1.0", "")], "5.3.0", "5.3.1").map(|c| c.1.as_str()), Some("5.3.1.0"));
        assert_eq!(judged_copy(&[], "5.3.0", "5.3.1"), None);
        let v = super::exe_version(std::path::Path::new(r"C:\Windows\System32\cmd.exe")).expect("cmd.exe has version information");
        assert_eq!(v.split('.').count(), 4, "{v}");
    }

    #[test]
    fn program_bitness() {
        use super::{is_setup_exe, pe_bits, program_exe};
        assert_eq!(pe_bits(&std::env::current_exe().unwrap()), Some(64));
        assert_eq!(pe_bits(std::path::Path::new(r"C:\Windows\SysWOW64\cmd.exe")), Some(32));
        assert_eq!(pe_bits(std::path::Path::new(r"C:\Windows\win.ini")), None);
        let cmd = r"C:\Windows\System32\cmd.exe";
        assert_eq!(program_exe(&format!("\"{cmd}\",0")).unwrap().to_string_lossy(), cmd);
        assert_eq!(program_exe(&format!("{cmd} /c echo")).unwrap().to_string_lossy(), cmd);
        assert!(program_exe("MsiExec.exe /X{12345678-1234-1234-1234-123456789012}").is_none());
        assert!(program_exe(r"C:\No\Such\app.exe").is_none());
        assert!(is_setup_exe(std::path::Path::new(r"D:\obs-studio\uninstall.exe")));
        assert!(!is_setup_exe(std::path::Path::new(r"D:\obs-studio\bin\64bit\obs64.exe")));
    }

    use super::*;

    #[test]
    fn a_version_moved_on_only_forward() {
        // 5.3.0 → 5.3.1 offered, winget then offers nothing and reads …
        assert!(moved_on("5.3.1.0", "5.3.0"));
        assert!(moved_on("5.3.2", "5.3.0"), "a later one than offered");
        assert!(moved_on("6.0", "5.3.0"), "a new major version");
        assert!(!moved_on("5.3.0.0", "5.3.0"), "the old version written another way");
        assert!(!moved_on("5.2.2", "5.3.0"), "an older copy left over");
        assert!(!moved_on("5.3.0", "5.3.0"));
        assert!(!moved_on("Unknown", "5.3.0"));
        assert!(moved_on("2024-r3", "5.3.0"), "another numbering: can't compare, counts as before");
        assert!(!reached("0.40.23", "0.40.22", "0.40.25"), "part of the way");
        assert!(reached("0.40.25", "0.40.22", "0.40.25") && reached("0.40.26", "0.40.22", "0.40.25"));
        assert!(reached("2024-r3", "5.3.0", "5.4.0"), "another numbering");
        assert!(older_version("1.9.10", "1.10") && !older_version("1.10", "1.9.10") && !older_version("1.0", "1.0.0"));
    }

    #[test]
    fn side_by_side_copies_need_the_same_product() {
        let app = |key: &str, name: &str, version: &str| InstalledApp {
            name: name.into(),
            version: version.into(),
            publisher: if name.starts_with("MariaDB") { "MariaDB Corporation Ab".into() } else { "Microsoft Corporation".into() },
            location: String::new(),
            install_date: String::new(),
            size: 0,
            scope: "machine".into(),
            x86: false,
            key_name: key.into(),
            update_id: None,
            exe: String::new(),
            bits: 0,
            dir: String::new(),
            removable: true,
            gone: false,
            ..Default::default()
        };
        let upd = |available: &str| AppUpdate { available: available.into(), ..Default::default() };
        // MariaDB keeps each major version: 13.1 is in, winget still offers 13.1 for 12.3
        let maria = [app("m12", "MariaDB 12.3 (x64)", "12.3.1"), app("m13", "MariaDB 13.1 (x64)", "13.1.2")];
        assert!(newer_copy_installed(&upd("13.1.2"), &maria[0], &maria));
        // the x86 redistributable being newer doesn't mean the x64 one is up to date
        let vc = [
            app("x86", "Microsoft Visual C++ 2015-2022 Redistributable (x86) - 14.42.34433", "14.42.34433.0"),
            app("x64", "Microsoft Visual C++ 2015-2022 Redistributable (x64) - 14.38.33135", "14.38.33135.0"),
        ];
        assert!(!newer_copy_installed(&upd("14.42.34433.0"), &vc[1], &vc));
        // Edge and the WebView2 runtime share version numbers
        let edge = [app("e", "Microsoft Edge", "131.0.2903.112"), app("w", "Microsoft Edge WebView2 Runtime", "131.0.2903.99")];
        assert!(!newer_copy_installed(&upd("131.0.2903.112"), &edge[1], &edge));
        assert_eq!(name_family("MariaDB 12.3 (x64)"), "mariadb (x64)");

        // winget's packaged view still had Ollama 0.40.22 after 0.40.23 was installed (2026-12-17)
        let ollama = |v: &str| app("{44E83376-CE68-45EB-8FC1-393500EB558C}_is1", &format!("Ollama version {v}"), v);
        let row = AppUpdate { name: "Ollama version 0.40.22".into(), installed: "0.40.22".into(), available: "0.40.23".into(), ..Default::default() };
        assert_eq!(registry_already_new(&row, &[ollama("0.40.23")]), Some(0));
        // the registry agrees with winget: a real update
        assert_eq!(registry_already_new(&row, &[ollama("0.40.22")]), None);
        // the old copy is still there next to the new one: left to newer_copy_installed
        assert_eq!(registry_already_new(&row, &[ollama("0.40.23"), ollama("0.40.22")]), None);
        // same version numbers, other product
        let vc_row = AppUpdate {
            name: "Microsoft Visual C++ 2015-2022 Redistributable (x64) - 14.38.33135".into(),
            installed: "14.38.33135.0".into(),
            available: "14.42.34433.0".into(),
            ..Default::default()
        };
        assert_eq!(registry_already_new(&vc_row, &vc[..1]), None);
        // trailing zeros and winget's version ranges
        assert_eq!(registry_already_new(&AppUpdate { installed: "2.0".into(), available: "2.1".into(), ..row.clone() }, &[ollama("2.1.0")]), Some(0));
        assert_eq!(registry_already_new(&AppUpdate { installed: "< 0.40.23".into(), ..row.clone() }, &[ollama("0.40.23")]), None);
        assert_eq!(registry_already_new(&AppUpdate { name: "Ollama version 0.40…".into(), ..row.clone() }, &[ollama("0.40.23")]), None);
    }

    #[test]
    fn shared_folders_are_not_an_app_folder() {
        assert!(is_shared_dir("C:\\"));
        assert!(is_shared_dir(&util::env("windir")));
        assert!(is_shared_dir(&format!("{}\\System32", util::env("windir"))));
        assert!(is_shared_dir(&format!("{}\\", util::env("ProgramFiles"))));
        assert!(!is_shared_dir(&format!("{}\\obs-studio", util::env("ProgramFiles"))));
        assert!(is_shared_dir(&util::env("LOCALAPPDATA")));
        assert!(is_shared_dir(&format!("{}\\Programs\\", util::env("LOCALAPPDATA"))));
        assert!(is_shared_dir(&util::env("APPDATA")));
        assert!(is_shared_dir(&util::env("USERPROFILE")));
        assert!(!is_shared_dir(&format!("{}\\Programs\\Microsoft VS Code", util::env("LOCALAPPDATA"))));
    }

    #[test]
    fn steam_apps_are_left_to_steam() {
        let mk = |key: &str| InstalledApp {
            name: "VRoid Studio".into(),
            version: String::new(),
            publisher: "pixiv Inc.".into(),
            location: String::new(),
            install_date: String::new(),
            size: 0,
            scope: "machine".into(),
            x86: false,
            key_name: key.into(),
            update_id: None,
            exe: String::new(),
            bits: 0,
            dir: String::new(),
            removable: true,
            gone: false,
            ..Default::default()
        };
        assert!(steam_managed(&mk("Steam App 1486350")));
        assert!(!steam_managed(&mk("VRoid Studio_is1")));
        assert!(!steam_managed(&mk("{5C0E4A7D-1F2B-4C1A-9E77-0A1B2C3D4E5F}")));
    }

    #[test]
    fn vs_installers_and_handoff() {
        assert!(is_vs_installer("Microsoft.VisualStudio.BuildTools"));
        assert!(is_vs_installer("Microsoft.VisualStudio.2022.Community"));
        assert!(!is_vs_installer("Microsoft.VisualStudioCode"));
        assert!(!is_vs_installer("Microsoft.VisualStudio.Locator"));
        assert_eq!(vs_args("--quiet"), "--wait --norestart");
        assert_eq!(vs_args("--quiet --wait --locale en-US"), "--norestart");
        assert_eq!(vs_args("--quiet --wait --norestart"), "");
        // the real installer the VS bootstrapper hands off to, and other installers
        assert!(installer_like("setup.exe", r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\setup.exe"));
        assert!(installer_like("vs_BuildTools.exe", r"C:\Users\a\AppData\Local\Temp\WinGet\x\vs_BuildTools.exe"));
        assert!(installer_like("is-3QK2.tmp", r"C:\Users\a\AppData\Local\Temp\is-AB\is-3QK2.tmp"));
        assert!(installer_like("msiexec.exe", r"C:\Windows\System32\msiexec.exe"));
        // programs an installer starts when it is done are not waited for
        assert!(!installer_like("ollama app.exe", r"C:\Users\a\AppData\Local\Programs\Ollama\ollama app.exe"));
        assert!(!installer_like("Windows11InstallationAssistant.exe", r"C:\Program Files (x86)\WindowsInstallationAssistant\Windows11InstallationAssistant.exe"));
        assert!(!installer_like("conhost.exe", r"C:\Windows\System32\conhost.exe"));
    }

    /// What the scan would offer on this PC and why it leaves the rest out (read-only: unlike
    /// `scan`, it records nothing in the waiting-time file).
    /// Where an installed program's running copies are looked for before its update, and what runs
    /// there now: RIGWISE_IN_USE = part of its name ("OpenRGB"). Read-only.
    #[test]
    #[ignore]
    fn live_running_programs() {
        let name = std::env::var("RIGWISE_IN_USE").expect("RIGWISE_IN_USE").to_lowercase();
        for a in installed_apps().iter().filter(|a| a.name.to_lowercase().contains(&name)) {
            let u = AppUpdate { id: a.update_id.clone().unwrap_or_default(), name: a.name.clone(), ..Default::default() };
            let (machine, user) = in_use_dirs(&u, Some(a));
            println!("{} [{}] dir={:?} key={} machine={machine:?} user={user:?}", a.name, a.scope, a.dir, a.key_name);
            for b in running_programs(&u, Some(a)) {
                println!("   running: {b:?}");
            }
        }
    }

    /// Closed before the installer: the app's own programs the dialog named, under any title, and no
    /// game started from the same folder since.
    #[test]
    fn only_what_the_user_agreed_to_is_closed() {
        let b = |exe: &str, label: &str, loader: bool| crate::blockers::Blocker { pid: 9, created: 1, exe: exe.into(), service: String::new(), label: label.into(), loader };
        let running = || vec![b("steam.exe", "Friends List", false), b("steamwebhelper.exe", "steamwebhelper.exe", false), b("eldenring.exe", "ELDEN RING", false), b("explorer.exe", "explorer.exe", true)];
        let named = ["Steam.exe", "steamwebhelper.exe", "explorer.exe"].map(String::from);
        assert_eq!(agreed(running(), &named, |_| false).iter().map(|b| b.exe.as_str()).collect::<Vec<_>>(), ["steam.exe", "steamwebhelper.exe"]);
        assert!(agreed(running(), &[], |_| true).is_empty());
        // OBS Studio's installer can't do with a program that loaded its game-capture hook
        let obs = || vec![b("ollama app.exe", "ollama app.exe", true), b("ollama.exe", "ollama.exe", true), b("game.exe", "Game", true)];
        let named = ["ollama app.exe", "ollama.exe"].map(String::from);
        assert!(agreed(obs(), &named, |_| false).is_empty());
        assert_eq!(agreed(obs(), &named, |b| b.label != "ollama.exe").iter().map(|b| b.exe.as_str()).collect::<Vec<_>>(), ["ollama app.exe"]);
        assert_eq!(agreed(obs(), &named, |_| true).iter().map(|b| b.exe.as_str()).collect::<Vec<_>>(), ["ollama app.exe", "ollama.exe"]);
        assert!(refuses_loaded("OBSProject.OBSStudio") && !refuses_loaded("Valve.Steam"));
    }

    /// The scan's queries start side by side, and none may find another one refreshing winget's
    /// source (`refresh_source`). It shows something only when winget last did that over 15 minutes
    /// ago and a newer index is out; RIGWISE_SKIP_REFRESH=1 then shows what 0.8.30 did.
    #[test]
    #[ignore]
    fn live_source_refreshed_once() {
        let t = Instant::now();
        if std::env::var_os("RIGWISE_SKIP_REFRESH").is_none() {
            refresh_source();
            println!("refreshed in {:.1} s", t.elapsed().as_secs_f64());
        }
        let stale: Vec<bool> = std::thread::scope(|s| {
            let runs: Vec<_> = [None, Some("winget"), Some("winget")].into_iter().map(|src| s.spawn(move || winget_updates(true, src))).collect();
            runs.into_iter().map(|r| r.join().unwrap()).inspect(|o| println!("{} offers, error {:?}, from the old copy: {}", o.ups.len(), o.error, o.offline)).map(|o| o.offline).collect()
        });
        println!("{:.1} s in all", t.elapsed().as_secs_f64());
        assert!(!stale.contains(&true), "winget said that it couldn't update its source");
    }

    /// `cargo test --lib live_app_offers -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_app_offers() {
        let installed = installed_apps();
        for a in installed.iter().filter(|a| a.gone) {
            println!("leftover entry: {} {} ({}) -> {}", a.name, a.version, a.key_name, a.location);
        }
        let ups = winget_updates(false, None).ups;
        let msix = msix_packages();
        for u in &ups {
            if let Some(v) = staged_newer(u, &msix, msix_display_name) {
                println!("{:<36} {:<14} -> {:<12} hidden: Windows already has {v} waiting ({:?})", u.id, u.installed, u.available, u.name);
                continue;
            }
            let arp = match_arp(u, &installed).map(|i| &installed[i]);
            let why = match arp {
                None => "offered (no matching entry)".to_string(),
                Some(a) if steam_managed(a) => "hidden: Steam".into(),
                Some(a) if newer_copy_installed(u, a, &installed) => "hidden: new version installed next to it".into(),
                Some(a) if a.gone => "hidden: program removed, entry left".into(),
                Some(a) if same_version(&a.version, &u.available) => "offered".into(),
                Some(a) => match files_ahead(a, &u.available) {
                    Some(v) => format!("hidden: program file is {v} (entry says {})", a.version),
                    None if a.exe.is_empty() => "offered (no program exe)".into(),
                    None => format!(
                        "offered (exe {} / text {:?}, written after entry {}: {})",
                        exe_version(Path::new(&a.exe)).unwrap_or_default(),
                        util::version_string(&a.exe, "ProductVersion"),
                        a.install_date,
                        written_after_entry(a)
                    ),
                },
            };
            println!("{:<36} {:<14} -> {:<12} {why}", u.id, u.installed, u.available);
        }
    }

    #[test]
    fn zero_filled_cache_files_go() {
        let dir = std::env::temp_dir().join(format!("rigwise-wgcache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("11HD3VK8")).unwrap();
        fs::write(dir.join("11HD3VK8").join("3c09[1]"), vec![0u8; 4491]).unwrap();
        fs::write(dir.join("11HD3VK8").join("4357[1]"), b"PackageIdentifier: Microsoft.VisualStudioCode\n").unwrap();
        let mut late = vec![0u8; 200_000];
        late[199_999] = 1;
        fs::write(dir.join("late.bin"), late).unwrap();
        fs::write(dir.join("empty.txt"), b"").unwrap();
        assert_eq!(clear_zeroed_in(&dir, 8), 1);
        assert!(!dir.join("11HD3VK8").join("3c09[1]").exists());
        assert!(dir.join("11HD3VK8").join("4357[1]").exists() && dir.join("late.bin").exists() && dir.join("empty.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmatched_entries_get_a_route() {
        assert_eq!(arp_id(r"ARP\Machine\X86\Afterburner"), Some(("machine", true, "Afterburner")));
        assert_eq!(arp_id(r"ARP\User\X64\Riot Game Riot_Client."), Some(("user", false, "Riot Game Riot_Client.")));
        assert_eq!(arp_id(r"MSIX\AnthropicPBC.Claude_19.39161.1.0_x64__fnn82j28hfe8t"), None);
        assert_eq!(arp_id("Guru3D.Afterburner"), None);
        let mk = |key: &str, name: &str, publisher: &str, dir: &str| InstalledApp {
            name: name.into(),
            publisher: publisher.into(),
            dir: dir.into(),
            ..arp(key, "machine")
        };
        let mut apps = vec![
            mk("Afterburner", "MSI Afterburner 4.6.6", "MSI Co., LTD", r"C:\Program Files (x86)\MSI Afterburner"),
            mk("{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp", "NVIDIA App 11.0.9.603", "NVIDIA Corporation", ""),
            mk("{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.Driver", "NVIDIA Graphics Driver 621.47", "NVIDIA Corporation", ""),
            mk("Steam App 294100", "RimWorld", "Ludeon Studios", r"D:\SteamLibrary\steamapps\common\RimWorld"),
            mk("League of Legends", "League of Legends", "Riot Games, Inc", r"C:\Riot Games\League of Legends"),
            mk("Discord", "Discord", "Discord Inc.", ""),
            mk("Git_is1", "Git", "The Git Development Community", ""),
        ];
        apps[5].scope = "user".into();
        apps[5].squirrel = true;
        let rows: Vec<ListRow> = [
            r"ARP\Machine\X86\Afterburner",
            r"ARP\Machine\X64\{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.NvApp",
            r"ARP\Machine\X64\{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_Display.Dr…",
            r"ARP\Machine\X64\Steam App 294100",
            r"ARP\Machine\X64\League of Legends",
            r"ARP\User\X64\Discord",
            "Git.Git",
        ]
        .iter()
        .map(|id| ListRow { id: id.to_string(), ..Default::default() })
        .collect();
        assert_eq!(mark_unmatched(&mut apps, &rows), 6);
        let got: Vec<(&str, &str)> = apps.iter().map(|a| (a.no_update.as_str(), a.via.as_str())).collect();
        assert_eq!(got, [("other", ""), ("self", ""), ("driver", ""), ("launcher", "Steam"), ("launcher", "Riot Client"), ("self", ""), ("", "")]);
    }

    /// The 13900KS on 2026-12-18: Python 3.14.11 installed, winget's search listing 3.1 … 3.15.
    #[test]
    fn python_series_from_entry() {
        let app = |name: &str, publisher: &str| InstalledApp { name: name.into(), publisher: publisher.into(), ..Default::default() };
        let psf = "Python Software Foundation";
        assert_eq!(python_series(&app("Python 3.14.11 (64-bit)", psf)).as_deref(), Some("3.14"));
        assert_eq!(python_series(&app("Python 3.15.3 (32-bit)", psf)).as_deref(), Some("3.15-32"));
        // the bundle's parts, other makers' "Python" entries and the launcher are not series
        assert_eq!(python_series(&app("Python 3.14.11 Core Interpreter (64-bit)", psf)), None);
        assert_eq!(python_series(&app("Python 3.14.11 (64-bit)", "Anaconda, Inc.")), None);
        assert_eq!(python_series(&app("Python Launcher", psf)), None);
        assert_eq!(python_series(&app("Python 3 (64-bit)", psf)), None);
        let mut a = app("Python 3.14.11 (64-bit)", psf);
        a.scope = "user".into();
        assert_eq!(install_scope(&a), "user");
        a.all_users = true;
        assert_eq!(install_scope(&a), "machine");
    }

    #[test]
    fn python_new_major() {
        let f = &MAJOR_FAMILIES[0];
        let row = |name: &str, id: &str, version: &str| ListRow { name: name.into(), id: id.into(), version: version.into(), ..Default::default() };
        assert_eq!(family_series(f, "Python.Python.3.15"), Some("3.15"));
        assert_eq!(family_series(f, "python.python.3.9"), Some("3.9"));
        assert_eq!(family_series(f, "Python.Python.3.1…"), None);
        assert_eq!(family_series(f, "Python.PythonInstallManager"), None);
        assert_eq!(family_series(f, "Python.Launcher"), None);
        assert!(final_release("3.15.3") && !final_release("3.16.0a2") && !final_release("3.16.0rc1") && !final_release(""));
        let mut py = arp("{d1f21dba-55b1-4fea-9050-3934c955fe10}", "user");
        py.name = "Python 3.14.11 (64-bit)".into();
        py.version = "3.14.11150.0".into();
        let mut launcher = arp("{D1B258C8-2ADB-4A29-BE7D-CB07C1B92EE5}", "machine");
        launcher.name = "Python Launcher".into();
        let installed = vec![launcher, py];
        let listed = vec![
            row("Python 3.14.11 (64-bit)", "Python.Python.3.14", "3.14.11"),
            row("Python Install Manager", "Python.PythonInstallManager", "26.5.240.0"),
            row("Python Launcher", "Python.Launcher", "3.15.3"),
        ];
        let mut searched: Vec<ListRow> = ["3.13|3.13.17", "3.14|3.14.11", "3.1|3.1.4", "3.9|3.9.13", "3.15|3.15.3"]
            .iter()
            .map(|x| x.split_once('|').unwrap())
            .map(|(s, v)| row(&format!("Python {s}"), &format!("Python.Python.{s}"), v))
            .collect();
        let m = new_major_of(f, &installed, &listed, &searched).expect("3.15 is newer");
        assert_eq!((m.id.as_str(), m.name.as_str(), m.version.as_str(), m.old_series.as_str()), ("Python.Python.3.15", "Python 3.15", "3.15.3", "3.14"));
        assert_eq!((m.old_name.as_str(), m.scope.as_str(), m.key_name.as_str()), ("Python 3.14.11 (64-bit)", "user", "{d1f21dba-55b1-4fea-9050-3934c955fe10}"));
        // a preview of the next series doesn't count, the newest release still does
        searched.push(row("Python 3.16", "Python.Python.3.16", "3.16.0a2"));
        assert_eq!(new_major_of(f, &installed, &listed, &searched).map(|m| m.series), Some("3.15".into()));
        // 3.15 installed too: nothing to offer, also not for the older 3.14
        let mut both = listed.clone();
        both.push(row("Python 3.15.3 (64-bit)", "Python.Python.3.15", "3.15.3"));
        assert!(new_major_of(f, &installed, &both, &searched).is_none());
        // no Python installed: nothing
        assert!(new_major_of(f, &installed, &listed[1..], &searched).is_none());
        // the 9700X workstation (2026-12-23): 3.15.3 from the Python install manager, which winget
        // lists as Python.Python.3.14 ("> 3.14.11"), next to 3.14.11 from Python's installer
        let mut pym = arp("pymanager-pythoncore-3.15-64", "user");
        pym.name = "Python 3.15.3".into();
        pym.version = "3.15-64".into();
        pym.publisher = "Python Software Foundation".into();
        let mut seen = listed.clone();
        seen.push(row("Python 3.15.3", "Python.Python.3.14", "> 3.14.11"));
        let offer = |pym: InstalledApp| new_major_of(f, &[installed.clone(), vec![pym]].concat(), &seen, &searched).map(|m| m.series);
        assert_eq!(offer(pym.clone()), None);
        // only its entry is left: the folder is there, then deleted, then the uninstaller gone too
        let dir = std::env::temp_dir().join(format!("rw-python-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        pym.location = dir.to_string_lossy().into();
        assert_eq!(offer(pym.clone()), None);
        assert!(!python_there(&pym.location, ""), "a folder without python.exe");
        fs::write(dir.join("python.exe"), b"x").unwrap();
        assert!(python_there(&pym.location, "") && python_there("", &dir.join("python.exe").to_string_lossy()));
        fs::remove_dir_all(&dir).unwrap();
        assert!(!python_there(&pym.location, "") && !python_there(&pym.location, &dir.join("python.exe").to_string_lossy()) && !python_there("", ""));
        assert_eq!(offer(pym.clone()).as_deref(), Some("3.15"));
        assert_eq!(offer(InstalledApp { gone: true, location: String::new(), ..pym }).as_deref(), Some("3.15"));
        // entries that name no series of their own don't hide it
        let named = |name: &str| python_named_series(&InstalledApp { name: name.into(), publisher: "Python Software Foundation".into(), ..Default::default() });
        assert_eq!(named("Python 3.15.3").as_deref(), Some("3.15"));
        assert_eq!(named("Python 3.14.11 (64-bit)").as_deref(), Some("3.14"));
        assert_eq!(named("Python 3.13.2 (32-bit)").as_deref(), Some("3.13"));
        for other in ["Python 3.14.11 Documentation (64-bit)", "Python Launcher", "Python Install Manager", "Python 3", "Python 3.15.0a2"] {
            assert_eq!(named(other), None, "{other}");
        }
        assert_eq!(python_named_series(&InstalledApp { name: "Python 3.15.3".into(), publisher: "Someone".into(), ..Default::default() }), None);
    }

    /// The newer major versions a scan would show on this PC (`new_majors`), read-only.
    /// `cargo test --lib live_new_majors -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_new_majors() {
        let installed = installed_apps();
        for a in installed.iter().filter(|a| python_series(a).is_some()) {
            println!("{} · entry {} · installed for {}", a.name, a.scope, install_scope(a));
        }
        let rows = winget_list(None).expect("winget list");
        let t = Instant::now();
        let found = new_majors(&installed, &rows);
        println!("{} in {:?}", found.len(), t.elapsed());
        for m in &found {
            println!("{} {} ({}) over {} {} · entry {} {} · install scope {:?}", m.name, m.version, m.id, m.old_name, m.old_version, m.scope, m.key_name, m.install_scope);
        }
    }

    /// Which installed programs winget has no package for, how each gets its updates, and what the
    /// lookup by name finds. Changes nothing but the scan's own record of programs winget has no
    /// package for by name either (`winget-unmatched.json`, as a scan writes it).
    /// `cargo test --lib live_unmatched -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_unmatched() {
        let mut installed = installed_apps();
        let t = Instant::now();
        let rows = winget_list(None).expect("winget list");
        println!("winget list: {} rows in {:.1} s, {} cut short", rows.len(), t.elapsed().as_secs_f64(), rows.iter().filter(|r| r.id.ends_with('…') || r.name.ends_with('…')).count());
        let marked = mark_unmatched(&mut installed, &rows);
        let t = Instant::now();
        let (ups, complete) = resolve_unmatched(&mut installed);
        println!("marked {marked}, lookups took {:.1} s (all answered: {complete}), updates found: {:?}", t.elapsed().as_secs_f64(), ups.iter().map(|u| format!("{} {} -> {}", u.id, u.installed, u.available)).collect::<Vec<_>>());
        for a in installed.iter().filter(|a| !a.no_update.is_empty()) {
            println!("{:<9} {:<20} {} {}", a.no_update, a.via, a.name, a.version);
        }
    }

    /// Installed machine-wide MSI products whose registration is half gone (read-only).
    /// `cargo test --lib live_broken_msi -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_broken_msi() {
        for a in installed_apps() {
            if let Some(pkg) = broken_msi_cache(&a) {
                println!("{} {} {} -> {}", a.name, a.version, a.key_name, pkg.display());
            }
        }
    }

    /// `files_ahead` against a real exe (cmd.exe) under a made-up stale entry.
    #[test]
    #[ignore]
    fn live_files_ahead() {
        let exe = format!("{}\\System32\\cmd.exe", util::env("windir"));
        let v = exe_version(Path::new(&exe)).expect("cmd.exe version");
        println!("cmd.exe {v} / text {:?}", util::version_string(&exe, "ProductVersion"));
        let p = version_parts(&v).unwrap();
        let older = format!("{}.{}.{}", p[0], p[1], p[2] - 1);
        let newer = format!("{}.{}.{}", p[0], p[1], p[2] + 1);
        let mk = |ver: &str, date: &str| InstalledApp { version: ver.into(), install_date: date.into(), exe: exe.clone(), ..arp("{X}", "machine") };
        // the program updated itself past the offered version: hidden
        assert_eq!(files_ahead(&mk("10.0.1", "2001-01-01"), &older).as_deref(), Some(v.as_str()));
        // the offered version is newer than the files: offered
        assert_eq!(files_ahead(&mk("10.0.1", "2001-01-01"), &newer), None);
        // files written on or before the entry's day: no sign the program updated itself
        assert_eq!(files_ahead(&mk("10.0.1", "2099-01-01"), &older), None);
        assert_eq!(files_ahead(&mk("10.0.1", ""), &older), None);
    }

    /// The update list as the app's scan builds it (winget's rows after the registry checks). It
    /// writes to the log: point LOCALAPPDATA at a scratch folder.
    /// cargo test --lib live_app_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_app_scan() {
        let s = scan(&Settings::default());
        println!("{} installed, winget error {:?}", s.installed.len(), s.winget_error);
        for u in &s.updates {
            println!("{} | {} | {} -> {}", u.id, u.name, u.installed, u.available);
        }
        for x in &s.unchanged {
            println!("not offered ({}): {} | {} | {} -> {}", if x.kind.is_empty() { "installed once" } else { &x.kind }, x.id, x.name, x.installed, x.available);
        }
    }

    /// An "installer" that starts another one and exits at once (like the Visual Studio bootstrapper).
    #[test]
    #[ignore]
    fn live_install_watch() {
        let dir = std::env::temp_dir().join("rigwise-watch-test");
        let _ = fs::create_dir_all(&dir);
        let fake = dir.join("fake_setup.exe");
        fs::copy(r"C:\Windows\System32\PING.EXE", &fake).unwrap();
        let w = InstallWatch::start();
        std::thread::sleep(Duration::from_millis(500));
        let t = Instant::now();
        let st = Command::new("cmd.exe")
            .raw_arg(format!("/c start \"\" /b \"{}\" -n 6 127.0.0.1 >nul", fake.display()))
            .creation_flags(0x0800_0000)
            .status()
            .unwrap();
        assert!(st.success());
        println!("cmd exited after {:?}", t.elapsed());
        let left = w.wait(Instant::now() + Duration::from_secs(30), |n| println!("waiting for {n:?}"));
        println!("done waiting after {:?}", t.elapsed());
        drop(w);
        let _ = fs::remove_dir_all(&dir);
        assert!(left.is_empty());
        assert!(t.elapsed() >= Duration::from_secs(4));
    }

    #[test]
    fn install_process_tree() {
        // me (10) -> winget (20) -> vs_BuildTools (30, already gone) -> setup (40); 50 is unrelated,
        // 60 reuses an old pid of the tree but started before it
        let mut tree = HashMap::from([(10u32, 0u64)]);
        grow_tree(&mut tree, &[(20, 10, 100), (30, 20, 110)], 90);
        grow_tree(&mut tree, &[(40, 30, 120), (50, 7, 130), (20, 10, 100)], 90);
        assert!(tree.contains_key(&40));
        assert!(!tree.contains_key(&50));
        let mut t2 = HashMap::from([(10u32, 0u64), (30u32, 110u64)]);
        grow_tree(&mut t2, &[(60, 30, 105)], 90); // started before its "parent": a reused pid
        assert!(!t2.contains_key(&60));
        // child listed before its parent
        let mut t3 = HashMap::from([(10u32, 0u64)]);
        grow_tree(&mut t3, &[(40, 30, 120), (30, 20, 110), (20, 10, 100)], 90);
        assert_eq!(t3.len(), 4);
    }

    #[test]
    fn parses_upgrade_table() {
        let raw = "   - \r   \\ \rName                                Id                         Version        Available      Source\n---------------------------------------------------------------------------------------------------\nGit                                 Git.Git                    2.56.0.4       2.56.1.2       winget\n微信 WeChat                         Tencent.WeChat.Universal   4.1.13.65      4.2.1.52       winget\n2 upgrades available.\n\nThe following packages have an upgrade available, but require explicit targeting for upgrade:\nName      Id            Version Available Source\n------------------------------------------------\nFoo Bar   Foo.Bar       1.0     2.0       winget\n";
        let t = parse_tables(raw);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].1.len(), 3); // includes the "2 upgrades available." line (filtered later)
        assert_eq!(t[0].1[0]["Id"], "Git.Git");
        assert_eq!(t[0].1[1]["Id"], "Tencent.WeChat.Universal");
        assert_eq!(t[0].1[1]["Available"], "4.2.1.52");
        assert_eq!(t[0].1[2]["Id"], "");
        assert!(t[1].0);
        assert_eq!(t[1].1[0]["Id"], "Foo.Bar");
    }

    /// Headers in the Windows display language (if winget ignores --output-locale): columns by position.
    #[test]
    fn parses_localized_headers() {
        let zh = "名称                 ID                         版本           可用           源\n------------------------------------------------------------------------------------\n微信 WeChat          Tencent.WeChat.Universal   4.1.13.65      4.2.1.52       winget\n";
        let t = parse_tables(zh);
        assert_eq!(t[0].1[0]["Id"], "Tencent.WeChat.Universal");
        assert_eq!(t[0].1[0]["Name"], "微信 WeChat");
        assert_eq!(t[0].1[0]["Version"], "4.1.13.65");
        assert_eq!(t[0].1[0]["Available"], "4.2.1.52");
        assert_eq!(t[0].1[0]["Source"], "winget");
        let other = "Name      ID        Version Verfügbar Quelle\n----------------------------------------------\nGit       Git.Git   2.56.0  2.56.1    winget\n";
        let t = parse_tables(other);
        assert_eq!(t[0].1[0]["Id"], "Git.Git");
        assert_eq!(t[0].1[0]["Available"], "2.56.1");
        // `winget list` without an Available column
        let list = "Name ID      Version Quelle\n---------------------------\nGit  Git.Git 2.56.0  winget\n";
        let t = parse_tables(list);
        assert_eq!(t[0].1[0]["Source"], "winget");
        assert!(!t[0].1[0].contains_key("Available"));
    }

    /// winget's summary under a short table is no row of it, and rows with wide characters still are.
    #[test]
    fn a_summary_line_is_no_update() {
        let ups = |out: &str| upgrade_rows(out).0.into_iter().map(|u| u.id).collect::<Vec<_>>();
        let out = "Name Id      Version Available Source\r\n-------------------------------------\r\nGit  Git.Git 2.56.0  2.56.1    winget\r\n1 package(s) have pins that prevent upgrade. Use the 'winget pin' command to view and edit pins.\r\n";
        assert_eq!(ups(out), ["Git.Git"]);
        let zh = "名称 ID      版本   可用\r\n---------------------------\r\nGit  Git.Git 2.56.0 2.56.1\r\n微信 T.WeChat 4.0 4.1\r\n1 个包的 pin 需要先删除才能升级。\r\n"; // i18n-ignore
        assert_eq!(ups(zh)[0], "Git.Git");
        assert!(ups(zh).iter().all(|id| id.contains('.') && !id.contains(' ')), "{:?}", ups(zh));
        assert!(!runs_across("微信   Tencent.WeChat 4.0.1  4.1.2", &[0, 7, 22, 29]));
        // a character counted one too wide or too narrow
        assert!(!runs_across("Foo  Bar.Baz 1.0", &[0, 4, 12]) && !runs_across("Foo Bar.Baz 1.0", &[0, 5, 13]));
    }

    /// The texts of winget before 1.30 on a Chinese Windows (its own resource files, 1.29.290).
    #[test]
    fn winget_in_the_display_language() {
        assert_eq!(installer_exit_code("正在启动程序包安装...\r\n安装程序失败，退出代码为: 5\r\n"), Some(5));
        assert_eq!(installer_exit_code("安装程序失败，退出代码为：1603\r\n"), Some(1603));
        assert_eq!(installer_exit_code("Installer failed with exit code: 6\r\n12:30\r\nx: 7"), Some(6));
        assert_eq!(installer_exit_code("Started at 12:30\r\nhttps://example.com:443\r\n"), None);
        let show = "已找到 Git [Git.Git]\r\n版本: 2.56.1\r\n发布者: The Git Development Community\r\n主页: https://gitforwindows.org/\r\n安装程序:\r\n  安装程序类型： inno\r\n  安装程序 URL： https://github.com/x.exe\r\n";
        assert_eq!((shown_version(show, "Git.Git"), shown_type(show)), (Some("2.56.1".into()), Some("inno".into())));
        let en = "Found Git [Git.Git]\r\nVersion: 2.56.1\r\nInstaller:\r\n  Installer Type: inno\r\n";
        assert_eq!((shown_version(en, "Git.Git"), shown_type(en)), (Some("2.56.1".into()), Some("inno".into())));
        assert_eq!((shown_version("", "Git.Git"), shown_type("")), (None, None));
    }

    /// A WiX Burn bundle's entry is named "{GUID}" too, and a new bundle has a new one.
    #[test]
    fn burn_over_burn_is_the_same_kind() {
        let inst = |t: &str| InstallerInfo { itype: t.into(), ..Default::default() };
        let burn = InstalledApp { msi: false, ..arp("{A1B2C3D4-0000-0000-0000-000000000000}", "machine") };
        assert!(!installer_kind_changed(&inst("burn"), &burn) && installer_kind_changed(&inst("wix"), &burn));
        // PowerShell 7.7.1 comes as an app package only
        assert!(installer_kind_changed(&inst("msix"), &burn) && !same_kind("appx", &burn) && same_kind("inno", &burn) && !same_kind("zip:wix", &InstalledApp { msi: true, ..burn.clone() }));
        let msi = InstalledApp { msi: true, ..burn };
        assert!(installer_kind_changed(&inst("burn"), &msi) && !installer_kind_changed(&inst("msi"), &msi) && installer_kind_changed(&inst("msix"), &msi));
    }

    /// A setup bundle registers in the 32-bit view whatever it installs (names from the 13900KS).
    #[test]
    fn a_bundle_says_its_bits_only_in_its_name() {
        let a = |name: &str, key: &str, bits| InstalledApp { name: name.into(), x86: true, bits, msi: false, ..arp(key, "machine") };
        const KEY: &str = "{A1B2C3D4-0000-0000-0000-000000000000}";
        for (name, x86) in [
            ("Microsoft .NET Runtime - 8.0.34 (x64)", Some(false)),
            ("Microsoft .NET SDK 10.0.405 (x64)", Some(false)),
            ("PowerShell 7-x64", Some(false)),
            ("Python 3.14.11 (64-bit)", Some(false)),
            ("Microsoft Windows Desktop Runtime - 8.0.34 (x86)", Some(true)),
            ("Intel(R) Chipset Device Software", None),
            ("Windows Software Development Kit - Windows 10.0.26100.9457", None),
        ] {
            assert_eq!(app_is_x86(&a(name, KEY, 0)), x86, "{name}");
        }
        // what the exe says, and entries that are no bundle: as before
        assert_eq!(app_is_x86(&a("OBS Studio", "OBS Studio", 64)), Some(false));
        assert_eq!(app_is_x86(&a("Foo", KEY, 32)), Some(true));
        assert_eq!(app_is_x86(&a("Foo", "Foo", 0)), Some(true));
        assert_eq!(app_is_x86(&InstalledApp { x86: false, ..a("Foo (x86)", KEY, 32) }), Some(false));
        // the x86 installer never goes over an x64 one, and an unknown one is left to winget
        let inst = |arch: &str| InstallerInfo { itype: "burn".into(), arch: arch.into(), scope: "machine".into(), ..Default::default() };
        if util::is_admin() {
            let net = a("Microsoft .NET Runtime - 8.0.34 (x64)", KEY, 0);
            assert!(direct_install_ok(&inst("x64"), Some(&net)).is_ok() && direct_install_ok(&inst("x86"), Some(&net)).is_err());
            let chipset = a("Intel(R) Chipset Device Software", KEY, 0);
            assert!(direct_install_ok(&inst("x64"), Some(&chipset)).is_err() && direct_install_ok(&inst("x86"), Some(&chipset)).is_err());
        }
    }

    /// winget gives "ﾌﾟ" one column; two such marks pushed the name over the next column, the only
    /// row was dropped, and the page said that everything was up to date.
    #[test]
    fn half_width_kana_takes_one_column() {
        let out = "Name           Id         Version Available Source\r\n--------------------------------------------------\r\nCanon ﾌﾟﾘﾝﾀﾄﾞﾗｲﾊﾞ Canon.Test 1.0     1.1       winget\r\n1 upgrades available.\r\n";
        let (ups, tables) = upgrade_rows(out);
        assert!(tables);
        assert_eq!(ups.iter().map(|u| (u.id.as_str(), u.installed.as_str(), u.available.as_str())).collect::<Vec<_>>(), [("Canon.Test", "1.0", "1.1")]);
        // a table whose only row can't be read is still a table
        let (ups, tables) = upgrade_rows("Name Id  Version Available Source\r\n---------------------------------\r\nabcdefghijklmnopqrstuvwxyz\r\n");
        assert!(ups.is_empty() && tables);
    }

    /// App Installer before 1.30 prints its tables in the Windows display language. Whole lists of
    /// updates were dropped, and the page said that everything was up to date.
    #[test]
    fn reads_updates_in_every_language() {
        // laid out as winget does: a column is as wide as its longest cell, one space apart
        let table = |head: &[&str], rows: &[&[&str]], tail: &str| {
            let w = |s: &str| unicode_width::UnicodeWidthStr::width(s);
            let wide: Vec<usize> = (0..head.len()).map(|c| rows.iter().map(|r| w(r[c])).chain([w(head[c])]).max().unwrap()).collect();
            let line = |r: &[&str]| r.iter().zip(&wide).map(|(s, n)| format!("{s}{}", " ".repeat(n - w(s)))).collect::<Vec<_>>().join(" ").trim_end().to_string();
            let mut t = vec![line(head), "-".repeat(wide.iter().sum::<usize>() + wide.len() - 1)];
            t.extend(rows.iter().map(|r| line(r)));
            format!("{}\r\n{tail}\r\n", t.join("\r\n"))
        };
        let got = |out: &str| -> Vec<String> { super::upgrade_rows(out).0.iter().map(|u| format!("{} {} {} {}", u.id, u.installed, u.available, u.source)).collect() };
        let want = ["Git.Git 2.56.0 2.56.1.2 winget", "Mozilla.Firefox 140.0 141.0 winget"];
        for (head, tail) in [
            (["Name", "Id", "Version", "Available", "Source"], "2 upgrades available."),
            (["Name", "ID", "Version", "Verfügbar", "Quelle"], "2 Aktualisierungen verfügbar."),
            (["Nombre", "Id", "Versión", "Disponible", "Origen"], "2 actualizaciones disponibles."),
            (["Nom", "ID", "Version", "Disponible", "Source"], "2 mises à niveau disponibles."),
            (["Nome", "Id", "Versione", "Disponibile", "Origine"], "2 aggiornamenti disponibili."),
            (["Nome", "ID", "Versão", "Disponível", "Origem"], "2 atualizações disponíveis."),
            (["Имя", "ИД", "Версия", "Доступно", "Источник"], "Доступны обновления: 2."),
            (["名称", "ID", "版本", "可用", "源"], "2 升级可用。"),
            (["名稱", "識別碼", "版本", "可用", "來源"], "2 個可用的升級。"),
            (["名前", "ID", "バージョン", "利用可能", "ソース"], "2 アップグレードを利用できます。"),
            (["이름", "장치 ID", "버전", "사용 가능", "원본"], "2 업그레이드를 사용할 수 있습니다."),
        ] {
            let rows: &[&[&str]] = &[&["Git", "Git.Git", "2.56.0", "2.56.1.2", "winget"], &["Mozilla Firefox (x64 en-US)", "Mozilla.Firefox", "140.0", "141.0", "winget"]];
            assert_eq!(got(&table(&head, rows, tail)), want, "{head:?}");
            // one source only: winget leaves the empty Source column out
            let rows: Vec<&[&str]> = rows.iter().map(|r| &r[..4]).collect();
            assert_eq!(got(&table(&head[..4], &rows, tail)), want, "{head:?}, one source");
        }
        // `winget list` in Korean: no Available column
        let list = super::list_rows(&table(&["이름", "장치 ID", "버전", "원본"], &[&["Git", "Git.Git", "2.56.0", "winget"]], ""));
        assert_eq!((list[0].id.as_str(), list[0].version.as_str(), list[0].available.as_str(), list[0].source.as_str()), ("Git.Git", "2.56.0", "", "winget"));
        // a table nobody can read is told apart from no table at all
        let odd = super::upgrade_rows(&table(&["Aa", "Bb", "Cc", "Dd"], &[&["Git", "Git.Git", "2.56.0", "2.56.1"]], ""));
        assert!(odd.0.is_empty() && odd.1);
        assert!(!super::upgrade_rows("No installed package found matching input criteria.\r\n").1);
    }

    /// winget ends with 0 when it couldn't search its own source, and only this line says so.
    #[test]
    fn a_source_that_was_not_searched() {
        use super::winget_source_failed;
        for l in [
            "Failed when searching source; results will not be included: winget",
            "Errore durante la ricerca nell'origine; i risultati non verranno inclusi: 'winget'",
            "搜索源时失败;结果将不包括在内： winget",
            "원본을 검색하는 동안 실패했습니다. 결과가 포함되지 않습니다. winget",
        ] {
            assert!(winget_source_failed(&format!("   - \r{l}\r\nNo installed package found matching input criteria.\r\n")), "{l}");
        }
        assert!(!winget_source_failed("Failed when searching source; results will not be included: msstore\r\n"));
        // the source's last copy was used
        assert!(!winget_source_failed("Failed in attempting to update the source: winget\r\n"));
        // the last copy of the source: a list, but not the newest versions
        for l in super::SOURCE_STALE {
            assert!(super::winget_source_stale(&format!("   - \r{l} winget\r\nName Id Version Available\r\n")), "{l}");
            assert!(!super::winget_source_stale(&format!("{l} msstore\r\n")) && !winget_source_failed(&format!("{l} winget\r\n")), "{l}");
        }
        assert!(!winget_source_failed("Git Git.Git 2.56.0 2.56.1.2 winget\r\n"));
    }

    #[test]
    fn installer_failed_text() {
        let out = "Found Git [Git.Git] Version 2.56.1.2\r\nStarting package install...\r\n  ██████ 100%\rInstaller failed with exit code: 5\r\n";
        let t = winget_error_text(0x8A150006, out, "");
        assert!(t.contains("退出码 5") && t.contains("正在运行"), "{t}");
        assert!(!winget_error_text(0x8A150006, "", "").contains("退出码"));
        assert_eq!(winget_error_text(0x8A150105, "", ""), "磁盘空间不足");
        assert_eq!(http_status(0x80190193), Some(403));
        assert_eq!(http_status(0x80190194), Some(404));
        assert_eq!(http_status(0x8A150008), None);
        assert_eq!(http_status(0x80190000), None);
        assert!(winget_error_text(0x80190193, "0x80190193 : Forbidden (403).", "Intel.IntelExtremeTuningUtility").contains("HTTP 403"));
        assert!(winget_error_text(0x8A15007D, "", "Gyan.FFmpeg").contains("winget upgrade --id Gyan.FFmpeg -e"));
        // 9800X3D, 2026-12-21: OpenAL's site doesn't resolve, Windows Terminal's GitHub dependency can't connect
        let t = winget_error_text(0x80072EE7, "0x80072ee7 : The server name or address could not be resolved", "CreativeTechnology.OpenAL");
        assert!(t.contains("域名") && t.contains("0x80072EE7"), "{t}");
        let t = winget_error_text(0x8A150068, "0x80072efd : A connection with the server could not be established", "Microsoft.WindowsTerminal");
        assert!(t.contains("服务器") && t.contains("0x80072EFD") && !t.contains("域名"), "{t}");
        assert_eq!(net_error(0x8A150068, "Installer failed"), None);
        assert!(!winget_error_text(0x8A15007D, "", "").contains("--id"));
    }

    #[test]
    #[ignore]
    /// INSTALLS SOFTWARE. RIGWISE_UPDATE_ID=<winget id>: scan, then update that one package through
    /// update_one with every check, as the 更新 button does (held versions need the approval the app
    /// stores). Used on 2026-12-17 for GitHub CLI, a "current user only" zip that winget refuses to
    /// update from an elevated process, to check the normal-rights retry.
    fn live_update_one() {
        let id = std::env::var("RIGWISE_UPDATE_ID").expect("RIGWISE_UPDATE_ID");
        let s = crate::settings::load();
        let scan = super::scan(&s);
        let u = scan.updates.iter().find(|u| u.id == id).expect("no update offered for that id");
        let arp = scan.installed.iter().find(|a| a.update_id.as_deref() == Some(id.as_str()));
        println!("{} {} -> {} (scope {:?})", u.id, u.installed, u.available, arp.map(|a| a.scope.as_str()));
        let (r, stop) = super::update_one(u, arp, &s, &crate::progress::Reporter::silent("apps"));
        println!("ok {} verified {} stop {stop}: {}", r.ok, r.verified, r.message);
        for c in &r.checks {
            println!("  {c:?}");
        }
        assert!(r.ok, "{}", r.message);
    }

    /// `prepare` for a package that isn't installed (VLC by default, `RIGWISE_PREPARE_ID`):
    /// download with progress through the pseudo console, then every check, nothing installed.
    /// With `RIGWISE_PREPARE_STOP=<seconds>` it is stopped after that time, as 停止 does, and the
    /// half-done download must be gone. `RIGWISE_PREPARE_OVER=<name>` takes the installed program
    /// of that name (or name and version) as the copy to update, which decides scope and 32/64-bit:
    /// Microsoft.DotNet.Runtime.8 over "Microsoft .NET Runtime - 8.0.34 (x64)".
    /// `cargo test --lib live_prepare -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_prepare() {
        let id = std::env::var("RIGWISE_PREPARE_ID").unwrap_or_else(|_| "VideoLAN.VLC".into());
        let stop_after = std::env::var("RIGWISE_PREPARE_STOP").ok().and_then(|v| v.parse::<f64>().ok());
        let mut s = crate::settings::load();
        // a fixed old version needs no waiting time; the newest may not be old enough
        s.release_wait = false;
        let u = AppUpdate { id: id.clone(), name: id.clone(), installed: "0".into(), available: String::new(), source: "winget".into(), ..Default::default() };
        let over = std::env::var("RIGWISE_PREPARE_OVER").ok().map(|n| installed_apps().into_iter().find(|a| a.name == n || format!("{} {}", a.name, a.version) == n).expect("not installed"));
        let t0 = Instant::now();
        let p = prepare(&u, over.as_ref(), &s, &crate::progress::Reporter::silent("apps"), &|| stop_after.is_some_and(|t| t0.elapsed().as_secs_f64() > t));
        println!("{:.1}s finished {} cancelled {}: {}", t0.elapsed().as_secs_f64(), p.finished, p.res.cancelled, p.res.message);
        println!("run directly: {:?}, other kind: {:?}", p.direct.as_ref().map(|i| (&i.itype, &i.arch, &i.scope, &i.version)), p.kind_change);
        if let Some(i) = &p.direct {
            println!("command line: {}", installer_args(i, "x", i.itype.split(':').next().unwrap_or(""), i.itype.split(':').nth(1).unwrap_or(&i.itype), "l.log"));
        }
        println!("for every user: {:?}, product codes {:?}", p.every_user, p.product_codes);
        println!("files: {:?}", fs::read_dir(&p.work).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>()).unwrap_or_default());
        for c in &p.res.checks {
            println!("  {c:?}");
        }
        let temp = PathBuf::from(util::env("TEMP")).join("WinGet");
        let left: Vec<String> = fs::read_dir(&temp).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| is_temp_dir_of(n, &id)).collect()).unwrap_or_default();
        println!("winget temp folders left: {left:?}");
        if stop_after.is_some() {
            assert!(p.finished && p.res.cancelled, "not stopped");
            assert!(!p.work.exists(), "download folder left");
        } else {
            assert!(!p.finished, "{}", p.res.message);
            assert!(p.work.exists());
        }
        p.discard();
    }

    #[test]
    fn installer_args_add_the_upgrade_switches() {
        // Visual Studio Community 18.13.2's manifest (microsoft/winget-pkgs), with our --norestart
        let vs = InstallerInfo {
            itype: "exe".into(),
            silent: "--quiet".into(),
            custom: "--wait --campaign \"winget\" --norestart".into(),
            upgrade: "update".into(),
            ..Default::default()
        };
        assert_eq!(super::installer_args(&vs, "x.exe", "exe", "exe", "l.log"), "--quiet --wait --campaign \"winget\" --norestart update");
        let inno = InstallerInfo { itype: "inno".into(), ..Default::default() };
        assert_eq!(super::installer_args(&inno, "x.exe", "inno", "inno", "l.log"), "/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=\"l.log\"");
        let msi = InstallerInfo { itype: "msi".into(), upgrade: "REINSTALL=ALL".into(), ..Default::default() };
        assert_eq!(super::installer_args(&msi, "a b.msi", "msi", "msi", "l.log"), "/i \"a b.msi\" /quiet /norestart REINSTALL=ALL /l*v \"l.log\"");
    }

    #[test]
    fn asked_again_until_there_is_an_answer() {
        let mut n = 0;
        let a = super::ask_until(|| { n += 1; if n < 3 { vec![] } else { vec![n] } }, |x: &[i32]| !x.is_empty(), 5, std::time::Duration::ZERO);
        assert_eq!((a, n), (vec![3], 3));
        // no answer at all: the first try and two more
        n = 0;
        assert!(super::ask_until(|| { n += 1; Vec::<i32>::new() }, |x| !x.is_empty(), 2, std::time::Duration::ZERO).is_empty());
        assert_eq!(n, 3);
    }

    #[test]
    fn an_msi_over_a_copy_for_every_user_goes_in_for_every_user() {
        // made-up product codes: no registration, so the uninstall entry decides
        let all = arp("{00000000-1111-2222-3333-444444444444}", "machine");
        let one = arp("{00000000-1111-2222-3333-444444444444}", "user");
        let launcher = InstallerInfo { itype: "wix".into(), scope: "machine".into(), ..Default::default() };
        assert_eq!(super::every_user_switch(&launcher, &all), Some("ALLUSERS=1"));
        assert_eq!(super::every_user_switch(&launcher, &one), None);
        assert_eq!(super::every_user_switch(&InstallerInfo { custom: "allusers=2 MSIINSTALLPERUSER=1".into(), ..launcher.clone() }, &all), None);
        assert_eq!(super::every_user_switch(&InstallerInfo { scope: "user".into(), ..launcher.clone() }, &all), None);
        assert_eq!(super::every_user_switch(&InstallerInfo { itype: "burn".into(), ..launcher.clone() }, &all), None);
        assert!(!super::only_for_one_user(&all, &["{00000000-1111-2222-3333-555555555555}".into()]));
    }

    /// For whom Windows Installer keeps the MSI products of this PC (read-only).
    #[test]
    #[ignore]
    fn live_msi_users() {
        let apps = installed_apps();
        let msi: Vec<_> = apps.iter().filter(|a| a.msi).collect();
        let users = |a: &InstalledApp| super::msi_users(&a.key_name);
        println!("{} MSI entries, {} for every user, {} in neither place", msi.len(), msi.iter().filter(|a| users(a).0).count(), msi.iter().filter(|a| users(a) == (false, false)).count());
        for a in msi.iter().filter(|a| users(a).1 || a.name == "Python Launcher") {
            println!("{} {} · entry {} · {:?} · for every user {}", a.name, a.version, a.scope, users(a), super::for_every_user(a));
        }
        for old in msi.iter().filter(|a| a.name == "Python Launcher") {
            let other: Vec<String> = msi.iter().filter(|a| a.name == old.name).map(|a| a.key_name.clone()).collect();
            println!("{} updated, the others its new version: only for one user {}", old.version, super::only_for_one_user(old, &other));
        }
    }

    #[test]
    fn winget_temp_folders() {
        assert!(is_temp_dir_of("Microsoft.Edge.131.0.2903.70", "Microsoft.Edge"));
        assert!(is_temp_dir_of("microsoft.edge", "Microsoft.Edge"));
        assert!(is_temp_dir_of("Microsoft.Edge_131.0", "Microsoft.Edge"));
        assert!(!is_temp_dir_of("Microsoft.EdgeWebView2Runtime.131.0.2903.70", "Microsoft.Edge"));
        assert!(!is_temp_dir_of("Microsoft.Edge.Dev.132.0.1", "Microsoft.Edge"));
        assert!(!is_temp_dir_of("Microsoft.Edge.", "Microsoft.Edge"));
    }

    fn arp(key: &str, scope: &str) -> InstalledApp {
        InstalledApp {
            name: "X".into(),
            version: "1".into(),
            publisher: String::new(),
            location: String::new(),
            install_date: String::new(),
            size: 0,
            scope: scope.into(),
            x86: false,
            bits: 0,
            dir: String::new(),
            key_name: key.into(),
            msi: is_guid_key(key),
            update_id: None,
            exe: String::new(),
            removable: true,
            gone: false,
            ..Default::default()
        }
    }

    #[test]
    fn old_version_from_windows_list() {
        let u = AppUpdate {
            id: "Python.Launcher".into(),
            name: "Python Launcher".into(),
            installed: "< 3.15.2".into(),
            available: "3.15.3".into(),
            source: "winget".into(),
            publisher: String::new(),
            scope: String::new(),
            ignored: false,
        };
        let a = InstalledApp { name: "Python Launcher".into(), version: "3.14.10150.0".into(), ..arp("{E0E69DA9}", "machine") };
        assert_eq!(shown_old_version(&u, Some(&a)), "3.14.10150.0");
        assert_eq!(shown_old_version(&u, None), "< 3.15.2");
        let plain = AppUpdate { installed: "2.101.0".into(), ..u.clone() };
        assert_eq!(shown_old_version(&plain, Some(&a)), "2.101.0");
        assert!(winget_range("> 1.0") && !winget_range("1.0"));
    }

    #[test]
    fn side_by_side_major_versions() {
        let app = |key: &str, name: &str, version: &str| InstalledApp {
            name: name.into(),
            version: version.into(),
            publisher: "MariaDB Corporation Ab".into(),
            ..arp(key, "machine")
        };
        let u = AppUpdate {
            id: "MariaDB.Server".into(),
            name: "MariaDB 12.3 (x64)".into(),
            installed: "12.3.2.0".into(),
            available: "13.1.2.0".into(),
            source: "winget".into(),
            publisher: String::new(),
            scope: String::new(),
            ignored: false,
        };
        let old = app("{A}", "MariaDB 12.3 (x64)", "12.3.2.0");
        let new = app("{B}", "MariaDB 13.1 (x64)", "13.1.2.0");
        assert!(newer_copy_installed(&u, &old, &[old.clone(), new.clone()]));
        assert!(!newer_copy_installed(&u, &old, &[old.clone()]));
        // another product of the same publisher with that version number doesn't count
        let other = app("{C}", "HeidiSQL", "13.1.2.0");
        assert!(!newer_copy_installed(&u, &old, &[old.clone(), other]));
    }

    #[test]
    fn msix_bundle_gets_its_extension_back() {
        use super::name_bundle;
        let dir = std::env::temp_dir().join(format!("rigwise-bundle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, inside: &str| {
            let p = dir.join(name);
            std::fs::write(&p, [vec![0u8; 300 * 1024], inside.as_bytes().to_vec(), vec![0u8; 100]].concat()).unwrap();
            p
        };
        let named = name_bundle(file("a.msix", "AppxMetadata/AppxBundleManifest.xml"));
        assert_eq!(named, dir.join("a.msixbundle"));
        assert!(named.is_file() && !dir.join("a.msix").exists());
        assert_eq!(name_bundle(file("b.appx", "AppxMetadata/AppxBundleManifest.xml")), dir.join("b.appxbundle"));
        // a single package, and other installers, keep their names
        let single = file("c.msix", "AppxManifest.xml");
        assert_eq!(name_bundle(single.clone()), single);
        let exe = file("d.exe", "AppxMetadata/AppxBundleManifest.xml");
        assert_eq!(name_bundle(exe.clone()), exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn direct_install_type_must_match() {
        let guid = "{23170F69-40C1-2702-2409-000001000000}";
        assert!(is_guid_key(guid));
        assert_eq!(packed_guid("{BCCBDF6A-9448-4838-944B-2CB9539D572E}").as_deref(), Some("A6FDBCCB8449838449B4C29B35D975E2"));
        assert_eq!(packed_guid("{89f38cab-6a94-4b76-9839-0af9118c1e8e}").as_deref(), Some("BAC83F9849A667B48993A09F11C8E1E8"));
        assert_eq!(packed_guid("7-Zip"), None);
        assert!(!is_guid_key("7-Zip"));
        assert!(!is_guid_key("{23170F69-40C1-2702-2409-000001000000}_is1"));
        let msi = InstallerInfo { itype: "msi".into(), scope: "user".into(), ..Default::default() };
        let inno = InstallerInfo { itype: "inno".into(), scope: "user".into(), ..Default::default() };
        // MSI entry + MSI download, exe entry + exe download: fine
        assert!(direct_install_ok(&msi, Some(&arp(guid, "user"))).is_ok());
        assert!(direct_install_ok(&inno, Some(&arp("Foo_is1", "user"))).is_ok());
        // mixed kinds would install side by side: let winget do it
        assert!(direct_install_ok(&msi, Some(&arp("Foo_is1", "user"))).is_err());
        assert!(direct_install_ok(&inno, Some(&arp(guid, "user"))).is_err());
        // a product-code match settles it
        let inno_pc = InstallerInfo { product_codes: vec![guid.into()], ..inno };
        assert!(direct_install_ok(&inno_pc, Some(&arp(guid, "user"))).is_ok());
    }

    #[test]
    fn winget_that_never_ran() {
        use super::{winget_error_text, winget_never_ran, winget_retry, WINGET_NO_LOG};
        use std::time::Duration;
        let quick = Duration::from_millis(60);
        // what the 9700X workstation got (2026-12-18): the code, nothing printed
        assert!(winget_never_ran(Some(WINGET_NO_LOG), "", quick));
        assert!(winget_never_ran(Some(WINGET_NO_LOG), "\r - \r \\ \r", quick));
        assert!(!winget_never_ran(Some(WINGET_NO_LOG), "Found GitHub Copilot CLI [GitHub.Copilot]", quick));
        assert!(!winget_never_ran(Some(WINGET_NO_LOG), "", Duration::from_secs(30)));
        assert!(!winget_never_ran(Some(0x8A15007D), "", quick));
        assert!(!winget_never_ran(None, "", quick));
        assert!(!winget_error_text(WINGET_NO_LOG, "", "GitHub.Copilot").contains("0x8A150001："));
        assert!(winget_error_text(0x8A15FFFF, "", "x").ends_with("8A15FFFF"));
        assert!(winget_error_text(0x8A15FFFF, "boom\n", "x").ends_with("boom"));

        let out = |code: u32, text: &str| crate::util::CmdOut { code: Some(code as i32), stdout: text.into(), stderr: String::new(), timed_out: false };
        // runs once more after such an exit, and the starts are spaced out
        let calls = std::cell::Cell::new(0);
        let t = std::time::Instant::now();
        let o = winget_retry(|| {
            calls.set(calls.get() + 1);
            Ok(if calls.get() == 1 { out(WINGET_NO_LOG, "") } else { out(0, "ok") })
        })
        .unwrap();
        assert_eq!((calls.get(), o.code_u32()), (2, Some(0)));
        assert!(t.elapsed() >= Duration::from_millis(300));
        // only once, and never after a real answer
        calls.set(0);
        assert_eq!(winget_retry(|| { calls.set(calls.get() + 1); Ok(out(WINGET_NO_LOG, "")) }).unwrap().code_u32(), Some(WINGET_NO_LOG));
        assert_eq!(calls.get(), 2);
        calls.set(0);
        assert_eq!(winget_retry(|| { calls.set(calls.get() + 1); Ok(out(0x8A15007D, "The requested operation is not permitted")) }).unwrap().code_u32(), Some(0x8A15007D));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn winget_starts_spaced() {
        let t = std::time::Instant::now();
        super::winget_start_gap();
        super::winget_start_gap();
        assert!(t.elapsed() >= super::WINGET_START_GAP);
    }
}
