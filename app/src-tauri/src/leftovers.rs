//! 卸载残留 (卸载软件 page): what a program RigWise uninstalled left behind, found from the folders
//! it lived in, listed, and removed only on the user's click.
//!
//! The maintainer asked for it on 2026-12-19, after Alibaba's Quark browser (夸克, a per-user
//! Chromium browser that had started at every logon on the BD790i) was uninstalled through 卸载:
//! its own uninstaller removed the program folder and its entry and left 530 MB of browser data in
//! `%LOCALAPPDATA%\Quark`, its updater (`%LOCALAPPDATA%\QuarkUpdater`, updater.exe still there), the
//! updater's hourly logon task, a Run entry, two StartupApproved values, 26 ProgIDs and protocols
//! (QuarkHTM, 22 × QuarkHTM.<audio type>, qkclouddrive, ChromiumPDF with quark.exe's icon …),
//! the updater's 4 COM servers, 29 type libraries and 29 interfaces, App Paths\quark.exe,
//! `HKCU\Software\QuarkUpdater` and some MuiCache / association-toast / "Open with" values. Before
//! this, RigWise never deleted a program's files or keys itself and left such leftovers to the
//! registry page, which only knows entries pointing at something already gone.
//!
//! How leftovers are found (`find`): every uninstall through RigWise is remembered for 90 days
//! (`uninstalled.json` in `util::private_dir()`: the elevated app only trusts its admin-only copy)
//! with the folders its entry named, as Windows resolves them (`canon`: full path, long names, no
//! `.` / `..`). Its own folders are the install folder and the uninstaller's and exe's folders
//! inside it (all of them only when the entry named no install folder): an uninstaller elsewhere is
//! often shared (Adobe's `Common Files\Adobe\…\HDBox\Uninstaller.exe`). Folders directly under the
//! usual roots whose name is the install folder's or starts with it (5 characters or more: Quark →
//! QuarkUpdater) or is that name without its version numbers (`CCleaner 7` → `CCleaner`),
//! Vendor\Product twins of the install folder in the other roots, and there the Vendor folder
//! itself when the entry's publisher is that name (`ProgramData\Piriform` beside
//! `Program Files\Piriform\CCleaner 7`) are the places beside it (an empty one is not listed),
//! skipped when another installed program or publisher has that name or the name starts one of
//! theirs (`%APPDATA%\Opera Software` also holds Opera GX). Folders the uninstaller itself queued for
//! deletion at the restart that will stay because they hold files it didn't queue (`queued`,
//! CCleaner 7's `ProgramData\Piriform` with Icarus' logs) are its own folders too. A folder that holds or sits
//! inside an installed program's folder is never a place: install folders, every entry's
//! uninstaller and icon folders, hidden ones too (`apps::entry_dirs`: Intel ME Components'
//! `ProgramData\Intel Package Cache {…}`), and Windows Installer's component folders; nor is a
//! shared folder (`apps::is_shared_dir`). A leftover is then anything that points only into those places:
//! COM servers, type libraries and their interfaces, ProgIDs and protocols whose every command and
//! icon is there (or whose CLSID is a removed one), "Open with" and association-toast values naming
//! those ProgIDs, App Paths, Run values and their StartupApproved switches, default-program
//! registrations, MuiCache names, `Software\<folder name>` keys, scheduled tasks, shortcuts, and
//! (machine-wide programs only) services and drivers; a task only when every action runs from there.
//! A driver is a package in Windows' driver store that was installed from inside those places
//! (`OemPath` in Windows' driver database), and only while nothing but software-made devices
//! (`ROOT\…`: a virtual sound card or network adapter) uses it (`may_go`). Voicemod's uninstaller
//! left its virtual sound card's driver running, and the card said there was nothing left (9800X3D,
//! 2026-12-23). Paths are
//! read as Windows reads their text (`target_of`: `..` resolved, a stream name never inside). What
//! only the places beside the program's own folders name is listed unticked (`why` "beside"), and so
//! is the program's own folder outside the usual roots with everything pointing into it (`why`
//! "odd": Downloads, the desktop, C:\Tools). A key of Windows' own (http, https, mailto, htmlfile …,
//! `WINDOWS_CLASSES`), one holding more than a ProgID's usual values and subkeys (`own_shape`) or
//! one whose verb or CLSID names a COM class that isn't one of the removed ones (a verb with only
//! `DelegateExecute` runs that class) is never deleted whole: only its `shell\<verb>`, `DefaultIcon`,
//! `Application` or `CLSID` subkey that points there, unticked (`why` "shared"), and a verb naming
//! another program's handler is kept. An interface goes only when its proxy is a removed class or
//! one of Windows' own (`system_class`): otherwise another program registered it too.
//! A per-user program's leftovers are looked for in the
//! user's own folders, HKCU and tasks the user may change only: its entry was writable by any
//! program of the user, so it must not be able to aim the elevated app at machine-wide places.
//!
//! How they go (`clean`): registry items are exported to a .reg file first (registry.rs's backup
//! folder, so the registry page lists the backup and restores it), tasks are exported as XML into
//! the same backup and restored with schtasks, services are exported and deleted through the
//! service manager only when stopped, a driver's devices are removed and then its package (pnputil,
//! no backup: installing the program again brings it back), and folders and shortcuts go to the Recycle Bin (Windows
//! asks first when one is too big for it). In the elevated app, files in the user's profile are
//! recycled by a normal-rights copy of RigWise (`--recycle`, through `elevation::run_as_user`),
//! so a junction a normal-rights program put in place can't turn the elevated app's move against
//! another folder; elsewhere (Program Files, ProgramData) the elevated app opens every folder above
//! the item without delete sharing, so none can be renamed or swapped while it works, and checks
//! that neither they nor the item is a link and that the item's real path is the listed one
//! (`recycle_checked`). Everything is looked for again right before it goes: only what is still
//! found and was ticked in the window is touched, after one restore point that the backend decides
//! on (`clean`'s callback). A restore by the elevated app brings a task back, or imports a .reg file
//! with an HKLM service, COM server, type library or App Paths entry (`programs_in_reg`), only when
//! the folder of the program it runs or loads exists and is admin-only (`admin_folder`); otherwise
//! a task is recreated with the desktop user's rights (which fails for a SYSTEM task) and the .reg
//! file is left out, and the result says so: the folder may be in the Recycle Bin and could be put
//! back with other files in it, so the note says to restore it from there first.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::*;

use crate::apps;
use crate::oldboard;
use crate::oldgpu;
use crate::orphans;
use crate::progress::Reporter;
use crate::registry::{self, RegIssue};
use crate::util::{self, log};

/// A program RigWise uninstalled.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Removed {
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    /// "machine" or "user", from where its uninstall entry was
    pub scope: String,
    /// its install folder and the folders of its uninstaller and its own exe that lie inside it (or
    /// all of them when the entry named no install folder), with long names
    pub dirs: Vec<String>,
    /// the install folder alone ("" when the entry named none): a folder of `dirs` outside it never
    /// counts, also for records written before that rule
    #[serde(default)]
    pub install: String,
    /// file name of its own exe ("quark.exe"), "" if none
    #[serde(default)]
    pub exe: String,
    /// local time of the uninstall, "2026-12-19 01:12"
    pub when: String,
    /// folders its uninstaller queued for deletion at the next restart that will stay, because
    /// they hold files it didn't queue (`uninstall::at_restart`'s `stays`), with long names
    #[serde(default)]
    pub queued: Vec<String>,
    /// items the 卸载残留 card cleaned for it so far: a later look that finds nothing must not credit
    /// its uninstaller. CCleaner 7's card said "its uninstaller cleaned up after itself" after a
    /// restart of RigWise, though the card had cleaned its two leftovers (9800X3D, 2026-12-20)
    #[serde(default)]
    pub cleaned: usize,
}

impl Removed {
    fn key(&self) -> String {
        hash(&format!("{}|{}", self.name, self.when))
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Leftover {
    pub id: String,
    /// folder | file, light (`orphans.rs` only) | shortcut | task | service | driver | device (`oldgpu.rs`
    /// and `oldboard.rs` only) | key | value
    pub kind: String,
    /// how the window groups it: folder | file | light | shortcut | task | service | driver | device | startup | assoc | com | settings
    pub group: String,
    /// folder or file path, full registry key, task path, service name, a driver's published name (oem43.inf),
    /// a lighting part's id or a device's instance ID
    pub path: String,
    pub value: Option<String>,
    /// what it points at (a file in the program's places, a removed ProgID or CLSID), "" for folders;
    /// for a driver its devices' names and its own INF: "Voicemod (voicemodvad.inf)", for a lighting part or a device its name
    pub target: String,
    pub size: u64,
    pub files: u64,
    /// ticked when the window shows it: what the program's own folders name, nothing found only
    /// through the folders beside them, never a Windows or shared key's part
    pub default_on: bool,
    /// why it isn't ticked (`WHY`): "odd" (the program's own folder is not in a usual place such as
    /// Program Files or %LOCALAPPDATA%: Downloads, the desktop, C:\Tools), "beside" (found only
    /// through a folder beside the program's that carries its name, which may be another
    /// program's), "shared" (part of a Windows or shared key), "maker" (a driver from the program's
    /// folder that another company made), "sibling" (one of the program's own maker, whose other
    /// programs may use it too), ""
    pub why: String,
    /// needs administrator rights: HKLM, services, files outside the user's profile, tasks the user can't change
    pub admin: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct LeftoverSet {
    pub key: String,
    pub name: String,
    pub when: String,
    pub items: Vec<Leftover>,
    /// items the card cleaned before (`Removed.cleaned`)
    pub cleaned: usize,
    /// ASUS's leftovers that no uninstall through RigWise is known for (`orphans.rs`): `when` is ""
    pub orphans: Option<orphans::Orphans>,
    /// a graphics card that was taken out (`oldgpu.rs`): `when` is "" then too
    pub old_card: Option<oldgpu::OldCard>,
    /// a mainboard this Windows ran on before (`oldboard.rs`): `when` is "" then too
    pub old_board: Option<oldboard::OldBoard>,
}

/// What the user did with a card of its own (`oldgpu.rs`, `oldboard.rs`), in a file of `util::private_dir()`.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Kept {
    /// 不用了 was clicked for this (the graphics card's or the boards' name)
    #[serde(default)]
    pub(crate) hidden: Option<String>,
    /// items removed so far, and when last ("2026-12-26 02:05")
    #[serde(default)]
    cleaned: usize,
    #[serde(default)]
    when: String,
}

impl Kept {
    pub(crate) fn load(file: &str) -> Kept {
        util::private_dir().and_then(|d| fs::read_to_string(d.join(file)).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn change(file: &str, f: impl FnOnce(&mut Kept)) {
        let mut k = Kept::load(file);
        f(&mut k);
        let saved = util::private_dir().map(|d| util::write_atomic(&d.join(file), serde_json::to_string_pretty(&k).unwrap_or_default()));
        if let Some(Err(e)) = saved {
            log(&format!("{file}: the state wasn't saved: {e}"));
        }
    }

    pub(crate) fn hide(file: &str, what: &str) {
        Kept::change(file, |k| k.hidden = Some(what.to_string()));
    }

    pub(crate) fn note_cleaned(file: &str, n: usize) {
        Kept::change(file, |k| {
            k.cleaned += n;
            k.when = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        });
    }

    /// How many items went within the last day: the card says so even when nothing is left to list.
    pub(crate) fn cleaned_lately(file: &str) -> usize {
        let k = Kept::load(file);
        let day_ago = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d %H:%M").to_string();
        if k.when >= day_ago { k.cleaned } else { 0 }
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CleanResult {
    /// items removed (registry, tasks, services) or moved to the Recycle Bin (folders, shortcuts)
    pub done: usize,
    pub failed: usize,
    pub recycled: usize,
    /// a driver (or what a lighting part's uninstaller had to leave) is gone for good only after a restart
    pub reboot: bool,
    /// the registry backup folder ("" when nothing needed one)
    pub backup: String,
    pub messages: Vec<String>,
    /// what a new look still finds for this program
    pub left: usize,
}

fn hash(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.to_lowercase());
    hex::encode(&h.finalize()[..8])
}

// ------------------------------------------------------------------ the record of uninstalls

const KEEP_DAYS: i64 = 90;
static LOCK: Mutex<()> = Mutex::new(());

fn records_file() -> Option<PathBuf> {
    util::private_dir().map(|d| d.join("uninstalled.json"))
}

fn load() -> Vec<Removed> {
    let Some(f) = records_file() else { return vec![] };
    let list: Vec<Removed> = fs::read_to_string(f).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let cut = (chrono::Local::now() - chrono::Duration::days(KEEP_DAYS)).format("%Y-%m-%d %H:%M").to_string();
    list.into_iter().filter(|r| r.when >= cut).collect()
}

fn save(list: &[Removed]) {
    if let (Some(f), Ok(t)) = (records_file(), serde_json::to_string_pretty(list)) {
        let _ = util::write_atomic(&f, t);
    }
}

/// Remember a program uninstall.rs just removed, so its leftovers can be looked for now and later.
pub(crate) fn remember(app: &apps::InstalledApp, uninstaller: Option<&Path>, queued: &[PathBuf]) {
    let r = record(app, uninstaller, queued, &chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = load();
    list.retain(|x| !(x.name == r.name && x.scope == r.scope));
    list.push(r);
    if list.len() > 50 {
        let cut = list.len() - 50;
        list.drain(..cut);
    }
    save(&list);
}

/// What is remembered of an uninstalled program. Its uninstaller's and its exe's folders count only
/// inside its install folder: an uninstaller elsewhere is often shared (Adobe CC's
/// `Common Files\Adobe\Adobe Desktop Common\HDBox\Uninstaller.exe`) or a cache another product still
/// needs (`ProgramData\Intel Package Cache {…}`); without an install folder they are all there is.
fn record(app: &apps::InstalledApp, uninstaller: Option<&Path>, queued: &[PathBuf], when: &str) -> Removed {
    let install = if app.location.trim().is_empty() { None } else { canon(&app.location) };
    let mut dirs: Vec<String> = Vec::new();
    let mut add = |d: String| {
        if !dirs.iter().any(|x| norm(x) == norm(&d)) {
            dirs.push(d);
        }
    };
    match &install {
        Some(i) => add(i.clone()),
        None => {
            if let Some(d) = canon(&app.dir) {
                add(d);
            }
        }
    }
    for f in [uninstaller.map(|p| p.to_string_lossy().to_string()), (!app.exe.is_empty()).then(|| app.exe.clone())].into_iter().flatten() {
        let Some(d) = Path::new(&f).parent().and_then(|p| canon(&p.to_string_lossy())) else { continue };
        if install.as_ref().is_none_or(|i| under(&norm(&d), &norm(i))) {
            add(d);
        }
    }
    let exe = Path::new(&app.exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let name = app.name.strip_suffix(&format!(" {}", app.version)).unwrap_or(&app.name).to_string();
    let queued = queued.iter().filter_map(|p| canon(&p.to_string_lossy())).collect();
    Removed { name, publisher: app.publisher.clone(), scope: app.scope.clone(), dirs, install: install.unwrap_or_default(), exe, when: when.to_string(), queued, cleaned: 0 }
}

/// 不用了: stop looking for this program's leftovers.
pub fn forget(key: &str) {
    if key == orphans::KEY {
        return orphans::hide(true);
    }
    if let Some(maker) = oldgpu::Maker::by_key(key) {
        return oldgpu::hide(maker);
    }
    if key == oldboard::KEY {
        return oldboard::hide();
    }
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = load();
    list.retain(|r| r.key() != key);
    save(&list);
}

// ------------------------------------------------------------------ paths

/// Lower case, backslashes, no quotes, no trailing backslash, no `\\?\` or `\??\` prefix.
fn norm(p: &str) -> String {
    let p = p.trim().trim_matches('"').replace('/', "\\");
    let p = p.strip_prefix(r"\\?\").or_else(|| p.strip_prefix(r"\??\")).unwrap_or(&p).to_string();
    p.trim_end_matches('\\').to_lowercase()
}

/// A folder or file path as Windows resolves it, for comparing: environment variables expanded,
/// short 8.3 names turned into long ones (`C:\PROGRA~1` is Program Files) and no trailing
/// backslash. None for a relative path, a `.` or `..` part ("C:\Program Files\Foo\.." would pass
/// every check as a folder of its own and recycle Program Files), a `:` after the drive (an NTFS
/// stream name: "C:\Program Files\Foo::$INDEX_ALLOCATION" opens the folder Foo itself) and a short
/// name that can't be expanded because that part no longer exists.
fn canon(p: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetLongPathNameW;
    use windows::core::HSTRING;
    let s = util::expand_env(p.trim().trim_matches('"')).trim().trim_matches('"').replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    let b = s.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' || s[2..].contains(':') || s.split('\\').any(|c| c == "." || c == "..") {
        return None;
    }
    let full = full_path(&s)?;
    let full = full.trim_end_matches('\\').to_string();
    // the longest part that exists gets its long names; what is gone must not be a short name
    let mut head = full.clone();
    let mut tail: Vec<String> = Vec::new();
    loop {
        if let Some(long) = wide_call(&|buf| unsafe { GetLongPathNameW(&HSTRING::from(head.as_str()), Some(buf)) }) {
            let mut out = long.trim_end_matches('\\').to_string();
            for part in tail.iter().rev() {
                out.push('\\');
                out.push_str(part);
            }
            return Some(if out.len() == 2 { format!("{out}\\") } else { out });
        }
        let (parent, last) = head.rsplit_once('\\')?;
        if short_name(last) {
            return None;
        }
        tail.push(last.to_string());
        if parent.len() <= 2 {
            let mut out = format!("{parent}\\");
            out.push_str(&tail.iter().rev().cloned().collect::<Vec<_>>().join("\\"));
            return Some(out);
        }
        head = parent.to_string();
    }
}

/// A UTF-16 Windows call that fills a buffer and returns the length, or the size it needs.
fn wide_call(f: &dyn Fn(&mut [u16]) -> u32) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    for _ in 0..2 {
        let n = f(&mut buf) as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..n]));
        }
        buf.resize(n + 1, 0);
    }
    None
}

/// GetFullPathNameW: Windows' own reading of a path's text, without touching the disk: `.` and `..`
/// resolved, trailing dots and spaces dropped, forward slashes turned around.
fn full_path(s: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetFullPathNameW;
    use windows::core::HSTRING;
    wide_call(&|buf| unsafe { GetFullPathNameW(&HSTRING::from(s), Some(buf), None) })
}

/// "PROGRA~1": a tilde followed by a digit, as in the short names Windows makes.
fn short_name(part: &str) -> bool {
    part.as_bytes().windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit())
}

fn under(p: &str, dir: &str) -> bool {
    p == dir || (p.len() > dir.len() && p.starts_with(dir) && p.as_bytes()[dir.len()] == b'\\')
}

/// Folder names that say nothing about the program: its parent names it instead.
const GENERIC: &[&str] = &["application", "app", "apps", "bin", "bin64", "bin32", "x64", "x86", "current", "program", "win64", "win32", "64bit", "32bit"];

fn leaf(p: &str) -> &str {
    p.trim_end_matches('\\').rsplit('\\').next().unwrap_or("")
}

/// The folders under which programs and their data live: per-user and machine-wide.
fn roots() -> (Vec<String>, Vec<String>) {
    let la = util::env("LOCALAPPDATA");
    let user = [la.clone(), if la.is_empty() { String::new() } else { format!("{la}\\Programs") }, util::env("APPDATA")];
    let machine = [util::env("ProgramFiles"), util::env("ProgramFiles(x86)"), util::env("ProgramData")];
    let keep = |v: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in v.iter().filter(|r| r.len() > 3 && !r.starts_with(r"\\")) {
            if !out.iter().any(|x| norm(x) == norm(r)) {
                out.push(r.trim_end_matches('\\').to_string());
            }
        }
        out
    };
    (keep(&user), keep(&machine))
}

/// In the user's own profile (or its redirected AppData folders).
pub(crate) fn in_profile(p: &str) -> bool {
    let p = norm(p);
    ["USERPROFILE", "LOCALAPPDATA", "APPDATA"].iter().map(|v| norm(&util::env(v))).any(|r| r.len() > 3 && under(&p, &r))
}

pub(crate) fn is_link(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(true)
}

/// A file path in a command line, an icon reference ("C:\x\a.exe,0") or a plain path, normalized
/// as Windows reads its text (`full_path`): "C:\Program Files\Foo\..\Bar\x.exe" is in Bar, not in
/// Foo. None for a path with a `:` after the drive (a stream name), which is never inside anything.
fn target_of(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let p = registry::program_of(raw).or_else(|| {
        let s = util::expand_env(raw);
        let s = s.trim().trim_matches('"');
        let s = match s.rsplit_once(',') {
            Some((a, b)) if b.trim().trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) => a,
            _ => s,
        };
        let s = s.trim().trim_matches('"');
        s.contains(":\\").then(|| s.to_string())
    })?;
    let p = p.trim().trim_matches('"').replace('/', "\\");
    let p = p.strip_prefix(r"\\?\").or_else(|| p.strip_prefix(r"\??\")).unwrap_or(&p).to_string();
    let b = p.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || p[2..].contains(':') {
        return None;
    }
    Some(norm(&full_path(&p)?))
}

/// The program's places: own folders (from its entry) and folders beside them that carry its name.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    norm: String,
    shown: String,
    own: bool,
    /// under one of the usual roots (`roots`): an own folder elsewhere (Downloads, the desktop,
    /// C:\Tools) is listed unticked, and so is what points into it
    std: bool,
}

/// Why an item isn't ticked, from best to worst: 0 the program's own folder in a usual place,
/// 1 its own folder somewhere else ("odd"), 2 only a folder beside it that carries its name
/// ("beside"), 3 a part of a Windows or shared key ("shared"), 4 another company's driver
/// ("maker"), 5 a driver the maker's other programs may use too ("sibling"). Only 0 is ticked.
const WHY: [&str; 6] = ["", "odd", "beside", "shared", "maker", "sibling"];

fn lvl_of(why: &str) -> u8 {
    WHY.iter().position(|w| *w == why).unwrap_or(2) as u8
}

impl Place {
    fn lvl(&self) -> u8 {
        match (self.own, self.std) {
            (true, true) => 0,
            (true, false) => 1,
            _ => 2,
        }
    }
}

/// What is installed now: folders (normalized) and names (lower case) that must never count as leftovers.
#[derive(Default)]
struct Installed {
    /// every entry's install folder and the folders of its uninstaller and its icon, visible or not
    dirs: Vec<String>,
    /// display names and the last parts of those folders
    names: HashSet<String>,
    /// display names only, for the prefix rule (`taken`)
    full_names: Vec<String>,
    publishers: HashSet<String>,
    /// folders of the files Windows Installer keeps for each installed product (packed product
    /// code, folder): an MSI entry often names no folder of its own. Epic Online Services (MSI,
    /// no InstallLocation) lives in `Program Files (x86)\Epic Games\Epic Online Services`, inside the
    /// folder the Epic Games Launcher's entry names, so without these the launcher's leftovers
    /// would have taken the whole `Epic Games` folder and the EOS service with it (BD790i, 2026-12-19).
    msi: Vec<(String, String)>,
}

fn installed_now() -> Installed {
    installed_except(None)
}

/// `installed_now` as if the entry with this key name were gone (`live_leftovers_as_if`).
fn installed_except(skip: Option<&str>) -> Installed {
    let apps: Vec<apps::InstalledApp> = apps::installed_apps().into_iter().filter(|a| Some(a.key_name.as_str()) != skip).collect();
    let key = |d: &str| canon(d).map(|c| norm(&c)).unwrap_or_else(|| norm(d));
    let mut dirs: Vec<String> = Vec::new();
    let mut names = HashSet::new();
    let mut full_names = Vec::new();
    let mut publishers = HashSet::new();
    for a in &apps {
        names.insert(a.name.to_lowercase());
        full_names.push(a.name.to_lowercase());
        if !a.publisher.trim().is_empty() {
            publishers.insert(a.publisher.trim().to_lowercase());
        }
        for d in [a.dir.clone(), Path::new(&a.exe).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()] {
            if !d.is_empty() && !apps::is_shared_dir(&d) {
                names.insert(leaf(&norm(&d)).to_string());
                dirs.push(key(&d));
            }
        }
    }
    // the uninstaller and icon folders of every entry, hidden ones too: Intel ME Components runs
    // its uninstaller from `ProgramData\Intel Package Cache {1CEAC85D-…}`
    for (k, d) in apps::entry_dirs() {
        if Some(k.as_str()) != skip {
            dirs.push(key(&d));
        }
    }
    let mut msi = msi_component_dirs();
    if let Some(packed) = skip.and_then(apps::packed_guid) {
        msi.retain(|(p, _)| *p != packed);
    }
    Installed { dirs, names, full_names, publishers, msi }
}

/// The folders of every component Windows Installer has registered, machine-wide and for this user:
/// `Installer\UserData\<sid>\Components\<component>` holds one value per product that uses it,
/// named by the packed product code, with the key path (a file or folder; "C?\…" for a component run
/// from its source, registry key paths start with two digits). Read-only, everyone may read it.
fn msi_component_dirs() -> Vec<(String, String)> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut sids = vec!["S-1-5-18".to_string()];
    let sid = crate::startup::current_sid();
    if !sid.is_empty() {
        sids.push(sid);
    }
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for sid in sids {
        let Some(comps) = open(&hklm, &format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\{sid}\Components")) else { continue };
        for c in subkeys(&comps) {
            let Some(k) = open(&comps, &c) else { continue };
            for (product, v) in util::key_values(&k).into_iter().filter(|(_, v)| matches!(v.vtype, REG_SZ | REG_EXPAND_SZ)) {
                let path = v.to_string();
                let b = path.as_bytes();
                if b.len() < 4 || !b[0].is_ascii_alphabetic() || !(b[1] == b':' || b[1] == b'?') || b[2] != b'\\' {
                    continue;
                }
                let path = format!("{}:{}", &path[..1], &path[2..]);
                let dir = if path.ends_with('\\') { path } else { Path::new(&path).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default() };
                let n = norm(&dir);
                if n.len() > 3 && !apps::is_shared_dir(&dir) {
                    seen.insert((product.to_uppercase(), n));
                }
            }
        }
    }
    seen.into_iter().collect()
}

impl Installed {
    /// A folder that is, holds or sits inside an installed program's folder (an MSI product's
    /// component folder counts only when it holds the folder or is it: Windows Installer also
    /// registers files a product puts into shared folders such as `Program Files\Common Files\X`).
    fn owns(&self, d: &str) -> bool {
        self.dirs.iter().any(|o| under(o, d) || under(d, o)) || self.msi.iter().any(|(_, o)| under(o, d))
    }

    /// The program is installed again, for whichever scope: the folders and keys it left behind are in
    /// use again. Chrome removed for one user and installed for all users keeps its profile in the
    /// same `%LOCALAPPDATA%\Google\Chrome\User Data`, which `owns` can't tell, as the new entry only
    /// names its Program Files folder.
    fn has_again(&self, r: &Removed) -> bool {
        let name = r.name.trim().to_lowercase();
        !name.is_empty() && self.full_names.iter().any(|n| n.trim() == name)
    }

    /// A folder name (lower case) that may be another installed program's: its publisher
    /// (`%APPDATA%\Opera Software` holds Opera GX's settings too), the start of its name, or the
    /// last part of its folder. The publisher as `vendor_of` compares it: `ProgramData\Piriform` is
    /// still Recuva's, whose publisher is "Piriform Software Ltd", when CCleaner goes.
    fn taken(&self, name: &str) -> bool {
        self.publishers.contains(name) || self.publishers.iter().any(|q| is_publisher_folder(name, q)) || self.names.contains(name) || self.full_names.iter().any(|n| n.starts_with(name))
    }
}

/// A folder from an uninstall record as compared: long names, and a generic last part
/// ("Application", "bin") replaced by the folder above it, which names the program.
fn own_dir(d: &str) -> Option<String> {
    let c = canon(d)?;
    if GENERIC.contains(&leaf(&c).to_lowercase().as_str()) {
        return Path::new(&c).parent().map(|p| p.to_string_lossy().trim_end_matches('\\').to_string());
    }
    Some(c)
}

/// Whether an uninstalled program's own folder may also hold what the user made with it. A per-user
/// browser keeps its profile right beside its program folder: `%LOCALAPPDATA%\Google\Chrome` holds
/// `Application` and `User Data`, and `own_dir` takes the folder above `Application`, so bookmarks,
/// passwords and history were ticked for the Recycle Bin. So a folder with Chromium's `User Data`
/// is never ticked, nor is the folder above a generic one (`generic`: the parts in `r.dirs`) in the
/// user's profile when it holds anything else.
fn holds_user_data(dir: &Path, generic: &[String]) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return true };
    let names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect();
    names.iter().any(|n| n == "user data") || (!generic.is_empty() && in_profile(&dir.to_string_lossy()) && names.iter().any(|n| !generic.contains(n)))
}

/// The generic folders ("Application", "bin") the record names directly in `place`, lower case.
fn generic_parts(r: &Removed, place: &str) -> Vec<String> {
    r.dirs
        .iter()
        .filter_map(|d| canon(d))
        .filter(|c| GENERIC.contains(&leaf(c).to_lowercase().as_str()) && Path::new(c).parent().is_some_and(|p| norm(&p.to_string_lossy()) == place))
        .map(|c| leaf(&c).to_lowercase())
        .collect()
}

/// Start-menu folders Windows itself makes: never a program's, whatever it was called.
const WINDOWS_MENU: &[&str] = &[
    "startup", "accessibility", "accessories", "administrative tools", "maintenance", "system tools", "windows powershell", "windows tools",
    "windows accessories", "windows administrative tools", "windows ease of access", "windows system",
];

/// The names a program's own Start-menu folder may carry (lower case): its name, that name without
/// version numbers, and its install folder's name; never one an installed program still has, nor
/// one of Windows' own menu folders.
fn menu_names(r: &Removed, inst: &Installed) -> Vec<String> {
    let install = (!r.install.is_empty()).then(|| own_dir(&r.install).unwrap_or_else(|| r.install.clone()));
    let mut out: Vec<String> = Vec::new();
    for n in [Some(r.name.clone()), unversioned(&r.name), install.map(|i| leaf(&i).to_string())].into_iter().flatten() {
        let n = n.trim().to_lowercase();
        if n.chars().count() >= 3 && !out.contains(&n) && !inst.names.contains(&n) && !WINDOWS_MENU.contains(&n.as_str()) {
            out.push(n);
        }
    }
    out
}

fn places(r: &Removed, inst: &Installed) -> Vec<Place> {
    let (user_roots, machine_roots) = roots();
    let user = r.scope != "machine";
    let allowed: Vec<String> = if user { user_roots.clone() } else { user_roots.iter().chain(machine_roots.iter()).cloned().collect() };
    let is_root = |d: &str| user_roots.iter().chain(machine_roots.iter()).any(|x| norm(x) == d);
    let std_root = |n: &str| user_roots.iter().chain(machine_roots.iter()).any(|x| under(n, &norm(x)));
    let mut out: Vec<Place> = Vec::new();
    // a folder beside the program's own that may hold its files, listed unticked
    let push_beside = |path: PathBuf, out: &mut Vec<Place>| {
        let shown = path.to_string_lossy().to_string();
        let n = norm(&shown);
        if path.is_dir() && !is_link(&path) && !apps::is_shared_dir(&shown) && !is_root(&n) && !inst.owns(&n) && !out.iter().any(|x| x.norm == n) {
            out.push(Place { norm: n, shown, own: false, std: true });
        }
    };
    let install = if r.install.is_empty() { None } else { own_dir(&r.install).map(|i| norm(&i)) };
    for d in &r.dirs {
        let Some(shown) = own_dir(d) else { continue };
        let n = norm(&shown);
        if n.len() <= 3 || apps::is_shared_dir(&shown) || is_root(&n) || inst.owns(&n) || out.iter().any(|p| p.norm == n) {
            continue;
        }
        // an uninstaller or exe outside the install folder is not the program's own (see `record`)
        if install.as_ref().is_some_and(|i| !under(&n, i)) {
            continue;
        }
        // a per-user program lives in the user's profile: anything else its entry names is ignored
        if user && !in_profile(&n) {
            continue;
        }
        let std = std_root(&n);
        out.push(Place { norm: n, shown, own: true, std });
    }
    let own: Vec<Place> = out.clone();
    for p in &own {
        let name = leaf(&p.shown).to_string();
        let lname = name.to_lowercase();
        if lname.is_empty() {
            continue;
        }
        let prefix = name.chars().count() >= 5;
        // the name without its version numbers, matched whole: CCleaner 7 lives in
        // `Piriform\CCleaner 7`, while CCleaner 6 left `Program Files\CCleaner` and a boot task
        // for the CCUpdate.exe that was in it (9800X3D, 2026-12-20)
        let base = unversioned(&name).map(|b| b.to_lowercase());
        for root in &allowed {
            let Ok(rd) = fs::read_dir(root) else { continue };
            for e in rd.flatten() {
                let sub = e.file_name().to_string_lossy().to_string();
                let ls = sub.to_lowercase();
                if !(ls == lname || (prefix && ls.starts_with(&lname)) || base.as_deref() == Some(ls.as_str())) {
                    continue;
                }
                // a folder named like another installed program, its publisher or the start of its
                // name may be that program's
                if inst.taken(&ls) {
                    continue;
                }
                let path = e.path();
                let shown = path.to_string_lossy().to_string();
                let n = norm(&shown);
                if !path.is_dir() || is_link(&path) || apps::is_shared_dir(&shown) || is_root(&n) || inst.owns(&n) || out.iter().any(|x| x.norm == n) {
                    continue;
                }
                out.push(Place { norm: n, shown, own: false, std: true });
            }
        }
        // Vendor\Product: the same two folders under the other roots (settings in %APPDATA%\Vendor\Product)
        let deepest = allowed.iter().filter(|r| under(&p.norm, &norm(r))).max_by_key(|r| r.len());
        if let Some(root) = deepest {
            let rel = p.shown.get(root.len()..).unwrap_or("").trim_matches('\\');
            if rel.matches('\\').count() == 1 {
                for other in allowed.iter().filter(|o| norm(o) != norm(root)) {
                    let path = Path::new(other).join(rel);
                    let shown = path.to_string_lossy().to_string();
                    let n = norm(&shown);
                    if path.is_dir() && !is_link(&path) && !inst.owns(&n) && !out.iter().any(|x| x.norm == n) {
                        out.push(Place { norm: n, shown, own: false, std: true });
                    }
                }
                // the publisher's folder in the other roots, when the entry's publisher is that
                // name: CCleaner 7 lived in `Program Files\Piriform\CCleaner 7`, and its Icarus
                // updater kept 16.9 MB of logs in `ProgramData\Piriform` (9800X3D, 2026-12-20)
                if let Some(vendor) = vendor_of(p, &allowed, r, inst) {
                    for other in allowed.iter().filter(|o| norm(o) != norm(root)) {
                        push_beside(Path::new(other).join(&vendor), &mut out);
                    }
                }
            }
        }
    }
    // folders its own uninstaller queued for deletion at the next restart that stay because they
    // hold files it didn't queue (CCleaner 7 queued `ProgramData\Piriform` but not the 25 MB of
    // Icarus logs in it, 9800X3D, 2026-12-20; the uninstall result already said so, and the card
    // said "nothing left"): the uninstaller itself named them the program's, unless another
    // installed program or publisher carries that name. Only an elevated process can queue such
    // deletes (Session Manager's key), and a per-user program's are left out as above.
    for d in &r.queued {
        let Some(shown) = canon(d) else { continue };
        let n = norm(&shown);
        let path = Path::new(&shown);
        // found beside it already (the publisher's folder): the uninstaller's own queue makes it the program's
        if let Some(p) = out.iter_mut().find(|p| p.norm == n && !p.own) {
            if !inst.taken(leaf(&n)) && !(user && !in_profile(&n)) {
                p.own = true;
            }
            continue;
        }
        if n.len() <= 3 || apps::is_shared_dir(&shown) || is_root(&n) || inst.owns(&n) || !path.is_dir() || is_link(path) || out.iter().any(|p| under(&n, &p.norm)) {
            continue;
        }
        if user && !in_profile(&n) {
            continue;
        }
        let own = !inst.taken(leaf(&n));
        let std = std_root(&n);
        out.push(Place { norm: n, shown, own, std });
    }
    out
}

/// A folder name without the version numbers at its end ("CCleaner 7" → "CCleaner", "Foo v2.1" →
/// "Foo"); None when there were none or fewer than 4 characters are left.
fn unversioned(name: &str) -> Option<String> {
    let mut words: Vec<&str> = name.split_whitespace().collect();
    let n = words.len();
    let version = |w: &str| {
        let w = w.strip_prefix(['v', 'V']).unwrap_or(w);
        w.starts_with(|c: char| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    while words.len() > 1 && words.last().is_some_and(|w| version(w)) {
        words.pop();
    }
    let base = words.join(" ");
    (words.len() < n && base.chars().count() >= 4).then_some(base)
}

/// The publisher's folder name of an own folder `root\Vendor\Product` when the entry's publisher
/// is that name and no installed program's publisher may be (`is_publisher_folder`).
fn vendor_of(p: &Place, roots: &[String], r: &Removed, inst: &Installed) -> Option<String> {
    let root = roots.iter().filter(|x| under(&p.norm, &norm(x))).max_by_key(|x| x.len())?;
    let rel = p.shown.get(root.len()..)?.trim_matches('\\');
    if rel.matches('\\').count() != 1 {
        return None;
    }
    let vendor = rel.split('\\').next()?;
    let others = inst.publishers.iter().any(|q| is_publisher_folder(vendor, q));
    (is_publisher_folder(vendor, &r.publisher) && !others && !inst.taken(&vendor.to_lowercase())).then(|| vendor.to_string())
}

/// Names (lower case) that settings keys beside the program may carry, whether or not a folder of
/// that name is left: the publisher's folder name and the name without its version. Before, they
/// came only from folders found, so `HKLM\SOFTWARE\Piriform` dropped out of CCleaner 7's list as
/// soon as `ProgramData\Piriform` was cleaned (9800X3D, 2026-12-20).
fn beside_names(r: &Removed, inst: &Installed, pl: &[Place]) -> Vec<String> {
    let (user_roots, machine_roots) = roots();
    let allowed: Vec<String> = if r.scope != "machine" { user_roots } else { user_roots.into_iter().chain(machine_roots).collect() };
    let mut out: Vec<String> = pl.iter().filter(|p| p.own).filter_map(|p| vendor_of(p, &allowed, r, inst)).map(|v| v.to_lowercase()).collect();
    let bare = apps::name_family(&r.name);
    if bare.chars().count() >= 4 && !inst.taken(&bare) {
        out.push(bare);
    }
    out.sort();
    out.dedup();
    out
}

/// A folder named like the entry's publisher, whole words: "Piriform" for "Piriform" or
/// "Piriform Software Ltd", never a big vendor that ships many programs (`SHARED_KEYS`).
fn is_publisher_folder(folder: &str, publisher: &str) -> bool {
    let f = folder.trim().to_lowercase();
    let p = publisher.trim().to_lowercase();
    f.chars().count() >= 4 && !SHARED_KEYS.contains(&f.as_str()) && (p == f || p.strip_prefix(&f).is_some_and(|rest| rest.starts_with(|c: char| !c.is_alphanumeric())))
}

// ------------------------------------------------------------------ finding

struct Finder<'a> {
    places: &'a [Place],
    out: Vec<Leftover>,
    /// ProgIDs (lower case) that go whole, and whether only the program's own folders named them
    progids: HashMap<String, u8>,
    clsids: HashMap<String, u8>,
}

/// A path that points into the places, and how sure it is the program's (`WHY`).
struct Hit {
    path: String,
    lvl: u8,
}

const HKCU_NAME: &str = "HKEY_CURRENT_USER";
const HKLM_NAME: &str = "HKEY_LOCAL_MACHINE";

/// Top keys of Classes that are not ProgIDs or protocols.
const NOT_PROGIDS: &[&str] = &[
    "clsid", "interface", "typelib", "appid", "wow6432node", "local settings", "applications", "systemfileassociations", "*", "directory", "folder", "drive",
    "allfilesystemobjects", "desktopbackground", "unknown", "mime", "installer", "extensions", "packagedcom", "activatableclasses", "record", "component categories",
    "filetype", "media type", "protocols", "cid", "network", "exefile", "lnkfile", "batfile", "cmdfile", "comfile", "dllfile", "msi.package",
];

/// Classes keys Windows owns, which a program only writes its command or icon into: never deleted
/// whole, only the parts that point at the program, and never ticked. On the 13900KS
/// `HKLM\SOFTWARE\Classes\http` and `https` name only msedge.exe as a path (`shell\open\command`),
/// so a browser that had written itself there would otherwise have taken the whole key with its
/// `URL Protocol`, `Source Filter` and `Extensions`. Names starting with "ms-" and "microsoft." are
/// Windows' too.
const WINDOWS_CLASSES: &[&str] = &[
    "http", "https", "ftp", "ftps", "file", "mailto", "news", "nntp", "snews", "telnet", "rlogin", "tn3270", "ldap", "callto", "tel", "sms", "mms", "irc", "ircs",
    "webcal", "webcals", "feed", "feeds", "search", "search-ms", "shell", "htmlfile", "mhtmlfile", "xhtmlfile", "shtmlfile", "xmlfile", "svgfile", "internetshortcut",
    "txtfile", "textfile", "inifile", "regfile", "giffile", "jpegfile", "pngfile", "icofile", "wavfile", "midfile", "aiffile", "aufile", "cdafile", "paint.picture",
];

fn windows_class(lower: &str) -> bool {
    WINDOWS_CLASSES.contains(&lower) || lower.starts_with("ms-") || lower.starts_with("microsoft.")
}

/// Values and subkeys a program's own ProgID or protocol has (Quark's 27: the default value,
/// AppUserModelId and URL Protocol; DefaultIcon, shell, Application and CLSID). A key with anything
/// else in it was there before the program or is shared, so only the parts pointing at the program go.
const OWN_VALUES: &[&str] = &["", "friendlytypename", "appusermodelid", "url protocol", "editflags", "browserflags", "infotip", "previewdetails", "fulldetails"];
const OWN_SUBKEYS: &[&str] = &["defaulticon", "shell", "application", "clsid"];

/// A ProgID key with nothing in it but what a program's own ProgID has (`OWN_VALUES`, `OWN_SUBKEYS`).
fn own_shape(k: &RegKey) -> bool {
    values(k).iter().all(|v| OWN_VALUES.contains(&v.to_lowercase().as_str())) && subkeys(k).iter().all(|s| OWN_SUBKEYS.contains(&s.to_lowercase().as_str()))
}

/// Settings keys under Software that belong to many programs.
const SHARED_KEYS: &[&str] = &[
    "microsoft", "classes", "clients", "policies", "wow6432node", "registeredapplications", "appdatalow", "intel", "nvidia corporation", "amd", "google",
    "mozilla", "apple inc.", "oracle", "odbc", "khronos", "realtek", "logitech", "asus", "msi", "gigabyte", "valve", "adobe", "programs",
    "samsung",
];

/// Windows' own marshalers, which most programs' interfaces name as their proxy: PSOAInterface
/// (the type-library marshaler) and PSDispatch.
const STANDARD_PROXIES: &[&str] = &["{00020424-0000-0000-c000-000000000046}", "{00020420-0000-0000-c000-000000000046}"];

/// A COM class of Windows itself: a standard marshaler, or one whose server is in System32 or
/// SysWOW64 (looked up in this Classes root, else HKLM's).
fn system_class(root: &RegKey, clsid: &str) -> bool {
    if STANDARD_PROXIES.contains(&clsid) {
        return true;
    }
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let win = norm(&util::windir());
    let sys = [format!(r"{win}\system32"), format!(r"{win}\syswow64")];
    [open(root, &format!(r"CLSID\{clsid}\InprocServer32")), open(&hklm, &format!(r"SOFTWARE\Classes\CLSID\{clsid}\InprocServer32"))]
        .into_iter()
        .flatten()
        .map(|k| sv(&k, ""))
        .find(|v| !v.trim().is_empty())
        .is_some_and(|v| {
            let v = v.trim().trim_matches('"');
            // a bare file name is loaded from System32 for a class of Windows' own
            if !v.contains('\\') {
                return true;
            }
            target_of(v).is_some_and(|t| sys.iter().any(|s| under(&t, s)))
        })
}

fn open(h: &RegKey, path: &str) -> Option<RegKey> {
    h.open_subkey_with_flags(path, KEY_READ).ok()
}

fn sv(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).unwrap_or_default()
}

fn subkeys(k: &RegKey) -> Vec<String> {
    util::sub_keys(k)
}

fn values(k: &RegKey) -> Vec<String> {
    util::key_values(k).into_iter().map(|(n, _)| n).collect()
}

impl<'a> Finder<'a> {
    fn inside(&self, raw: &str) -> Option<Hit> {
        self.at(target_of(raw)?)
    }

    /// A normalized path in the places.
    fn at(&self, t: String) -> Option<Hit> {
        let mut hit = false;
        let mut lvl = u8::MAX;
        for p in self.places.iter().filter(|p| under(&t, &p.norm)) {
            hit = true;
            lvl = lvl.min(p.lvl());
        }
        hit.then_some(Hit { path: t, lvl })
    }

    /// Every path given points into the places (and there is at least one): the first, else None;
    /// the level of the least sure one.
    fn all_inside(&self, raws: &[String]) -> Option<Hit> {
        let raws: Vec<&String> = raws.iter().filter(|r| !r.trim().is_empty()).collect();
        if raws.is_empty() {
            return None;
        }
        let mut first: Option<String> = None;
        let mut lvl = 0;
        for r in raws {
            let h = self.inside(r)?;
            lvl = lvl.max(h.lvl);
            first.get_or_insert(h.path);
        }
        first.map(|path| Hit { path, lvl })
    }

    /// `lvl` (`WHY`): only what the program's own folders in a usual place name is ticked: a folder
    /// beside them that only carries its name may be another program's.
    fn push(&mut self, kind: &str, group: &str, path: String, value: Option<String>, target: String, admin: bool, lvl: u8) {
        let id = hash(&format!("{kind}|{group}|{path}|{}", value.as_deref().unwrap_or("")));
        if self.out.iter().any(|x| x.id == id) {
            return;
        }
        let why = WHY[(lvl as usize).min(WHY.len() - 1)];
        self.out.push(Leftover { id, kind: kind.into(), group: group.into(), path, value, target, size: 0, files: 0, default_on: lvl == 0, why: why.into(), admin });
    }

    fn key(&mut self, group: &str, full: String, target: String, lvl: u8) {
        let admin = full.starts_with(HKLM_NAME);
        self.push("key", group, full, None, target, admin, lvl);
    }

    fn value(&mut self, group: &str, full: String, name: String, target: String, lvl: u8) {
        let admin = full.starts_with(HKLM_NAME);
        self.push("value", group, full, Some(name), target, admin, lvl);
    }

    /// Everything under one hive's Classes: COM servers, type libraries, interfaces, ProgIDs.
    fn classes(&mut self, hive: &RegKey, hname: &str, classes: &str) {
        let Some(root) = open(hive, classes) else { return };
        // COM servers
        for clsid_root in ["CLSID", r"WOW6432Node\CLSID"] {
            let Some(cr) = open(&root, clsid_root) else { continue };
            for g in subkeys(&cr).into_iter().filter(|g| g.starts_with('{')) {
                let Some(k) = open(&cr, &g) else { continue };
                let servers: Vec<String> = ["InprocServer32", "LocalServer32"].iter().filter_map(|s| open(&k, s)).map(|s| sv(&s, "")).collect();
                if let Some(h) = self.all_inside(&servers) {
                    self.clsids.insert(g.to_lowercase(), h.lvl);
                    self.key("com", format!(r"{hname}\{classes}\{clsid_root}\{g}"), h.path, h.lvl);
                }
            }
        }
        // type libraries: every registered file of every version and language in the places
        let mut typelibs: HashMap<String, u8> = HashMap::new();
        if let Some(tr) = open(&root, "TypeLib") {
            for g in subkeys(&tr).into_iter().filter(|g| g.starts_with('{')) {
                let Some(k) = open(&tr, &g) else { continue };
                let mut files = Vec::new();
                for ver in subkeys(&k) {
                    let Some(vk) = open(&k, &ver) else { continue };
                    for lcid in subkeys(&vk).into_iter().filter(|l| l.chars().all(|c| c.is_ascii_hexdigit())) {
                        let Some(lk) = open(&vk, &lcid) else { continue };
                        for plat in subkeys(&lk) {
                            if let Some(pk) = open(&lk, &plat) {
                                files.push(sv(&pk, ""));
                            }
                        }
                    }
                }
                if let Some(h) = self.all_inside(&files) {
                    typelibs.insert(g.to_lowercase(), h.lvl);
                    self.key("com", format!(r"{hname}\{classes}\TypeLib\{g}"), h.path, h.lvl);
                }
            }
        }
        // interfaces described by those type libraries, unless their proxy is another program's
        // class: then another program registered the same interface
        if !typelibs.is_empty() {
            for iface_root in ["Interface", r"WOW6432Node\Interface"] {
                let Some(ir) = open(&root, iface_root) else { continue };
                for g in subkeys(&ir).into_iter().filter(|g| g.starts_with('{')) {
                    let Some(tl) = open(&ir, &format!(r"{g}\TypeLib")) else { continue };
                    let lib = sv(&tl, "").to_lowercase();
                    let Some(&own) = typelibs.get(&lib) else { continue };
                    let proxies: Vec<String> = ["ProxyStubClsid32", "ProxyStubClsid"].iter().filter_map(|n| open(&ir, &format!(r"{g}\{n}"))).map(|k| sv(&k, "").trim().to_lowercase()).filter(|c| !c.is_empty()).collect();
                    if proxies.iter().all(|c| self.clsids.contains_key(c) || system_class(&root, c)) {
                        self.key("com", format!(r"{hname}\{classes}\{iface_root}\{g}"), lib, own);
                    }
                }
            }
        }
        // ProgIDs and protocols: every command and icon in the places, or the class a removed CLSID
        let names = subkeys(&root);
        let aumid_of = |k: &RegKey| {
            let a = sv(k, "AppUserModelId");
            if a.is_empty() { open(k, "Application").map(|x| sv(&x, "AppUserModelId")).unwrap_or_default() } else { a }
        };
        let mut aumids: HashMap<String, u8> = HashMap::new();
        // (name, its AppUserModelId): keys with no command, icon or class left at all
        let mut husks: Vec<(String, String)> = Vec::new();
        for n in names.iter().filter(|n| !n.starts_with('.') && !NOT_PROGIDS.contains(&n.to_lowercase().as_str())) {
            let Some(k) = open(&root, n) else { continue };
            let mut paths = Vec::new();
            let mut classes_named = Vec::new();
            if let Some(i) = open(&k, "DefaultIcon") {
                paths.push(sv(&i, ""));
            }
            if let Some(a) = open(&k, "Application") {
                paths.push(sv(&a, "ApplicationIcon"));
            }
            if let Some(shell) = open(&k, "shell") {
                for verb in subkeys(&shell) {
                    if let Some(v) = open(&shell, &verb) {
                        paths.push(sv(&v, "Icon"));
                    }
                    if let Some(c) = open(&shell, &format!(r"{verb}\command")) {
                        paths.push(sv(&c, ""));
                        classes_named.push(sv(&c, "DelegateExecute"));
                    }
                }
            }
            if let Some(c) = open(&k, "CLSID") {
                classes_named.push(sv(&c, ""));
            }
            let has_paths = paths.iter().any(|p| !p.trim().is_empty());
            // a verb that only names a COM handler (DelegateExecute) or the key's CLSID points
            // neither at the program nor anywhere else by path: it counts as the program's only when
            // that class is one of the removed ones, and as another program's otherwise
            let named: Vec<String> = classes_named.iter().map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty()).collect();
            let known: Vec<u8> = named.iter().filter_map(|c| self.clsids.get(c).copied()).collect();
            let foreign = known.len() < named.len();
            let class_lvl = known.iter().copied().max().unwrap_or(0);
            let target = if has_paths {
                self.all_inside(&paths).map(|h| Hit { lvl: h.lvl.max(class_lvl), ..h })
            } else {
                named.iter().find(|c| self.clsids.contains_key(*c)).map(|c| Hit { path: c.clone(), lvl: class_lvl })
            };
            let lower = n.to_lowercase();
            if let Some(t) = target {
                let full = format!(r"{hname}\{classes}\{n}");
                if !windows_class(&lower) && own_shape(&k) && !foreign {
                    self.progids.insert(lower, t.lvl);
                    let a = aumid_of(&k);
                    if !a.is_empty() {
                        aumids.insert(a.to_lowercase(), t.lvl);
                    }
                    self.key("assoc", full, t.path, t.lvl);
                } else {
                    self.parts_of(&k, &full);
                }
            } else if !has_paths && classes_named.iter().all(|c| c.trim().is_empty()) && !windows_class(&lower) && own_shape(&k) {
                husks.push((n.clone(), aumid_of(&k)));
            }
        }
        // what the program's own uninstaller emptied: Quark's uninstaller left QuarkHTM with only its
        // name and AppUserModelId "Quark", the identity of the Quark ProgID found above, while
        // QuarkHTM.mp3 … still named quark.exe
        for (n, a) in husks {
            let l = n.to_lowercase();
            let by_app = if a.is_empty() { None } else { aumids.get(&a.to_lowercase()).copied() };
            let family: Vec<u8> = self.progids.iter().filter(|(p, _)| p.strip_prefix(&l).is_some_and(|rest| rest.starts_with('.'))).map(|(_, &o)| o).collect();
            let (why, own) = match by_app {
                Some(own) => (a, own),
                None if !family.is_empty() => (l.clone(), family.iter().copied().max().unwrap_or(2)),
                None => continue,
            };
            self.progids.insert(l, own);
            self.key("assoc", format!(r"{hname}\{classes}\{n}"), why, own);
        }
        // "Open with" lists of file types naming those ProgIDs
        if !self.progids.is_empty() {
            for n in names.iter().filter(|n| n.starts_with('.')) {
                let Some(k) = open(&root, &format!(r"{n}\OpenWithProgids")) else { continue };
                for v in values(&k) {
                    if let Some(&own) = self.progids.get(&v.to_lowercase()) {
                        self.value("assoc", format!(r"{hname}\{classes}\{n}\OpenWithProgids"), v.clone(), v, own);
                    }
                }
            }
        }
    }

    /// A Windows or shared class key whose paths all point at the program: only its own parts go
    /// (DefaultIcon, each `shell\<verb>` whose command or icon is there, Application, a CLSID naming
    /// a removed class), never ticked.
    fn parts_of(&mut self, k: &RegKey, full: &str) {
        if let Some(h) = open(k, "DefaultIcon").and_then(|i| self.inside(&sv(&i, ""))) {
            self.shared_part(format!(r"{full}\DefaultIcon"), h.path);
        }
        if let Some(h) = open(k, "Application").and_then(|a| self.inside(&sv(&a, "ApplicationIcon"))) {
            self.shared_part(format!(r"{full}\Application"), h.path);
        }
        if let Some(c) = open(k, "CLSID") {
            let g = sv(&c, "").to_lowercase();
            if self.clsids.contains_key(&g) {
                self.shared_part(format!(r"{full}\CLSID"), g);
            }
        }
        let Some(shell) = open(k, "shell") else { return };
        for verb in subkeys(&shell) {
            let Some(v) = open(&shell, &verb) else { continue };
            let mut paths = vec![sv(&v, "Icon")];
            let mut delegate = String::new();
            if let Some(c) = open(&v, "command") {
                paths.push(sv(&c, ""));
                delegate = sv(&c, "DelegateExecute").trim().to_lowercase();
            }
            // Windows runs the handler a verb names before its command line: another program's
            // handler keeps the verb
            if !delegate.is_empty() && !self.clsids.contains_key(&delegate) {
                continue;
            }
            let hit = self.all_inside(&paths).map(|h| h.path).or_else(|| self.clsids.contains_key(&delegate).then(|| delegate.clone()));
            if let Some(t) = hit {
                self.shared_part(format!(r"{full}\shell\{verb}"), t);
            }
        }
    }

    fn shared_part(&mut self, full: String, target: String) {
        self.key("assoc", full, target, 3);
    }

    /// Per-hive places outside Classes: App Paths, Run and its StartupApproved switches, default
    /// programs, settings keys. `place_names`: the places' last parts and their levels (`WHY`).
    fn software(&mut self, hive: &RegKey, hname: &str, soft: &str, r: &Removed, place_names: &[(String, u8)], inst: &Installed) {
        let cv = format!(r"{soft}\Microsoft\Windows\CurrentVersion");
        // App Paths
        if let Some(ap) = open(hive, &format!(r"{cv}\App Paths")) {
            for n in subkeys(&ap) {
                let Some(k) = open(&ap, &n) else { continue };
                let exe = sv(&k, "");
                let t = if exe.trim().is_empty() { self.inside(&sv(&k, "Path")) } else { self.inside(&exe) };
                if let Some(t) = t {
                    self.key("assoc", format!(r"{hname}\{cv}\App Paths\{n}"), t.path, t.lvl);
                }
            }
        }
        // Run values
        let mut runs = vec![format!(r"{cv}\Run"), format!(r"{cv}\RunOnce")];
        if hname == HKLM_NAME {
            runs.push(format!(r"{soft}\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"));
            runs.push(format!(r"{soft}\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce"));
        }
        let mut gone_names: HashMap<String, u8> = HashMap::new();
        let mut all_names: HashSet<String> = HashSet::new();
        for run in &runs {
            let Some(k) = open(hive, run) else { continue };
            for v in values(&k) {
                all_names.insert(v.to_lowercase());
                if let Some(t) = self.inside(&sv(&k, &v)) {
                    gone_names.insert(v.to_lowercase(), t.lvl);
                    self.value("startup", format!(r"{hname}\{run}"), v, t.path, t.lvl);
                }
            }
        }
        // their Task Manager switches, and switches left without a Run value that carry the program's
        // exe name (its own) or a place's name
        let stem = Path::new(&r.exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let named = |v: &str| -> Option<u8> {
            if v.is_empty() {
                None
            } else if v == stem {
                Some(0)
            } else {
                place_names.iter().find(|(p, _)| p == v).map(|(_, o)| *o)
            }
        };
        for sw in ["Run", "Run32"] {
            let path = format!(r"{cv}\Explorer\StartupApproved\{sw}");
            let Some(k) = open(hive, &path) else { continue };
            for v in values(&k) {
                let l = v.to_lowercase();
                let own = match gone_names.get(&l) {
                    Some(&o) => Some(o),
                    None if !all_names.contains(&l) => named(&l),
                    None => None,
                };
                if let Some(own) = own {
                    self.value("startup", format!(r"{hname}\{path}"), v.clone(), v, own);
                }
            }
        }
        // default-program registrations (browsers, mail, media players)
        // read once: Windows shares HKLM\SOFTWARE\Clients between its 64-bit and 32-bit views, so under
        // WOW6432Node every key was listed a second time, and removing that one "failed"
        let clients = format!(r"{soft}\Clients");
        if let Some(c) = open(hive, &clients) {
            for ty in subkeys(&c) {
                let Some(tk) = open(&c, &ty) else { continue };
                for n in subkeys(&tk) {
                    let Some(k) = open(&tk, &n) else { continue };
                    let mut paths = Vec::new();
                    if let Some(cmd) = open(&k, r"shell\open\command") {
                        paths.push(sv(&cmd, ""));
                    }
                    if let Some(i) = open(&k, "DefaultIcon") {
                        paths.push(sv(&i, ""));
                    }
                    if let Some(t) = self.all_inside(&paths) {
                        self.key("assoc", format!(r"{hname}\{clients}\{ty}\{n}"), t.path, t.lvl);
                    }
                }
            }
        }
        // settings keys named like the program's folders: Software\QuarkUpdater
        let mut soft_roots = vec![soft.to_string()];
        if hname == HKLM_NAME {
            soft_roots.push(format!(r"{soft}\WOW6432Node"));
        }
        for sr in &soft_roots {
            let Some(s) = open(hive, sr) else { continue };
            for n in subkeys(&s) {
                let l = n.to_lowercase();
                let Some(&(_, own)) = place_names.iter().find(|(p, _)| *p == l) else { continue };
                if !SHARED_KEYS.contains(&l.as_str()) && !inst.taken(&l) {
                    self.key("settings", format!(r"{hname}\{sr}\{n}"), String::new(), own);
                }
            }
        }
        // "registered applications" pointing at a key that goes
        let reg_apps = format!(r"{soft}\RegisteredApplications");
        if let Some(k) = open(hive, &reg_apps) {
            for v in values(&k) {
                let target = format!(r"{hname}\{}", sv(&k, &v).trim_matches('\\')).to_lowercase();
                let hit = self.out.iter().find(|x| x.kind == "key" && under(&target, &x.path.to_lowercase())).map(|x| lvl_of(&x.why));
                if let Some(own) = hit {
                    self.value("assoc", format!(r"{hname}\{reg_apps}"), v.clone(), target, own);
                }
            }
        }
    }

    /// Per-user places that only HKCU has: the names Explorer cached, association prompts, Explorer's
    /// own "Open with" lists.
    fn user_only(&mut self, hkcu: &RegKey) {
        let mui = r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
        if let Some(k) = open(hkcu, mui) {
            for v in values(&k) {
                let file = v.strip_suffix(".FriendlyAppName").or_else(|| v.strip_suffix(".ApplicationCompany")).unwrap_or(&v).to_string();
                // a name Explorer cached for a file that is still there is no leftover: Windows writes
                // it again whenever the file runs (games under a launcher's companion folder)
                if Path::new(&file).exists() {
                    continue;
                }
                if let Some(t) = self.inside(&format!("\"{file}\"")) {
                    self.value("settings", format!(r"{HKCU_NAME}\{mui}"), v, t.path, t.lvl);
                }
            }
        }
        if self.progids.is_empty() {
            return;
        }
        let toasts = r"Software\Microsoft\Windows\CurrentVersion\ApplicationAssociationToasts";
        if let Some(k) = open(hkcu, toasts) {
            for v in values(&k) {
                let l = v.to_lowercase();
                let hit = self.progids.iter().find(|(p, _)| l.strip_prefix(p.as_str()).is_some_and(|rest| rest.starts_with('_') || rest.starts_with('.'))).map(|(p, &o)| (p.clone(), o));
                if let Some((p, own)) = hit {
                    self.value("assoc", format!(r"{HKCU_NAME}\{toasts}"), v, p, own);
                }
            }
        }
        let exts = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
        if let Some(fe) = open(hkcu, exts) {
            for ext in subkeys(&fe) {
                let Some(k) = open(&fe, &format!(r"{ext}\OpenWithProgids")) else { continue };
                for v in values(&k) {
                    if let Some(&own) = self.progids.get(&v.to_lowercase()) {
                        self.value("assoc", format!(r"{HKCU_NAME}\{exts}\{ext}\OpenWithProgids"), v.clone(), v, own);
                    }
                }
            }
        }
    }

    /// Scheduled tasks whose every action runs a program in the places (a COM handler or any other
    /// kind of action keeps the task). A per-user program's only when the user may change the task
    /// (`user_only`).
    fn tasks(&mut self, user_only: bool) {
        use windows::Win32::System::TaskScheduler::*;
        use windows::Win32::System::Variant::VARIANT;
        use windows::core::{BSTR, Interface};
        let Ok(svc) = crate::startup::task_service() else { return };
        let sid = crate::startup::current_sid();
        let Ok(root) = (unsafe { svc.GetFolder(&BSTR::from("\\")) }) else { return };
        let mut stack = vec![root];
        while let Some(f) = stack.pop() {
            unsafe {
                if let Ok(subs) = f.GetFolders(0) {
                    for i in 1..=subs.Count().unwrap_or(0) {
                        if let Ok(sf) = subs.get_Item(&VARIANT::from(i)) {
                            if !sf.Path().map(|p| p.to_string().to_lowercase().starts_with("\\microsoft")).unwrap_or(true) {
                                stack.push(sf);
                            }
                        }
                    }
                }
                let Ok(tasks) = f.GetTasks(TASK_ENUM_HIDDEN.0) else { continue };
                for i in 1..=tasks.Count().unwrap_or(0) {
                    let Ok(t) = tasks.get_Item(&VARIANT::from(i)) else { continue };
                    let Ok(def) = t.Definition() else { continue };
                    let Ok(acts) = def.Actions() else { continue };
                    let mut n = 0;
                    let _ = acts.Count(&mut n);
                    let mut programs = Vec::new();
                    let mut other = false;
                    for a in 1..=n {
                        let Some(x) = acts.get_Item(a).ok().and_then(|a| a.cast::<IExecAction>().ok()) else {
                            other = true;
                            continue;
                        };
                        let mut p = BSTR::new();
                        let _ = x.Path(&mut p);
                        // an action with no program would make `all_inside` skip it: it counts as another kind
                        let p = util::expand_env(p.to_string().trim().trim_matches('"'));
                        if p.trim().is_empty() {
                            other = true;
                        }
                        programs.push(format!("\"{p}\""));
                    }
                    if other {
                        continue;
                    }
                    let Some(hit) = self.all_inside(&programs) else { continue };
                    let sddl = t.GetSecurityDescriptor(4).map(|b| b.to_string()).unwrap_or_default();
                    let writable = crate::startup::user_can_write(&sddl, &sid);
                    if user_only && !writable {
                        continue;
                    }
                    let Ok(path) = t.Path() else { continue };
                    self.push("task", "task", path.to_string(), None, hit.path, !writable, hit.lvl);
                }
            }
        }
    }

    /// Shortcuts on the desktop and in the Start menu (machine-wide ones for machine-wide programs),
    /// and the program's own Start-menu folder (`menu`: its names, `menu_names`) when nothing but its
    /// shortcuts, or nothing at all, is left in it: WeMod's Squirrel uninstaller deleted its shortcut
    /// and left `Start Menu\Programs\WeMod` empty (9800X3D, 2026-12-21), MathWorks' an empty
    /// `MATLAB R2025b` folder (5980HX, 2026-12-19). Such a folder is listed instead of its shortcuts.
    fn shortcuts(&mut self, machine: bool, menu: &[String]) {
        use windows::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop};
        let mut ids = vec![FOLDERID_Desktop, FOLDERID_Programs];
        if machine {
            ids.extend([FOLDERID_PublicDesktop, FOLDERID_CommonPrograms]);
        }
        for id in ids {
            let Some(dir) = util::known_folder(&id) else { continue };
            let menu_root = id == FOLDERID_Programs || id == FOLDERID_CommonPrograms;
            let mut stack = vec![(dir, 0)];
            while let Some((d, depth)) = stack.pop() {
                let Ok(rd) = fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    if is_link(&p) {
                        continue;
                    }
                    if p.is_dir() {
                        if menu_root && depth == 0 && self.menu_folder(&p, menu) {
                            continue;
                        }
                        if depth < 3 {
                            stack.push((p, depth + 1));
                        }
                    } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                        let Some(t) = crate::startup::shortcut_target(&p).and_then(|t| self.inside(&format!("\"{t}\""))) else { continue };
                        let shown = p.to_string_lossy().to_string();
                        let admin = !in_profile(&shown);
                        self.push("shortcut", "shortcut", shown, None, t.path, admin, t.lvl);
                    }
                }
            }
        }
    }

    /// `dir`, a folder directly in a Start menu's Programs folder, as one leftover when it carries one
    /// of the program's names and holds nothing but shortcuts into its places (no other file, no
    /// link, at most 100 entries three levels deep). Pushed as a shortcut: it goes to the Recycle Bin
    /// with the shortcuts, and it is never ticked unless every shortcut in it would be.
    fn menu_folder(&mut self, dir: &Path, menu: &[String]) -> bool {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if name.is_empty() || !menu.contains(&name) {
            return false;
        }
        let mut lvl = 0u8;
        let mut target = String::new();
        let mut seen = 0usize;
        let mut stack = vec![(dir.to_path_buf(), 0)];
        while let Some((d, depth)) = stack.pop() {
            let Ok(rd) = fs::read_dir(&d) else { return false };
            for e in rd.flatten() {
                let p = e.path();
                seen += 1;
                if seen > 100 || is_link(&p) {
                    return false;
                }
                if p.is_dir() {
                    if depth >= 3 {
                        return false;
                    }
                    stack.push((p, depth + 1));
                    continue;
                }
                if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                    return false;
                }
                let Some(t) = crate::startup::shortcut_target(&p).and_then(|t| self.inside(&format!("\"{t}\""))) else { return false };
                lvl = lvl.max(t.lvl);
                if target.is_empty() {
                    target = t.path;
                }
            }
        }
        let shown = dir.to_string_lossy().to_string();
        let admin = !in_profile(&shown);
        self.push("shortcut", "shortcut", shown, None, target, admin, lvl);
        true
    }

    /// Services whose program is in the places (machine-wide programs only).
    fn services(&mut self) {
        let Some(root) = open(&RegKey::predef(HKEY_LOCAL_MACHINE), r"SYSTEM\CurrentControlSet\Services") else { return };
        for n in subkeys(&root) {
            let Some(k) = open(&root, &n) else { continue };
            let img = sv(&k, "ImagePath");
            if let Some(t) = self.inside(&img) {
                self.push("service", "service", n, None, t.path, true, t.lvl);
            }
        }
    }

    /// Driver packages installed from the places that only software-made devices use (`may_go`).
    /// Ticked only when the driver's maker is the program's: a driver updater keeps other companies'
    /// drivers in its own folder (Windows' database names `Program Files\CCleaner\Data\package_download`
    /// as the source of a Microsoft cdrom.inf on the 9800X3D, 2026-12-23).
    fn drivers(&mut self, r: &Removed, inst: &Installed) {
        for p in packages() {
            let Some(h) = canon(&p.from).and_then(|d| self.at(norm(&d))) else { continue };
            let u = driver_use(&p);
            if may_go(&p, &u) {
                let lvl = if h.lvl == 0 { lvl_of(driver_why(&p.provider, r, inst, u.net)) } else { h.lvl };
                let shown = driver_shown(&p, &u);
                self.push("driver", "driver", p.inf, None, shown, true, lvl);
            }
        }
    }
}

// ------------------------------------------------------------------ drivers

/// A third-party package in the driver store, as Windows' driver databases know it (`DRIVER_LISTS`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Package {
    /// published name: "oem43.inf"
    pub(crate) inf: String,
    /// its folder in the store: "voicemodvad.inf_amd64_b1314f88d7831d1d"
    pub(crate) key: String,
    /// its own INF: "voicemodvad.inf"
    pub(crate) name: String,
    pub(crate) provider: String,
    /// the folder it was installed from (`OemPath`)
    pub(crate) from: String,
    /// its device class, lower case with braces (`package_class`); "" when it couldn't be read
    pub(crate) class: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Device {
    /// instance ID: "ROOT\MEDIA\0000"
    pub(crate) id: String,
    pub(crate) name: String,
}

/// What uses a driver package now.
#[derive(Clone, Debug, Default)]
pub(crate) struct DriverUse {
    /// every device Windows remembers with it, also ones that aren't connected
    pub(crate) devices: Vec<Device>,
    /// Windows loads one of its services to start at all
    pub(crate) boot: bool,
    /// one of those is its own. Intel's chipset packages only name a device and let it run on Windows'
    /// pci.sys, which Windows' own packages own too and which stays when they go (13900KS, 2027-01-01)
    pub(crate) boot_own: bool,
    /// one of its services filters other devices (keyboards, disks …), which stop working without it
    pub(crate) filter: bool,
    /// one of its devices is a network adapter
    pub(crate) net: bool,
    /// a part of the device list couldn't be read
    pub(crate) unsure: bool,
}

/// "oem43.inf": the only names pnputil deletes, and nothing else ever reaches its command line.
pub(crate) fn is_oem_inf(inf: &str) -> bool {
    let l = inf.to_lowercase();
    l.strip_prefix("oem").and_then(|r| r.strip_suffix(".inf")).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Windows splits its driver database in two, and everyone may read both: what it may need early in
/// the start is under SYSTEM, the rest in a hive of its own. On the 9800X3D they held 34 and 84 of the
/// 118 third-party packages (2026-12-23), and Voicemod's and PawnIO's were only in the second.
const DRIVER_LISTS: [&str; 2] = [r"SYSTEM\DriverDatabase\DriverPackages", r"DRIVERS\DriverDatabase\DriverPackages"];

pub(crate) fn packages() -> Vec<Package> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if open(&hklm, DRIVER_LISTS[1]).is_none() {
        // the second hive isn't loaded: listing the packages makes Windows load it (about 60 ms)
        let _ = util::run("pnputil.exe", &["/enum-drivers"], Duration::from_secs(60));
    }
    let mut out: Vec<Package> = Vec::new();
    for root in DRIVER_LISTS.iter().filter_map(|l| open(&hklm, l)) {
        for key in subkeys(&root) {
            let Some(k) = open(&root, &key) else { continue };
            let (inf, from) = (sv(&k, ""), sv(&k, "OemPath"));
            if is_oem_inf(&inf) && !from.trim().is_empty() && !out.iter().any(|p| p.inf.eq_ignore_ascii_case(&inf)) {
                let class = k.get_raw_value("Version").map(|v| package_class(&v.bytes)).unwrap_or_default();
                out.push(Package { inf, name: sv(&k, "InfName"), provider: sv(&k, "Provider"), from, key, class });
            }
        }
    }
    out
}

/// The class of a package's devices from its `Version` value in the driver database: 48 bytes with the class
/// GUID at 8, the date at 24 and the version at 32 (all 198 packages of the 13900KS, 2026-12-30).
fn package_class(v: &[u8]) -> String {
    let Some(g) = v.get(8..24).filter(|_| v.len() >= 40) else { return String::new() };
    let (a, b, c) = (u32::from_le_bytes([g[0], g[1], g[2], g[3]]), u16::from_le_bytes([g[4], g[5]]), u16::from_le_bytes([g[6], g[7]]));
    let rest: String = g[8..].iter().map(|x| format!("{x:02x}")).collect();
    format!("{{{a:08x}-{b:04x}-{c:04x}-{}-{}}}", &rest[..4], &rest[4..])
}

/// "@oem43.inf,%voicemod.desc%;Voicemod" → "Voicemod"
fn device_name(k: &RegKey) -> String {
    let n = [sv(k, "FriendlyName"), sv(k, "DeviceDesc")].into_iter().find(|n| !n.trim().is_empty()).unwrap_or_default();
    if n.starts_with('@') { n.rsplit(';').next().unwrap_or("").trim().to_string() } else { n.trim().to_string() }
}

/// Windows' device class of network adapters.
const NET_CLASS: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";

/// Whether a package brought a service, by the packages Windows lists as its owners: "oem4.inf",
/// "!nvhda.inf_amd64_f2068f38e238ec78". One that a driver of Windows owns too (kbdclass, for a package
/// with a keyboard of its own) stays when the package goes.
fn brought(owners: &[String], inf: &str) -> bool {
    owners.iter().any(|o| o.eq_ignore_ascii_case(inf)) && !windows_too(owners)
}

fn windows_too(owners: &[String]) -> bool {
    owners.iter().any(|o| !is_oem_inf(o) && !o.starts_with('!'))
}

pub(crate) fn driver_use(p: &Package) -> DriverUse {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut u = DriverUse::default();
    let ccs = |s: &str| open(&hklm, &format!(r"SYSTEM\CurrentControlSet\{s}"));
    let (Some(devs), Some(classes), Some(services)) = (ccs("Enum"), ccs(r"Control\Class"), ccs("Services")) else {
        u.unsure = true;
        return u;
    };
    let filters_of = |k: &RegKey| -> Vec<String> {
        ["UpperFilters", "LowerFilters"].iter().flat_map(|v| k.get_value::<Vec<String>, _>(v).unwrap_or_default()).map(|s| s.to_lowercase()).collect()
    };
    let mut own: HashSet<String> = HashSet::new();
    let mut filters: HashSet<String> = HashSet::new();
    for class in subkeys(&classes) {
        if let Some(k) = open(&classes, &class) {
            filters.extend(filters_of(&k));
        }
    }
    for bus in subkeys(&devs) {
        let Some(b) = open(&devs, &bus) else { u.unsure = true; continue };
        for dev in subkeys(&b) {
            let Some(d) = open(&b, &dev) else { u.unsure = true; continue };
            for inst in subkeys(&d) {
                let Some(k) = open(&d, &inst) else { u.unsure = true; continue };
                let drv = sv(&k, "Driver");
                let uses = !drv.is_empty() && open(&classes, &drv).is_some_and(|c| sv(&c, "InfPath").eq_ignore_ascii_case(&p.inf));
                if uses {
                    u.devices.push(Device { id: format!(r"{bus}\{dev}\{inst}"), name: device_name(&k) });
                    u.net |= drv.to_lowercase().starts_with(NET_CLASS);
                    let s = sv(&k, "Service").to_lowercase();
                    if !s.is_empty() {
                        own.insert(s);
                    }
                } else {
                    filters.extend(filters_of(&k));
                }
            }
        }
    }
    // a package can bring more services than its devices name (AMD Crash Defender's two): Windows
    // lists it as their owner, or their files are in its folder in the store
    let store = format!(r"\{}\", p.key.to_lowercase());
    for s in subkeys(&services) {
        let Some(k) = open(&services, &s) else { continue };
        let owners: Vec<String> = k.get_value("Owners").unwrap_or_default();
        if own.contains(&s.to_lowercase()) || brought(&owners, &p.inf) || sv(&k, "ImagePath").to_lowercase().contains(&store) {
            let boot = k.get_value::<u32, _>("Start").is_ok_and(|v| v == 0);
            u.boot |= boot;
            u.boot_own |= boot && !windows_too(&owners);
            own.insert(s.to_lowercase());
        }
    }
    u.filter = own.iter().any(|s| filters.contains(s));
    u
}

/// Whether a driver may go with the program that brought it: never one of Microsoft's, one a real
/// device uses or used (it may only be unplugged), one Windows needs to start, one that filters
/// other devices, or one no device uses (it may be for hardware that was never plugged in).
fn may_go(p: &Package, u: &DriverUse) -> bool {
    is_oem_inf(&p.inf)
        && !p.provider.trim().to_lowercase().starts_with("microsoft")
        && !(u.boot || u.filter || u.unsure)
        && !u.devices.is_empty()
        && u.devices.iter().all(|d| d.id.to_uppercase().starts_with(r"ROOT\"))
}

/// "Voicemod (voicemodvad.inf)": its devices' names and its own INF.
pub(crate) fn driver_shown(p: &Package, u: &DriverUse) -> String {
    let mut names: Vec<&str> = Vec::new();
    for d in u.devices.iter().map(|d| d.name.as_str()).filter(|n| !n.is_empty()) {
        if !names.contains(&d) {
            names.push(d);
        }
    }
    if names.is_empty() { p.name.clone() } else { format!("{} ({})", names.join(", "), p.name) }
}

/// First words of a company's name that don't tell which company it is.
const NO_MAKER: &[&str] = &[
    "the", "beijing", "chengdu", "dongguan", "guangdong", "guangzhou", "hangzhou", "nanjing", "shanghai", "shenzhen", "suzhou", "wuhan", "xiamen", "zhuhai",
];

/// The word that names a maker: "voicemod" for "Voicemod S.L.", "huion" for "Shenzhen Huion …".
fn maker_word(s: &str) -> String {
    let mut words = s.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase());
    words.find(|w| !w.is_empty() && !NO_MAKER.contains(&w.as_str())).unwrap_or_default()
}

/// A maker of many programs that may share a driver: `SHARED_KEYS`' vendors, also under their longer
/// names ("ASUSTeK", "Intel(R)", "Advanced Micro Devices").
fn ships_many(maker: &str) -> bool {
    ["advanced", "giga-byte", "micro-star"].contains(&maker) || SHARED_KEYS.iter().filter_map(|k| k.split(' ').next()).any(|k| maker.starts_with(k))
}

/// Why a driver from the program's own folder isn't ticked (`WHY`). "maker": another company made
/// it, by the word that names it ("Voicemod S.L." is the maker of "Voicemod Inc., Sucursal en
/// España"'s). "sibling": the program's maker did, but something else may use the driver: the maker
/// has another program installed or ships many (`ships_many`), or it is a virtual network adapter's
/// (VPN programs of other makers make their adapters with TAP-Windows' driver). "": the program's
/// own, ticked. The first two were one, and the card called the driver of ASUS's noise cancelation
/// "made by another company", because more of ASUS's programs are installed (13900KS, 2026-12-23).
fn driver_why(provider: &str, r: &Removed, inst: &Installed, net: bool) -> &'static str {
    let v = maker_word(provider);
    if v.is_empty() || (v != maker_word(&r.publisher) && v != maker_word(&r.name)) {
        "maker"
    } else if net || ships_many(&v) || !is_publisher_folder(&v, &v) || inst.taken(&v) {
        "sibling"
    } else {
        ""
    }
}

/// Run pnputil; Ok(true) when the change is complete only after a restart. Its exit code can be trusted for
/// driver packages (127 and 2 for one that isn't there, 5 without rights), but not for devices: see `remove_device`.
pub(crate) fn pnputil(args: &[&str]) -> Result<bool, String> {
    let o = util::run("pnputil.exe", args, Duration::from_secs(300))?;
    match o.code {
        _ if o.timed_out => Err(tr!("超时")),
        Some(0) => Ok(false),
        Some(3010) => Ok(true),
        _ => Err(crate::cleanup::last_line(&o.stdout, &o.stderr)),
    }
}

/// Remove a device and Windows' record of it. Windows is asked afterwards whether the record is gone:
/// pnputil ends its device commands with 0 even when nothing was done (a device that doesn't exist, and a
/// refused `/restart-device`; 13900KS, Windows 11 26300, 2027-01-01), so a record that stayed was reported as
/// removed. Ok(true) when it goes at the next restart.
pub(crate) fn remove_device(id: &str) -> Result<bool, String> {
    let there = || {
        // the record goes before pnputil ends; a second of patience costs nothing
        (0..4).all(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(350));
            }
            crate::system::has_record(id)
        })
    };
    removed(pnputil(&["/remove-device", id]), &there, &|| crate::system::device_problem(id))
}

/// What pnputil's answer to `/remove-device` is worth: `there` says whether the record is still there,
/// `problem` the problem code of a device that is still running.
fn removed(ran: Result<bool, String>, there: &dyn Fn() -> bool, problem: &dyn Fn() -> Option<u32>) -> Result<bool, String> {
    if ran != Ok(false) || !there() {
        return ran;
    }
    // 14: needs a restart of the PC, 21: Windows is removing it
    if matches!(problem(), Some(14 | 21)) {
        return Ok(true);
    }
    crate::util::log("pnputil /remove-device ended with 0, but Windows still has the record");
    Err(tr!("Windows 没有删掉这个设备的记录"))
}

/// Remove the software-made devices of a driver, then its package. What uses it is looked at again
/// first. The devices go first: a package Windows takes away from under a `ROOT\…` device leaves
/// that device behind without a driver. Also says whether Windows wants a restart, which a step
/// before the one that failed may have asked for.
fn remove_driver(inf: &str) -> (bool, Result<(), String>) {
    let p = packages().into_iter().find(|p| p.inf.eq_ignore_ascii_case(inf)).unwrap_or_default();
    let u = driver_use(&p);
    if !may_go(&p, &u) {
        return (false, Err(tr!("现在有别的设备在用这个驱动，没有删除")));
    }
    let mut reboot = false;
    let mut step = |r: Result<bool, String>| r.map(|r| reboot |= r);
    let done = u.devices.iter().try_for_each(|d| step(remove_device(&d.id))).and_then(|_| step(pnputil(&["/delete-driver", &p.inf, "/uninstall"])));
    (reboot, done)
}

/// What `r` left behind now.
fn find(r: &Removed, inst: &Installed) -> Vec<Leftover> {
    if inst.has_again(r) {
        return vec![];
    }
    let pl = places(r, inst);
    if pl.is_empty() {
        return vec![];
    }
    let mut f = Finder { places: &pl, out: Vec::new(), progids: HashMap::new(), clsids: HashMap::new() };
    let machine = r.scope == "machine";
    // the folders themselves
    for p in &pl {
        let path = Path::new(&p.shown);
        if !path.is_dir() || is_link(path) {
            continue;
        }
        let (size, files) = util::dir_size(path);
        // an empty folder beside it is nothing to clean (still a place for the keys named like it)
        if !p.own && files == 0 {
            continue;
        }
        let id = hash(&format!("folder|folder|{}|", p.shown));
        let admin = !in_profile(&p.shown);
        let mut lvl = p.lvl();
        if lvl == 0 {
            let parts = generic_parts(r, &p.norm);
            if holds_user_data(path, &parts) {
                lvl = 2;
                // what is left of the program itself (`Application`) still goes by default
                for part in parts {
                    let sub = path.join(&part);
                    let shown = sub.to_string_lossy().to_string();
                    if !sub.is_dir() || is_link(&sub) || inst.owns(&norm(&shown)) {
                        continue;
                    }
                    let (size, files) = util::dir_size(&sub);
                    let id = hash(&format!("folder|folder|{shown}|"));
                    f.out.push(Leftover { id, kind: "folder".into(), group: "folder".into(), path: shown, value: None, target: String::new(), size, files, default_on: true, why: String::new(), admin });
                }
            }
        }
        f.out.push(Leftover { id, kind: "folder".into(), group: "folder".into(), path: p.shown.clone(), value: None, target: String::new(), size, files, default_on: lvl == 0, why: WHY[lvl as usize].into(), admin });
    }
    f.shortcuts(machine, &menu_names(r, inst));
    f.tasks(!machine);
    if machine {
        f.services();
        f.drivers(r, inst);
    }
    let mut place_names: Vec<(String, u8)> = pl.iter().map(|p| (leaf(&p.norm).to_string(), p.lvl())).filter(|(n, _)| !n.is_empty()).collect();
    for n in beside_names(r, inst, &pl) {
        if !place_names.iter().any(|(p, _)| *p == n) {
            place_names.push((n, 2));
        }
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    f.classes(&hkcu, HKCU_NAME, r"Software\Classes");
    if machine {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        f.classes(&hklm, HKLM_NAME, r"SOFTWARE\Classes");
        f.software(&hklm, HKLM_NAME, "SOFTWARE", r, &place_names, inst);
    }
    f.software(&hkcu, HKCU_NAME, "Software", r, &place_names, inst);
    f.user_only(&hkcu);
    // a value inside a key that goes anyway is not listed twice
    let keys: Vec<String> = f.out.iter().filter(|x| x.kind == "key").map(|x| x.path.to_lowercase()).collect();
    f.out.retain(|x| x.kind == "key" || x.kind != "value" || !keys.iter().any(|k| under(&x.path.to_lowercase(), k)));
    let keys2 = keys.clone();
    f.out.retain(|x| x.kind != "key" || !keys2.iter().any(|k| k != &x.path.to_lowercase() && under(&x.path.to_lowercase(), k)));
    f.out
}

/// Every remembered uninstall with what it left behind. Programs with nothing left are dropped from
/// the record, except within a day of the uninstall (the window says 没有找到残留 then).
pub fn scan() -> Vec<LeftoverSet> {
    let others: Vec<LeftoverSet> = old_card_sets().into_iter().chain(old_board_set()).chain(orphan_set()).collect();
    let list = load();
    if list.is_empty() {
        return others;
    }
    let inst = installed_now();
    let day_ago = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d %H:%M").to_string();
    let mut sets = Vec::new();
    let mut empty: HashSet<String> = HashSet::new();
    for r in list.iter().rev() {
        // kept in the record, but not shown while the program is there again
        if inst.has_again(r) {
            continue;
        }
        let items = find(r, &inst);
        if !items.is_empty() || r.when >= day_ago {
            sets.push(LeftoverSet { key: r.key(), name: r.name.clone(), when: r.when.clone(), items, cleaned: r.cleaned, orphans: None, old_card: None, old_board: None });
        } else {
            empty.insert(r.key());
        }
    }
    {
        // read again: an uninstall may have ended, or a card been dismissed, while this looked around
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut now = load();
        let before = now.len();
        now.retain(|r| !empty.contains(&r.key()));
        if now.len() != before {
            save(&now);
        }
        sets.retain(|s| now.iter().any(|r| r.key() == s.key));
    }
    let n: usize = sets.iter().map(|s| s.items.len()).sum();
    log(&tr!("卸载残留：{p} 个卸载过的软件，找到 {n} 项残留", p = sets.len(), n));
    sets.extend(others);
    sets
}

/// What graphics cards that are no longer in the PC left (`oldgpu.rs`), one set per maker.
fn old_card_sets() -> Vec<LeftoverSet> {
    let one = |(maker, look): (oldgpu::Maker, Option<oldgpu::Look>)| {
        let set = |items, cleaned, old_card| LeftoverSet { key: maker.key().into(), name: old_card_name(maker), when: String::new(), items, cleaned, orphans: None, old_card, old_board: None };
        let cleaned = oldgpu::cleaned_lately(maker);
        match look {
            Some(l) if oldgpu::hidden(maker, &l.state.card) => None,
            Some(l) => {
                let n = |kind: &str| l.items.iter().filter(|x| x.kind == kind).count();
                let (packages, records) = (n("driver"), n("device"));
                let card = if l.state.card.is_empty() { "a card Windows has no record of" } else { &l.state.card };
                log(&format!(
                    "old graphics card ({}): {card} is gone, {} of its programs, {packages} driver packages, {records} device records and {} other items left ({})",
                    l.state.maker,
                    l.state.programs.len(),
                    l.items.len() - packages - records,
                    l.state.phase
                ));
                Some(set(l.items, cleaned, Some(l.state)))
            }
            None => (cleaned > 0).then(|| set(vec![], cleaned, None)),
        }
    };
    oldgpu::looks().into_iter().filter_map(one).collect()
}

fn old_card_name(maker: oldgpu::Maker) -> String {
    tr!("拆下的 {maker} 显卡", maker = maker.name())
}

/// What a mainboard this Windows ran on before left (`oldboard.rs`).
fn old_board_set() -> Option<LeftoverSet> {
    let set = |items, cleaned, old_board| LeftoverSet { key: oldboard::KEY.into(), name: old_board_name(), when: String::new(), items, cleaned, orphans: None, old_card: None, old_board };
    let cleaned = oldboard::cleaned_lately();
    match oldboard::look() {
        Some(_) if oldboard::hidden() => None,
        Some(l) => {
            let packages = l.items.iter().filter(|x| x.kind == "driver").count();
            log(&format!("old mainboard ({}): {packages} driver packages and {} device records left", l.state.boards.join(", "), l.items.len() - packages));
            Some(set(l.items, cleaned, Some(l.state)))
        }
        None => (cleaned > 0).then(|| set(vec![], cleaned, None)),
    }
}

fn old_board_name() -> String {
    tr!("换下的旧主板")
}

/// ASUS's leftovers from before RigWise (`orphans.rs`), unless something else of ASUS's is there.
fn orphan_set() -> Option<LeftoverSet> {
    let set = |items, cleaned, orphans| LeftoverSet { key: orphans::KEY.into(), name: tr!("华硕 Armoury Crate"), when: String::new(), items, cleaned, orphans, old_card: None, old_board: None };
    let look = orphans::look();
    let cleaned = orphans::cleaned_lately();
    match look {
        Some(l) if l.state.hidden || !matches!(l.state.phase, "disable" | "restart" | "ready") => None,
        Some(l) => {
            log(&tr!("华硕残留：{services} 个服务，{n} 项可以清理", services = l.state.services.len(), n = l.items.len()));
            Some(set(l.items, cleaned, Some(l.state)))
        }
        None => (cleaned > 0).then(|| set(vec![], cleaned, None)),
    }
}

/// A leftover for `orphans.rs`, `oldgpu.rs` or `oldboard.rs`, with the id every look gives it again.
pub(crate) fn item(kind: &str, path: &str, target: &str, on: bool) -> Leftover {
    Leftover {
        id: hash(&format!("{kind}|{kind}|{path}|")),
        kind: kind.into(),
        group: kind.into(),
        path: path.into(),
        value: None,
        target: target.into(),
        size: 0,
        files: 0,
        default_on: on,
        why: if on { "" } else { WHY[2] }.into(),
        admin: true,
    }
}

pub(crate) fn folder_item(path: &Path, on: bool) -> Leftover {
    let (size, files) = util::dir_size(path);
    Leftover { size, files, ..item("folder", &path.to_string_lossy(), "", on) }
}

/// Scheduled tasks that run nothing but programs in these folders.
pub(crate) fn tasks_in(dirs: &[PathBuf]) -> Vec<Leftover> {
    in_folders(dirs, |f| f.tasks(false))
}

/// The same, and the services whose program is in these folders.
pub(crate) fn started_from(dirs: &[PathBuf]) -> Vec<Leftover> {
    in_folders(dirs, |f| {
        f.tasks(false);
        f.services();
    })
}

/// A service that is still there runs a program in this folder: it was left unticked, or it is running and
/// couldn't be deleted.
fn serves(folder: &str) -> bool {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let going = |s: &str| open(&root, &format!(r"SYSTEM\CurrentControlSet\Services\{s}")).is_none_or(|k| k.get_value::<u32, _>("DeleteFlag").is_ok_and(|v| v == 1));
    in_folders(&[PathBuf::from(folder)], |f| f.services()).iter().any(|s| !going(&s.path))
}

fn in_folders(dirs: &[PathBuf], look: impl Fn(&mut Finder)) -> Vec<Leftover> {
    let places: Vec<Place> = dirs.iter().map(|d| d.to_string_lossy().to_string()).map(|shown| Place { norm: norm(&shown), shown, own: true, std: true }).collect();
    let mut f = Finder { places: &places, out: Vec::new(), progids: HashMap::new(), clsids: HashMap::new() };
    look(&mut f);
    f.out
}

/// The names of the keys in one key ("HKEY_…\SOFTWARE\NVIDIA Corporation"), and "" when it has values of its own.
pub(crate) fn key_names(full: &str) -> Vec<String> {
    let Some(k) = registry::split_key(full).and_then(|(hive, sub)| open(&RegKey::predef(hive), &sub)) else { return vec![] };
    let mut names = subkeys(&k);
    if !util::key_values(&k).is_empty() {
        names.push(String::new());
    }
    names
}

// ------------------------------------------------------------------ removing

/// Move a file or folder to the Recycle Bin in this process. Windows asks before it deletes one
/// that is too big for the Recycle Bin (FOF_WANTNUKEWARNING) instead of deleting it silently.
pub(crate) fn recycle_here(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    use windows::core::PCWSTR;
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_SILENT.0 | FOF_NOERRORUI.0 | FOF_WANTNUKEWARNING.0) as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err(tr!("取消了"));
    }
    Err(tr!("没能移到回收站（错误 0x{code}），可能有文件正被使用", code = format!("{r:X}")))
}

/// `RigWise.exe --recycle <path as UTF-16 hex>`: the normal-rights copy the elevated app starts for
/// files in the user's profile (see the module comment). Exit code 0 = gone, 1 = still there.
pub fn recycle_helper(arg: Option<&String>) -> i32 {
    let Some(hexed) = arg else { return 1 };
    let units: Option<Vec<u16>> = (0..hexed.len() / 4).map(|i| hexed.get(i * 4..i * 4 + 4).and_then(|h| u16::from_str_radix(h, 16).ok())).collect();
    let Some(units) = units.filter(|u| !u.is_empty() && hexed.len() % 4 == 0) else { return 1 };
    let path = PathBuf::from(String::from_utf16_lossy(&units));
    // only absolute paths in the user's own profile
    if !in_profile(&path.to_string_lossy()) {
        return 1;
    }
    match recycle_here(&path) {
        Ok(()) => 0,
        Err(e) => {
            log(&tr!("移到回收站失败：{path}：{e}", path = path.display().to_string(), e));
            1
        }
    }
}

fn recycle(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if util::is_admin() && in_profile(path) {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let hexed: String = path.encode_utf16().map(|u| format!("{u:04x}")).collect();
        let o = crate::elevation::run_as_user(&exe.to_string_lossy(), &["--recycle".to_string(), hexed], Duration::from_secs(1800))?;
        if fs::symlink_metadata(p).is_err() {
            return Ok(());
        }
        return Err(if o.timed_out { tr!("等了 30 分钟还没移完") } else { tr!("没能移到回收站，可能有文件正被使用，或者在 Windows 的提示里取消了") });
    }
    if util::is_admin() {
        return recycle_checked(p);
    }
    recycle_here(p)
}

/// Open a file or folder on the entry itself, never through a link, and check that it is no link
/// and that its real path is `p`. `pin`: without FILE_SHARE_DELETE, so nobody can rename or delete
/// it while the handle is open (read access, because an open for attributes alone takes no part in
/// sharing).
fn open_checked(p: &Path, pin: bool) -> Result<fs::File, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_READ_DATA: u32 = 0x1;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let shown = p.display().to_string();
    let f = fs::OpenOptions::new()
        .access_mode(FILE_READ_DATA | FILE_READ_ATTRIBUTES)
        .share_mode(if pin { 0x3 } else { 0x7 })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(p)
        .map_err(|e| tr!("打不开 {path}：{e}", path = shown.clone(), e = e.to_string()))?;
    let link = f.metadata().map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(true);
    let real = util::final_path(&f).map(|r| norm(&r)).unwrap_or_default();
    if link || real != norm(&shown) {
        return Err(tr!("{path} 现在是一个链接，或者指向了别的地方，没有动它", path = shown));
    }
    Ok(f)
}

/// The elevated app's move of something outside the user's profile, which a normal-rights program
/// may be able to change (`C:\Riot Games` gives Authenticated Users modify; a folder in ProgramData
/// may have been made by one): every folder above it is opened and held so it can't be renamed or
/// swapped for a junction while the move runs, each one and the item itself must be what its path
/// says (no link, same real path), and only then is it moved. If the item itself is swapped for a
/// link after the check, the move takes the link, not what it points to.
fn recycle_checked(p: &Path) -> Result<(), String> {
    let mut pins = Vec::new();
    let above: Vec<&Path> = p.ancestors().skip(1).filter(|a| a.parent().is_some()).collect();
    for a in above.iter().rev() {
        pins.push(open_checked(a, true)?);
    }
    drop(open_checked(p, false)?);
    fits_in_bin(p)?;
    let r = recycle_here(p);
    drop(pins);
    r
}

/// What doesn't fit in the Recycle Bin Windows deletes for good, after its own warning
/// (FOF_WANTNUKEWARNING). Moving into the bin is one rename, but a permanent delete goes through the
/// folder item by item, and the elevated app must not do that in a folder a normal-rights program
/// may change: it could swap a subfolder for a junction while the delete runs, and the delete would
/// go on in whatever that points to. So the elevated app refuses anything the bin can't take: its
/// size against the bin's limit for that drive (Explorer's per-volume `MaxCapacity` in MB, else
/// Windows' default of about 5 % of the drive), or a drive whose bin is set to delete at once.
fn fits_in_bin(p: &Path) -> Result<(), String> {
    let size = if p.is_dir() { util::dir_size(p).0 } else { fs::symlink_metadata(p).map(|m| m.len()).unwrap_or(0) };
    let limit = bin_limit(p);
    match limit {
        Some(l) if size.saturating_mul(10) < l.saturating_mul(9) => Ok(()),
        _ => Err(tr!("{path} 有 {size}，放不进回收站：机灵不会以管理员身份把它直接永久删除，用不着的话请在资源管理器里自己删掉", path = p.display().to_string(), size = util::fmt_size(size))),
    }
}

/// The Recycle Bin's size limit for the drive `p` is on, in bytes; None when that bin deletes at
/// once (NukeOnDelete) or the drive can't be told.
fn bin_limit(p: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};
    use windows::core::HSTRING;
    let mut root = [0u16; 300];
    unsafe { GetVolumePathNameW(&HSTRING::from(p.as_os_str()), &mut root) }.ok()?;
    let end = root.iter().position(|c| *c == 0).unwrap_or(root.len());
    let root = HSTRING::from_wide(&root[..end]);
    let mut vol = [0u16; 64];
    unsafe { GetVolumeNameForVolumeMountPointW(&root, &mut vol) }.ok()?;
    let end = vol.iter().position(|c| *c == 0).unwrap_or(vol.len());
    // "\\?\Volume{guid}\"
    let vol = String::from_utf16_lossy(&vol[..end]);
    let guid = vol.split("Volume").nth(1)?.trim_end_matches('\\').to_string();
    if !guid.starts_with('{') {
        return None;
    }
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}")).ok();
    if key.as_ref().and_then(|k| k.get_value::<u32, _>("NukeOnDelete").ok()).unwrap_or(0) != 0 {
        return None;
    }
    if let Some(mb) = key.as_ref().and_then(|k| k.get_value::<u32, _>("MaxCapacity").ok()) {
        return Some(u64::from(mb) << 20);
    }
    let mut total = 0u64;
    unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut total), None) }.ok()?;
    Some(total / 20)
}

/// A folder only SYSTEM and administrators can change, along its whole length (above it,
/// `%ProgramData%` and the drive root are fine: normal programs may add folders there but not rename
/// or replace others'), with no link in it. A task or service the elevated app brings back runs whatever is in
/// its program's folder with its rights, so one whose folder is gone (the leftover folder went to
/// the Recycle Bin) or writable would let any program that makes that folder run as SYSTEM.
pub(crate) fn admin_folder(dir: &str) -> bool {
    let Some(c) = canon(dir) else { return false };
    let d = Path::new(&c);
    if !d.is_dir() {
        return false;
    }
    let pd = norm(&util::env("ProgramData"));
    let locked = |a: &Path| !is_link(a) && util::admin_only(a) == Some(true);
    locked(d) && d.ancestors().skip(1).filter(|a| a.parent().is_some()).all(|a| norm(&a.to_string_lossy()) == pd || locked(a))
}

/// The folder of the program a task action or service ImagePath runs.
pub(crate) fn program_folder(raw: &str) -> Option<String> {
    Path::new(&service_file(raw)?).parent().map(|p| p.to_string_lossy().to_string())
}

/// The program a task action or service ImagePath runs, normalized: also a driver's
/// `\SystemRoot\…` or `System32\…`, which Windows reads relative to the Windows folder.
pub(crate) fn service_file(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let win = util::windir();
    let low = raw.to_lowercase();
    let fixed = if let Some(rest) = low.strip_prefix(r"\systemroot\") {
        format!(r"{win}\{}", &raw[raw.len() - rest.len()..])
    } else if low.starts_with(r"system32\") {
        format!(r"{win}\{raw}")
    } else {
        raw.to_string()
    };
    target_of(&fixed)
}

/// Export a task as XML into the backup folder, delete it, then its folders that are empty now.
fn remove_task(path: &str, file: &Path) -> Result<(), String> {
    use windows::core::BSTR;
    let svc = crate::startup::task_service()?;
    unsafe {
        let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| e.message())?;
        let t = root.GetTask(&BSTR::from(path)).map_err(|e| e.message())?;
        let xml = t.Xml().map_err(|e| e.message())?.to_string();
        // schtasks reads the XML Task Scheduler wrote: UTF-16 with a BOM
        let mut bytes = vec![0xFF, 0xFE];
        for u in xml.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        util::write_atomic(file, bytes).map_err(|e| tr!("写备份失败：{e}", e = e.to_string()))?;
        root.DeleteTask(&BSTR::from(path), 0).map_err(|e| if util::is_admin() { e.message() } else { tr!("需要管理员权限") })?;
        // \QuarkUpdaterUser\QuarkUpdater, then \QuarkUpdaterUser: DeleteFolder refuses a folder with anything in it
        let mut folder = path.rsplit_once('\\').map(|(f, _)| f.to_string()).unwrap_or_default();
        while !folder.is_empty() && !folder.to_lowercase().starts_with("\\microsoft") {
            if root.DeleteFolder(&BSTR::from(folder.as_str()), 0).is_err() {
                break;
            }
            folder = folder.rsplit_once('\\').map(|(f, _)| f.to_string()).unwrap_or_default();
        }
    }
    Ok(())
}

/// Delete a stopped service through the service manager (its key was exported first).
fn remove_service(name: &str) -> Result<(), String> {
    use windows::Win32::System::Services::*;
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| e.message())?;
        let h = OpenServiceW(scm, &HSTRING::from(name), SERVICE_QUERY_STATUS | 0x10000 /* DELETE */);
        let r = (|| {
            // its key came back from a backup and Windows hasn't started since: the service manager
            // doesn't know it yet
            let unknown = windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST.to_hresult();
            let h = h.map_err(|e| if e.code() == unknown { tr!("还原的服务要重启电脑后才会出现，重启前没法启动它。") } else { e.message() })?;
            let mut st = SERVICE_STATUS::default();
            let q = QueryServiceStatus(h, &mut st);
            let out = if q.is_ok() && st.dwCurrentState != SERVICE_STOPPED {
                Err(tr!("服务正在运行，没有删除"))
            } else {
                DeleteService(h).map_err(|e| e.message())
            };
            let _ = CloseServiceHandle(h);
            out
        })();
        let _ = CloseServiceHandle(scm);
        r
    }
}

/// How a leftover went.
enum Gone {
    Recycled,
    BackedUp,
    /// for good (a driver, a lighting part, a device's record): installing the program or the card again
    /// brings it back
    Deleted,
}

#[derive(Serialize, Deserialize)]
struct TaskBackup {
    file: String,
    path: String,
}

/// Remove the ticked leftovers of one program (see the module comment). `restore_point` is asked
/// first when registry items, tasks, services, drivers or lighting parts are among what is still found (folders and
/// shortcuts go to the Recycle Bin): it makes the restore point and answers false to stop before
/// anything changes (None), so the window can ask whether to go on without one.
pub fn clean(key: &str, ids: &[String], rep: &Reporter, restore_point: &mut dyn FnMut() -> bool) -> Result<Option<CleanResult>, String> {
    let orphan = key == orphans::KEY;
    let card = oldgpu::Maker::by_key(key);
    let board = key == oldboard::KEY;
    let r = if orphan || board || card.is_some() {
        let name = match card {
            Some(maker) => old_card_name(maker),
            None if board => old_board_name(),
            None => tr!("华硕 Armoury Crate"),
        };
        Removed { name, scope: "machine".into(), ..Default::default() }
    } else {
        load().into_iter().find(|r| r.key() == key).ok_or_else(|| tr!("找不到这个软件的记录了，请重新扫描"))?
    };
    let look = || match () {
        _ if orphan => orphans::look().map(|l| l.items).unwrap_or_default(),
        _ if board => oldboard::look().map(|l| l.items).unwrap_or_default(),
        _ => match card {
            Some(maker) => oldgpu::look(maker).map(|l| l.items).unwrap_or_default(),
            None => find(&r, &installed_now()),
        },
    };
    // looked for again right before anything goes: only what is still found counts
    let now = look();
    let chosen: Vec<&Leftover> = now.iter().filter(|x| ids.contains(&x.id)).collect();
    if chosen.iter().any(|x| x.admin) && !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    let mut res = CleanResult::default();
    let gone = ids.len().saturating_sub(chosen.len());
    if gone > 0 {
        res.messages.push(tr!("{n} 项扫描之后已经不在了（或者情况变了），没有改动", n = gone));
    }
    let needs_backup = chosen.iter().any(|x| matches!(x.kind.as_str(), "key" | "value" | "task" | "service"));
    if (needs_backup || chosen.iter().any(|x| matches!(x.kind.as_str(), "driver" | "light" | "device"))) && !restore_point() {
        return Ok(None);
    }
    // a graphics card in a Thunderbolt box may have come back while the restore point was made: then its
    // folders and settings stay (its drivers and records are checked one by one)
    let card_out = card.is_none_or(|maker| chosen.iter().all(|x| matches!(x.kind.as_str(), "driver" | "device")) || oldgpu::still_out(maker));
    let dir = if needs_backup { Some(registry::new_backup_dir()?) } else { None };
    let mut done_rows: Vec<RegIssue> = Vec::new();
    let mut tasks: Vec<TaskBackup> = Vec::new();
    let mut kept = 0usize;
    // what stops a start first, files last: tasks, drivers, services, values, keys, shortcuts, folders.
    // Lighting parts after them: the uninstaller of one deletes its driver's service and file for good, which
    // by then are backed up and in the Recycle Bin.
    let order = |x: &&Leftover| match x.kind.as_str() {
        "task" => 0,
        "driver" => 1,
        // after the packages, whose own devices' records go with them
        "service" | "device" => 2,
        "value" => 3,
        "key" => 4,
        "shortcut" => 5,
        "light" => 7,
        _ => 6,
    };
    let mut chosen = chosen;
    chosen.sort_by_key(order);
    for (n, x) in chosen.iter().enumerate() {
        rep.send(&x.id, "clean", &tr!("正在清理…"));
        let what = match &x.value {
            Some(v) => format!("{} → {v}", x.path),
            None if x.kind == "driver" => format!("{} · {}", x.target, x.path),
            None if matches!(x.kind.as_str(), "light" | "device") => x.target.clone(),
            None => x.path.clone(),
        };
        let row = |cat: &str| RegIssue {
            id: x.id.clone(),
            category: cat.into(),
            category_name: tr!("卸载残留"),
            key: x.path.clone(),
            value: x.value.clone(),
            detail: tr!("{name} 的残留", name = r.name),
            missing: x.target.clone(),
            file: String::new(),
            ignored: false,
        };
        let outcome: Result<Gone, String> = match x.kind.as_str() {
            kind if !card_out && !matches!(kind, "driver" | "device") => Err(tr!("显卡可能又装回来了，没有动它")),
            "key" | "value" => {
                let d = dir.as_ref().expect("backup folder");
                let file = d.join(format!("{:04}_leftover.reg", n + 1));
                match registry::split_key(&x.path) {
                    None => Err(tr!("键路径不对")),
                    Some((hive, sub)) => match registry::backup_and_delete(&row("leftover"), hive, &sub, &file) {
                        Ok(()) => {
                            kept += 1;
                            done_rows.push(RegIssue { file: format!("{:04}_leftover.reg", n + 1), ..row("leftover") });
                            Ok(Gone::BackedUp)
                        }
                        Err((e, note)) => {
                            if note.is_some() {
                                kept += 1;
                            } else {
                                let _ = fs::remove_file(&file);
                            }
                            Err(note.map(|n| tr!("{msg}。{note}", msg = e.clone(), note = crate::i18n::t(n))).unwrap_or(e))
                        }
                    },
                }
            }
            "task" => {
                let d = dir.as_ref().expect("backup folder");
                let fname = format!("{:04}_task.xml", n + 1);
                // the list the restore reads is written before the task goes: a task deleted with
                // no entry there could never come back
                tasks.push(TaskBackup { file: fname.clone(), path: x.path.clone() });
                let listed = util::write_atomic(&d.join("tasks.json"), serde_json::to_string_pretty(&tasks).unwrap_or_default())
                    .map_err(|e| tr!("写备份失败：{e}", e = e.to_string()));
                match listed.and_then(|_| remove_task(&x.path, &d.join(&fname))) {
                    Ok(()) => {
                        kept += 1;
                        done_rows.push(RegIssue { file: fname.clone(), ..row("leftover_task") });
                        Ok(Gone::BackedUp)
                    }
                    Err(e) => {
                        tasks.pop();
                        let _ = util::write_atomic(&d.join("tasks.json"), serde_json::to_string_pretty(&tasks).unwrap_or_default());
                        let _ = fs::remove_file(d.join(&fname));
                        Err(e)
                    }
                }
            }
            "service" => {
                let d = dir.as_ref().expect("backup folder");
                let file = d.join(format!("{:04}_service.reg", n + 1));
                let full = format!(r"{HKLM_NAME}\SYSTEM\CurrentControlSet\Services\{}", x.path);
                match registry::export_key(&full, &file).and_then(|_| remove_service(&x.path)) {
                    Ok(()) => {
                        kept += 1;
                        let mut i = row("leftover_service");
                        i.key = full;
                        i.file = format!("{:04}_service.reg", n + 1);
                        done_rows.push(i);
                        Ok(Gone::BackedUp)
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&file);
                        Err(e)
                    }
                }
            }
            "driver" => {
                let (reboot, done) = match card {
                    Some(maker) => oldgpu::remove(maker, &x.path),
                    None if board => oldboard::remove(&x.path),
                    None => remove_driver(&x.path),
                };
                if reboot {
                    res.reboot = true;
                    crate::system::mark_reboot_needed(&what);
                }
                done.map(|_| Gone::Deleted)
            }
            "device" => {
                let (reboot, done) = match card {
                    Some(maker) => oldgpu::remove_record(maker, &x.path),
                    None if board => oldboard::remove_record(&x.path),
                    None => (false, Err(tr!("未知的操作"))),
                };
                if reboot {
                    res.reboot = true;
                    crate::system::mark_reboot_needed(&what);
                }
                done.map(|_| Gone::Deleted)
            }
            "light" => {
                let (reboot, done) = orphans::remove_light(&x.path);
                if reboot {
                    res.reboot = true;
                    crate::system::mark_reboot_needed(&what);
                }
                done.map(|_| Gone::Deleted)
            }
            _ if (orphan && orphans::serves(&x.path)) || (card.is_some() && serves(&x.path)) => Err(tr!("它的服务还在，没有动它")),
            _ => recycle(&x.path).map(|_| Gone::Recycled),
        };
        match outcome {
            Ok(gone) => {
                res.done += 1;
                let msg = match gone {
                    Gone::Recycled => {
                        res.recycled += 1;
                        tr!("已移到回收站")
                    }
                    Gone::BackedUp => tr!("已删除（已备份）"),
                    Gone::Deleted => tr!("已删除"),
                };
                rep.send(&x.id, "done", &msg);
                log(&tr!("卸载残留 {name}：已清理 {what}", name = r.name, what));
            }
            Err(e) => {
                res.failed += 1;
                let msg = registry::plain_error(&e, util::is_admin());
                rep.send(&x.id, "error", &msg);
                res.messages.push(tr!("{what}：{msg}", what = what.clone(), msg));
                log(&tr!("卸载残留 {name}：没能清理 {what}：{e}", name = r.name, what, e));
            }
        }
    }
    if let Some(d) = &dir {
        if kept == 0 {
            let _ = fs::remove_dir_all(d);
        } else {
            if let Err(e) = util::write_atomic(&d.join("index.json"), serde_json::to_string_pretty(&done_rows).unwrap_or_default()) {
                let msg = tr!("备份清单没能写进 {dir}：{e}。备份文件都在那个文件夹里，但注册表页的备份列表可能显示不全", dir = d.display(), e = e.to_string());
                log(&msg);
                res.messages.push(msg);
            }
            res.backup = d.to_string_lossy().to_string();
        }
    }
    if orphan && res.done > 0 {
        orphans::drop_empty_folders();
        orphans::note_cleaned(res.done);
    }
    if let Some(maker) = card.filter(|_| res.done > 0) {
        oldgpu::note_cleaned(maker, res.done);
    }
    if board && res.done > 0 {
        oldboard::note_cleaned(res.done);
    }
    res.left = look().len();
    if res.done > 0 && !orphan && !board && card.is_none() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = load();
        if let Some(x) = list.iter_mut().find(|x| x.key() == key) {
            x.cleaned += res.done;
            save(&list);
        }
    }
    log(&tr!("卸载残留 {name}：清理了 {ok} 项（{bin} 项移到回收站），失败 {bad} 项，还剩 {left} 项", name = r.name, ok = res.done, bin = res.recycled, bad = res.failed, left = res.left));
    Ok(Some(res))
}

/// The programs a task's XML runs (`<Exec><Command>`), environment variables expanded.
fn task_commands(xml: &str) -> Vec<String> {
    let unescape = |s: &str| s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    xml.split("<Command>").skip(1).filter_map(|rest| rest.split_once("</Command>")).map(|(c, _)| util::expand_env(&unescape(c.trim()))).collect()
}

/// A task file as Task Scheduler exported it: UTF-16 with a byte-order mark (UTF-8 accepted too).
pub(crate) fn read_task_xml(p: &Path) -> Option<String> {
    let b = fs::read(p).ok()?;
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    String::from_utf8(b).ok()
}

/// The tasks a registry backup holds (`tasks.json`): restored with schtasks from the XML exported
/// before they were deleted, with the app's own rights or, for a backup in the user's folder, the
/// desktop user's normal rights. The elevated app brings a task back with its admin rights only when
/// every program it runs sits in a folder only administrators can change (`admin_folder`); any
/// other is created with the desktop user's normal rights, which works for the user's own tasks
/// (Quark's updater) and fails, as it should, for a SYSTEM task whose folder is gone or writable.
/// (restored, failed, a sentence per task left out)
pub(crate) fn restore_tasks(dir: &Path, own_rights: bool) -> (usize, usize, Vec<String>) {
    let list: Vec<TaskBackup> = fs::read_to_string(dir.join("tasks.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    // tasks the backup's index says were deleted but the task list doesn't hold (it was lost or
    // damaged): they can't come back, which counts as failed, not as nothing to do
    let indexed = fs::read_to_string(dir.join("index.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
        .map(|rows| rows.iter().filter(|r| r.get("category").and_then(|c| c.as_str()) == Some("leftover_task")).count())
        .unwrap_or(0);
    let lost = indexed.saturating_sub(list.len());
    let elevated = own_rights && util::is_admin();
    let (mut ok, mut bad, mut notes) = (0, lost, Vec::new());
    if lost > 0 {
        notes.push(tr!("{n} 个计划任务没法还原：这份备份里记录任务的清单丢了或坏了", n = lost));
    }
    for b in list {
        if b.file.contains(['\\', '/']) || b.file.contains("..") {
            bad += 1;
            continue;
        }
        let file = dir.join(&b.file);
        let xml = file.to_string_lossy().to_string();
        let args = ["/Create".to_string(), "/TN".to_string(), b.path.clone(), "/XML".to_string(), xml, "/F".to_string()];
        let cmds = read_task_xml(&file).map(|x| task_commands(&x)).unwrap_or_default();
        let unsafe_cmd = cmds.iter().find(|c| !program_folder(&format!("\"{c}\"")).is_some_and(|d| admin_folder(&d))).cloned();
        let as_user = !own_rights || (elevated && (cmds.is_empty() || unsafe_cmd.is_some()));
        let o = if as_user && elevated {
            // the backup folder is admin-only: schtasks with the user's rights reads a copy made for it
            crate::elevation::user_readable_copy(&file).and_then(|copy| {
                let mut a = args.clone();
                a[4] = copy.path().to_string_lossy().to_string();
                crate::elevation::run_as_user("schtasks.exe", &a, Duration::from_secs(60))
            })
        } else if as_user {
            crate::elevation::run_as_user("schtasks.exe", &args, Duration::from_secs(60))
        } else {
            let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            util::run("schtasks.exe", &a, Duration::from_secs(60))
        };
        match o {
            Ok(o) if o.ok() => ok += 1,
            _ if elevated && as_user => {
                bad += 1;
                notes.push(match unsafe_cmd {
                    Some(program) => tr!("计划任务 {task} 没有还原：它要运行的 {program} 所在的文件夹已经不在了，或者普通程序也能改，用管理员权限把它建回去会让放到那里的任何程序以高权限运行", task = b.path, program),
                    // no program in the XML (no Exec action, or the file unreadable)
                    None => tr!("计划任务 {task} 没有还原：备份里读不出它要运行的程序，所以只用普通权限试过，没有成功", task = b.path),
                });
            }
            _ => bad += 1,
        }
    }
    (ok, bad, notes)
}

/// A program (or folder) that an HKLM key in a .reg backup would let elevated code run or load.
#[derive(Debug, PartialEq)]
pub(crate) struct RegProgram {
    /// "service", "com", "typelib", "apppath" or "apppath-folder" (App Paths' `Path`: folders a
    /// program started through it searches for its DLLs)
    pub kind: &'static str,
    /// the service's name, else the key
    pub name: String,
    /// the program, or for "apppath-folder" the folder, environment variables expanded
    pub program: String,
}

/// Every string value of a .reg file in reg.exe's export format (UTF-16; REG_SZ as a quoted string,
/// REG_EXPAND_SZ as `hex(2):` UTF-16 bytes over continued lines): (key, value name in lower case,
/// "" for the default, value).
fn reg_strings(text: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_end();
        if let Some(k) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = k.to_string();
            continue;
        }
        // the name: @ or a quoted string with \" and \\ in it
        let (name, rest) = if let Some(r) = line.strip_prefix("@=") {
            (String::new(), r)
        } else if let Some(r) = line.strip_prefix('"') {
            let mut name = String::new();
            let mut chars = r.char_indices();
            let mut end = None;
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => name.extend(chars.next().map(|(_, c)| c)),
                    '"' => {
                        end = Some(i);
                        break;
                    }
                    c => name.push(c),
                }
            }
            let Some(rest) = end.and_then(|e| r[e + 1..].strip_prefix('=')) else { continue };
            (name.to_lowercase(), rest)
        } else {
            continue;
        };
        // REG_EXPAND_SZ, and a REG_SZ the backup had to write as bytes (registry.rs `reg_text`)
        let value = if let Some(hex) = rest.strip_prefix("hex(2):").or_else(|| rest.strip_prefix("hex(1):")) {
            let mut all = hex.trim_end_matches('\\').to_string();
            let mut more = hex.ends_with('\\');
            while more {
                let Some(next) = lines.next() else { break };
                let next = next.trim();
                more = next.ends_with('\\');
                all.push(',');
                all.push_str(next.trim_end_matches('\\'));
            }
            let bytes: Vec<u8> = all.split(',').filter_map(|h| u8::from_str_radix(h.trim(), 16).ok()).collect();
            let u: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            // Windows reads such a string up to its first NUL
            String::from_utf16_lossy(&u).split('\0').next().unwrap_or_default().to_string()
        } else if let Some(inner) = rest.trim().strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => out.extend(chars.next()),
                    c => out.push(c),
                }
            }
            out
        } else {
            // a dword, binary or multi-string value: never a program here
            let mut more = rest.ends_with('\\');
            while more {
                more = lines.next().is_some_and(|n| n.trim_end().ends_with('\\'));
            }
            continue;
        };
        out.push((current.clone(), name, value));
    }
    out
}

/// The programs an elevated `reg import` of this backup would let SYSTEM or administrators' programs
/// run or load: services' ImagePath, COM servers (InprocServer32, LocalServer32, InprocHandler32),
/// type library files, App Paths' program and its `Path` folders, all under HKLM. Keys under HKCU
/// are left out: elevated programs don't take COM classes or App Paths from the user's hive.
pub(crate) fn programs_in_reg(file: &Path) -> Vec<RegProgram> {
    let Some(text) = read_task_xml(file) else { return vec![] };
    let mut out = Vec::new();
    for (key, name, value) in reg_strings(&text) {
        let parts: Vec<String> = key.split('\\').map(|p| p.to_ascii_lowercase()).collect();
        if parts.first().map(String::as_str) != Some("hkey_local_machine") {
            continue;
        }
        let v = util::expand_env(&value);
        let push = |out: &mut Vec<RegProgram>, kind: &'static str, n: String, program: String| out.push(RegProgram { kind, name: n, program });
        // HKLM\SYSTEM\<control set>\Services\<name>
        if parts.len() == 5 && parts[1] == "system" && (parts[2] == "currentcontrolset" || parts[2].starts_with("controlset")) && parts[3] == "services" {
            if name == "imagepath" {
                push(&mut out, "service", key.rsplit('\\').next().unwrap_or("").to_string(), v);
            }
            continue;
        }
        if parts.len() < 3 || parts[1] != "software" {
            continue;
        }
        // HKLM\SOFTWARE[\WOW6432Node]\Classes[\WOW6432Node]\…
        let mut i = 2;
        if parts.get(i).map(String::as_str) == Some("wow6432node") {
            i += 1;
        }
        if parts.get(i).map(String::as_str) == Some("classes") {
            i += 1;
            if parts.get(i).map(String::as_str) == Some("wow6432node") {
                i += 1;
            }
            let rest = &parts[i.min(parts.len())..];
            let server = ["inprocserver32", "localserver32", "inprochandler32"];
            if rest.len() == 3 && rest[0] == "clsid" && server.contains(&rest[2].as_str()) && name.is_empty() {
                push(&mut out, "com", key.clone(), v);
            } else if rest.len() == 5 && rest[0] == "typelib" && ["win32", "win64", "win16", "arm64"].contains(&rest[4].as_str()) && name.is_empty() {
                // "C:\x\a.dll\2": a type library kept as resource 2 of a.dll
                let file = match v.rsplit_once('\\') {
                    Some((f, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => f.to_string(),
                    _ => v,
                };
                push(&mut out, "typelib", key.clone(), file);
            }
            continue;
        }
        // HKLM\SOFTWARE[\WOW6432Node]\Microsoft\Windows\CurrentVersion\App Paths\<exe>
        let rest = &parts[i.min(parts.len())..];
        if rest.len() == 5 && rest[0] == "microsoft" && rest[1] == "windows" && rest[2] == "currentversion" && rest[3] == "app paths" {
            if name.is_empty() {
                push(&mut out, "apppath", key.clone(), v);
            } else if name == "path" {
                for d in v.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    push(&mut out, "apppath-folder", key.clone(), d.to_string());
                }
            }
        }
    }
    out
}

/// The folder an elevated import must find admin-only for this program (`admin_folder`): the
/// program's folder, or the folder itself for App Paths' `Path`. None for a bare file name, which
/// Windows looks for in its own folders.
pub(crate) fn reg_program_folder(p: &RegProgram) -> Option<String> {
    if p.kind == "apppath-folder" {
        return Some(p.program.trim().trim_matches('"').trim_end_matches('\\').to_string());
    }
    program_folder(&p.program)
}

/// Whether restoring this program's key with administrator rights is safe: its folder exists and
/// only administrators can change it, and the same holds for every name Windows tries before it when
/// the path has no quotes (`C:\ProgramData\Node.js` for `C:\ProgramData\Node.js Tools\svc.exe`). A bare
/// file name ("combase.dll") is.
pub(crate) fn reg_program_safe(p: &RegProgram) -> bool {
    let bare = {
        let t = p.program.trim().trim_matches('"');
        !t.is_empty() && !t.contains('\\') && !t.contains('/') && p.kind != "apppath-folder"
    };
    let folder = |f: &str| Path::new(f).parent().is_some_and(|d| admin_folder(&d.to_string_lossy()));
    bare || (reg_program_folder(p).is_some_and(|d| admin_folder(&d)) && (p.kind == "apppath-folder" || registry::tried_before(&p.program).iter().all(|f| folder(f))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// pnputil says 0 whatever came of it: what Windows still has afterwards decides.
    #[test]
    fn a_device_record_that_stayed_is_not_called_removed() {
        let run = |ran: Result<bool, String>, there: bool, problem: Option<u32>| removed(ran, &|| there, &|| problem);
        assert_eq!(run(Ok(false), false, None), Ok(false), "gone");
        assert!(run(Ok(false), true, None).is_err(), "0, and still there");
        // the device runs on with a fault of its own, or without one
        assert!(run(Ok(false), true, Some(0)).is_err() && run(Ok(false), true, Some(43)).is_err());
        // it goes at the next restart: Windows says so itself, or marks the device
        assert_eq!(run(Ok(true), true, None), Ok(true));
        assert_eq!(run(Ok(false), true, Some(21)), Ok(true));
        assert_eq!(run(Ok(false), true, Some(14)), Ok(true));
        // pnputil's own refusal stays what it is
        assert_eq!(run(Err("no".into()), true, None), Err("no".into()));
    }

    /// Nothing is removed: a made-up device has no record, so there is nothing left of it either, and pnputil
    /// answers 0 to it. `cargo test --lib live_remove_made_up_device -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_remove_made_up_device() {
        let id = r"ROOT\RIGWISE_NO_SUCH_DEVICE\0000";
        println!("pnputil: {:?}", pnputil(&["/remove-device", id]));
        assert_eq!(remove_device(id), Ok(false));
    }

    /// Makes a device of its own that no driver runs (ROOT\RIGWISE_TEST_DEVICE), and removes its record the way the
    /// clean-ups do. Changes this PC for a moment, needs administrator rights, and does nothing without
    /// RIGWISE_TEST_DEVICE=1: `cargo test --lib live_remove_own_device -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_remove_own_device() {
        use windows::Win32::Devices::DeviceAndDriverInstallation as di;
        if std::env::var("RIGWISE_TEST_DEVICE").as_deref() != Ok("1") {
            return println!("RIGWISE_TEST_DEVICE isn't 1: nothing done");
        }
        // {4d36e97e-e325-11ce-bfc1-08002be10318}: the class of devices Windows knows nothing about
        let class = windows::core::GUID::from_u128(0x4d36e97e_e325_11ce_bfc1_08002be10318);
        let id = unsafe {
            let set = di::SetupDiCreateDeviceInfoList(Some(&class), None).unwrap();
            let mut d = di::SP_DEVINFO_DATA { cbSize: std::mem::size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
            di::SetupDiCreateDeviceInfoW(set, windows::core::w!("RIGWISE_TEST_DEVICE"), &class, windows::core::w!("RigWise test device"), None, di::DICD_GENERATE_ID, Some(&mut d)).unwrap();
            di::SetupDiCallClassInstaller(di::DIF_REGISTERDEVICE, set, Some(&d)).unwrap();
            let mut buf = [0u16; 200];
            di::SetupDiGetDeviceInstanceIdW(set, &d, Some(&mut buf), None).unwrap();
            let _ = di::SetupDiDestroyDeviceInfoList(set);
            String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap()])
        };
        println!("made {id}, connected {}, record {}", crate::system::is_there(&id), crate::system::has_record(&id));
        assert!(id.to_uppercase().starts_with(r"ROOT\RIGWISE_TEST_DEVICE\") && crate::system::has_record(&id));
        let t = std::time::Instant::now();
        let r = remove_device(&id);
        println!("removed: {r:?} in {} ms, record {}", t.elapsed().as_millis(), crate::system::has_record(&id));
        assert!(r == Ok(false) && !crate::system::has_record(&id));
    }

    /// `ProgramData\Piriform` is still Recuva's when CCleaner goes, though the publisher is written longer.
    #[test]
    fn a_folder_named_like_a_longer_publisher_is_taken() {
        let inst = Installed { publishers: ["piriform software ltd".to_string()].into_iter().collect(), ..Default::default() };
        assert!(inst.taken("piriform"));
        assert!(!inst.taken("ccleaner") && !inst.taken("piri") && !Installed::default().taken("piriform"));
    }

    /// The Recycle Bin limit for the drive %TEMP% is on: Explorer's MaxCapacity, else 5 % of the
    /// drive; a small file fits.
    #[test]
    fn bin_takes_small_things() {
        let tmp = std::env::temp_dir();
        let limit = bin_limit(&tmp).expect("a limit for the temp drive");
        assert!(limit > 1 << 20, "{limit}");
        let f = tmp.join(format!("rw-bin-{}.txt", std::process::id()));
        fs::write(&f, b"x").unwrap();
        assert!(fits_in_bin(&f).is_ok());
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn paths_in_commands_and_icons() {
        assert_eq!(target_of(r#""C:\Users\a\AppData\Local\Programs\Quark\quark.exe" "%1" --brand-quark"#).as_deref(), Some(r"c:\users\a\appdata\local\programs\quark\quark.exe"));
        assert_eq!(target_of(r"C:\Users\a\AppData\Local\Programs\Quark\quark.exe,0").as_deref(), Some(r"c:\users\a\appdata\local\programs\quark\quark.exe"));
        assert_eq!(target_of(r#""C:\Program Files\X App\x.ico",-3"#).as_deref(), Some(r"c:\program files\x app\x.ico"));
        assert_eq!(target_of(r"C:\Users\a\AppData\Local\QuarkUpdater\1.0.0.23\updater.exe --server").as_deref(), Some(r"c:\users\a\appdata\local\quarkupdater\1.0.0.23\updater.exe"));
        assert_eq!(target_of("%1"), None);
        assert_eq!(target_of(""), None);
        assert!(under(r"c:\a\quark\x.exe", r"c:\a\quark") && under(r"c:\a\quark", r"c:\a\quark"));
        assert!(!under(r"c:\a\quarkupdater\x.exe", r"c:\a\quark"));
        assert_eq!(norm(r#""C:\Program Files\App\""#), r"c:\program files\app");
        assert_eq!(norm(r"\??\C:\Drivers\x.sys"), r"c:\drivers\x.sys");
    }

    /// A throwaway program in %LOCALAPPDATA%, its HKCU registrations, and `find` on it.
    /// Whether the signed-in user may change the task at `path` (as `Finder::tasks` decides); false
    /// when it can't be read.
    fn task_writable(path: &str) -> bool {
        use windows::core::BSTR;
        let Ok(svc) = crate::startup::task_service() else { return false };
        let sddl = unsafe { svc.GetFolder(&BSTR::from("\\")).and_then(|f| f.GetTask(&BSTR::from(path))).and_then(|t| t.GetSecurityDescriptor(4)) };
        sddl.is_ok_and(|d| crate::startup::user_can_write(&d.to_string(), &crate::startup::current_sid()))
    }

    #[test]
    fn finds_a_removed_programs_leftovers() {
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RigWiseLeftTest{}", std::process::id());
        let install = format!(r"{la}\Programs\{tag}");
        let data = format!(r"{la}\{tag}");
        let upd = format!(r"{la}\{tag}Updater");
        fs::create_dir_all(&data).unwrap();
        // an empty folder beside it is not listed
        fs::write(format!(r"{data}\settings.json"), b"{}").unwrap();
        fs::create_dir_all(format!(r"{upd}\1.0")).unwrap();
        fs::write(format!(r"{upd}\1.0\updater.exe"), b"x").unwrap();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let cls = format!(r"Software\Classes\{tag}HTM");
        let (k, _) = hkcu.create_subkey(format!(r"{cls}\shell\open\command")).unwrap();
        k.set_value("", &format!("\"{install}\\{tag}.exe\" \"%1\"")).unwrap();
        let (k, _) = hkcu.create_subkey(format!(r"{cls}\DefaultIcon")).unwrap();
        k.set_value("", &format!("{install}\\{tag}.exe,0")).unwrap();
        // mixed: one command elsewhere keeps the key
        let mixed = format!(r"Software\Classes\{tag}Mixed");
        let (k, _) = hkcu.create_subkey(format!(r"{mixed}\shell\open\command")).unwrap();
        k.set_value("", &format!("\"{install}\\{tag}.exe\" \"%1\"")).unwrap();
        let (k, _) = hkcu.create_subkey(format!(r"{mixed}\DefaultIcon")).unwrap();
        k.set_value("", &r"C:\Windows\explorer.exe,0".to_string()).unwrap();
        // emptied by the program's own uninstaller: only its name and the app's identity left
        let (k, _) = hkcu.create_subkey(format!(r"Software\Classes\{tag}Husk")).unwrap();
        k.set_value("AppUserModelId", &tag).unwrap();
        hkcu.create_subkey(format!(r"Software\Classes\{tag}Husk\DefaultIcon")).unwrap();
        hkcu.create_subkey(format!(r"Software\Classes\{tag}HTM")).unwrap().0.set_value("AppUserModelId", &tag).unwrap();
        // a husk of another app stays
        hkcu.create_subkey(format!(r"Software\Classes\{tag}Other")).unwrap().0.set_value("AppUserModelId", &"Someone.Else".to_string()).unwrap();
        let clsid = "{0F0E0D0C-1111-2222-3333-444455556666}";
        let (k, _) = hkcu.create_subkey(format!(r"Software\Classes\CLSID\{clsid}\LocalServer32")).unwrap();
        k.set_value("", &format!("\"{upd}\\1.0\\updater.exe\" --server")).unwrap();
        let (k, _) = hkcu.create_subkey(format!(r"Software\Classes\{tag}Updater.Update")).unwrap();
        hkcu.create_subkey(format!(r"Software\Classes\{tag}Updater.Update\CLSID")).unwrap().0.set_value("", &clsid.to_string()).unwrap();
        drop(k);
        let (k, _) = hkcu.create_subkey(format!(r"Software\{tag}Updater")).unwrap();
        k.set_value("x", &1u32).unwrap();
        // a class key with more in it than a program's own ProgID has (as Windows' http): only the
        // parts naming the program
        let shared = format!(r"Software\Classes\{tag}Shared");
        let (k, _) = hkcu.create_subkey(format!(r"{shared}\shell\open\command")).unwrap();
        k.set_value("", &format!("\"{install}\\{tag}.exe\" \"%1\"")).unwrap();
        hkcu.create_subkey(format!(r"{shared}\Extensions")).unwrap().0.set_value("x", &"y").unwrap();
        hkcu.create_subkey(&shared).unwrap().0.set_value("URL Protocol", &"").unwrap();
        // tasks: every action in the places, or one elsewhere too
        let task_xml = |cmds: &[String]| {
            let acts: String = cmds.iter().map(|c| format!("<Exec><Command>{c}</Command></Exec>")).collect();
            let x = format!(r#"<?xml version="1.0" encoding="UTF-16"?><Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task"><Triggers><TimeTrigger><StartBoundary>2099-01-01T23:59:00</StartBoundary></TimeTrigger></Triggers><Settings><Enabled>false</Enabled></Settings><Actions Context="Author">{acts}</Actions></Task>"#);
            let mut b = vec![0xFF, 0xFE];
            x.encode_utf16().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
            b
        };
        let tdir = std::env::temp_dir().join(format!("{tag}tasks"));
        fs::create_dir_all(&tdir).unwrap();
        let both = format!(r"\{tag}Both");
        let half = format!(r"\{tag}Half");
        for (name, cmds) in [(&both, vec![format!(r"{install}\{tag}.exe"), format!(r"{upd}\1.0\updater.exe")]), (&half, vec![format!(r"{install}\{tag}.exe"), r"C:\Windows\System32\cmd.exe".to_string()])] {
            let f = tdir.join("t.xml");
            fs::write(&f, task_xml(&cmds)).unwrap();
            let o = util::run("schtasks.exe", &["/Create", "/TN", name, "/XML", &f.to_string_lossy(), "/F"], Duration::from_secs(60)).unwrap();
            assert!(o.ok(), "schtasks /Create: {}", o.stdout);
        }
        let r = Removed { name: tag.clone(), scope: "user".into(), dirs: vec![install.clone()], exe: format!("{tag}.exe"), when: "2026-12-19 01:12".into(), ..Default::default() };
        let inst = Installed::default();
        let found = find(&r, &inst);
        // whether the user may change the task: the signed-in user owns the task file on the 13900KS
        // (FA through CREATOR OWNER), Administrators on GitHub's build machine (an elevated runner,
        // the user gets read only), and a per-user program's task counts only in the first case
        let writable = task_writable(&both);
        let has = |kind: &str, path_end: &str| found.iter().any(|x| x.kind == kind && x.path.to_lowercase().ends_with(&path_end.to_lowercase()));
        // cleanup before asserting
        let _ = hkcu.delete_subkey_all(&cls);
        let _ = hkcu.delete_subkey_all(&mixed);
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Husk"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Other"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\CLSID\{clsid}"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Updater.Update"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\{tag}Updater"));
        let _ = hkcu.delete_subkey_all(&shared);
        for t in [&both, &half] {
            let _ = util::run("schtasks.exe", &["/Delete", "/TN", t, "/F"], Duration::from_secs(60));
        }
        let _ = fs::remove_dir_all(&tdir);
        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&upd);
        for x in &found {
            println!("{} {} {} {:?} -> {}", x.group, x.kind, x.path, x.value, x.target);
        }
        assert!(has("folder", &data) && has("folder", &upd), "both data folders");
        // folders beside the install folder are not ticked by default (they may hold the user's data)
        assert!(found.iter().filter(|x| x.kind == "folder").all(|x| !x.default_on));
        assert!(has("key", &format!(r"\{tag}HTM")));
        assert!(!has("key", &format!(r"\{tag}Mixed")));
        assert!(has("key", &format!(r"\{tag}Husk")), "an emptied ProgID of the same app");
        assert!(!has("key", &format!(r"\{tag}Other")));
        assert!(has("key", &format!(r"\CLSID\{clsid}")));
        assert!(has("key", &format!(r"\{tag}Updater.Update")), "ProgID of a removed COM class");
        assert!(has("key", &format!(r"Software\{tag}Updater")));
        assert!(found.iter().all(|x| !x.admin));
        // only the parts of a key shaped unlike a program's own ProgID, and not ticked
        assert!(!has("key", &format!(r"\{tag}Shared")));
        assert!(found.iter().any(|x| x.path.to_lowercase().ends_with(&format!(r"\{tag}shared\shell\open").to_lowercase()) && !x.default_on && x.why == "shared"));
        // a task runs only things in the places, or it stays (and only when the user may change it)
        assert_eq!(found.iter().any(|x| x.kind == "task" && x.path == both), writable);
        assert!(!found.iter().any(|x| x.kind == "task" && x.path == half));
        // ticked: what the install folder names; not ticked: what only the folders beside it (named
        // like the program) name, which may be another program's
        let on = |end: &str| found.iter().find(|x| x.path.to_lowercase().ends_with(&end.to_lowercase())).map(|x| x.default_on);
        assert_eq!(on(&format!(r"\{tag}HTM")), Some(true));
        assert_eq!(on(&format!(r"\CLSID\{clsid}")), Some(false));
        assert_eq!(on(&format!(r"\{tag}Updater.Update")), Some(false));
        assert_eq!(on(&format!(r"Software\{tag}Updater")), Some(false));
        if writable {
            assert_eq!(found.iter().find(|x| x.kind == "task" && x.path == both).map(|x| x.default_on), Some(false), "one action is in the updater folder beside it");
        }
    }

    #[test]
    fn windows_own_classes() {
        for n in ["http", "https", "mailto", "htmlfile", "internetshortcut", "ms-settings", "microsoft.website"] {
            assert!(windows_class(n), "{n}");
        }
        for n in ["quark", "quarkhtm", "qkclouddrive", "chromiumpdf"] {
            assert!(!windows_class(n), "{n}");
        }
    }

    /// `.` / `..` refused, short names made long, gone parts kept unless they are short names.
    #[test]
    fn paths_are_compared_as_windows_resolves_them() {
        let pf = util::env("ProgramFiles");
        assert_eq!(canon(&format!(r"{pf}\Foo\..")), None);
        assert_eq!(canon(&format!(r"{pf}\.\Foo")), None);
        assert_eq!(canon(r"relative\x"), None);
        assert_eq!(canon(r"\\server\share\x"), None);
        assert_eq!(canon(&format!(r"{pf}\")).map(|c| norm(&c)), Some(norm(&pf)));
        let gone = format!(r"{pf}\RigWiseNoSuchFolder{}\sub", std::process::id());
        assert_eq!(canon(&gone), Some(gone.clone()));
        assert_eq!(canon(&format!(r"{pf}\RIGWIS~1\sub")), None, "a short name that no longer exists");
        assert_eq!(canon("%ProgramFiles%").map(|c| norm(&c)), Some(norm(&pf)));
        // a short name of Program Files, where the volume makes them
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let mut buf = vec![0u16; 512];
        let n = unsafe { GetShortPathNameW(&windows::core::HSTRING::from(pf.as_str()), Some(&mut buf)) } as usize;
        let short = String::from_utf16_lossy(&buf[..n]);
        if n > 0 && short != pf {
            assert_eq!(canon(&format!(r"{short}\Foo")).map(|c| norm(&c)), Some(norm(&format!(r"{pf}\Foo"))), "{short}");
            // so a record naming Program Files by its short name is still a shared folder
            let r = Removed { name: "x".into(), scope: "machine".into(), dirs: vec![short], when: "2026-12-19 01:12".into(), ..Default::default() };
            assert!(places(&r, &Installed::default()).is_empty());
        }
        let r = Removed { name: "x".into(), scope: "machine".into(), dirs: vec![format!(r"{pf}\Foo\..")], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &Installed::default()).is_empty());
    }

    /// An uninstaller or exe outside the install folder is not the program's (Adobe's shared HDBox
    /// uninstaller); without an install folder they are all there is.
    #[test]
    fn only_folders_inside_the_install_folder_are_remembered() {
        let la = util::env("LOCALAPPDATA");
        let pf = util::env("ProgramFiles");
        let app = apps::InstalledApp {
            name: "Thing 1.0".into(),
            version: "1.0".into(),
            scope: "machine".into(),
            location: format!(r"{pf}\Thing"),
            dir: format!(r"{pf}\Thing"),
            exe: format!(r"{pf}\Thing\bin\thing.exe"),
            ..Default::default()
        };
        let shared = format!(r"{pf}\Common Files\Adobe\Adobe Desktop Common\HDBox\Uninstaller.exe");
        let r = record(&app, Some(Path::new(&shared)), &[], "2026-12-19 01:12");
        assert_eq!(r.name, "Thing");
        assert_eq!(r.dirs.iter().map(|d| norm(d)).collect::<Vec<_>>(), vec![norm(&format!(r"{pf}\Thing")), norm(&format!(r"{pf}\Thing\bin"))]);
        assert_eq!(norm(&r.install), norm(&format!(r"{pf}\Thing")));
        let none = apps::InstalledApp { location: String::new(), dir: format!(r"{la}\Thing"), exe: String::new(), ..app.clone() };
        let r2 = record(&none, Some(Path::new(&format!(r"{la}\Thing\uninst.exe"))), &[], "2026-12-19 01:12");
        assert_eq!(r2.dirs.len(), 1);
        assert!(r2.install.is_empty());
        // an older record with an outside folder: `install` still keeps it out
        let old = Removed { name: "Thing".into(), scope: "machine".into(), dirs: vec![format!(r"{pf}\Thing"), format!(r"{pf}\Common Files\Adobe\HDBox")], install: format!(r"{pf}\Thing"), when: "2026-12-19 01:12".into(), ..Default::default() };
        let pl = places(&old, &Installed::default());
        assert!(pl.iter().all(|p| !p.norm.contains("adobe")), "{pl:?}");
        // an installed entry's uninstaller folder (Intel ME's package cache) is never a place
        let me = format!(r"{}\Intel Package Cache {{1CEAC85D-0000}}", util::env("ProgramData"));
        let r3 = Removed { name: "Other".into(), scope: "machine".into(), dirs: vec![me.clone()], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert_eq!(places(&r3, &Installed::default()).len(), 1);
        assert!(places(&r3, &Installed { dirs: vec![norm(&me)], ..Default::default() }).is_empty());
    }

    /// A folder beside the install folder named like another installed program's publisher or the
    /// start of its name is not a place (`%APPDATA%\Opera Software` holds Opera GX's settings too).
    #[test]
    fn companion_folders_of_other_programs_are_left_alone() {
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RwComp{}", std::process::id());
        let own = format!(r"{la}\Programs\{tag}");
        let beside = format!(r"{la}\{tag} Software");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(&beside).unwrap();
        let r = Removed { name: tag.clone(), scope: "user".into(), dirs: vec![own.clone()], when: "2026-12-19 01:12".into(), ..Default::default() };
        let found = places(&r, &Installed::default());
        let publisher = Installed { publishers: [format!("{tag} software").to_lowercase()].into_iter().collect(), ..Default::default() };
        let by_publisher = places(&r, &publisher);
        let named = Installed { full_names: vec![format!("{tag} software gx 1.2").to_lowercase()], ..Default::default() };
        let by_name = places(&r, &named);
        let _ = fs::remove_dir_all(&own);
        let _ = fs::remove_dir_all(&beside);
        assert!(found.iter().any(|p| p.norm == norm(&beside) && !p.own), "{found:?}");
        assert!(!by_publisher.iter().any(|p| p.norm == norm(&beside)));
        assert!(!by_name.iter().any(|p| p.norm == norm(&beside)));
    }

    /// The name without its version numbers finds an older version's folder beside it (unticked),
    /// and a folder the uninstaller queued for the restart that keeps files is its own, with the
    /// settings key named like it (CCleaner 7: `Program Files\CCleaner`, `ProgramData\Piriform`,
    /// `Software\Piriform`; 9800X3D, 2026-12-20).
    #[test]
    fn queued_folders_and_unversioned_twins() {
        assert_eq!(unversioned("CCleaner 7").as_deref(), Some("CCleaner"));
        assert_eq!(unversioned("Foo Bar v2.1 10").as_deref(), Some("Foo Bar"));
        assert_eq!(unversioned("CCleaner"), None);
        assert_eq!(unversioned("7-Zip"), None);
        assert_eq!(unversioned("2024"), None);
        assert_eq!(unversioned("Go 1"), None, "too little left");
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RwVer{}", std::process::id());
        let own = format!(r"{la}\Programs\{tag} 7");
        let old = format!(r"{la}\{tag}");
        let vendor = format!(r"{la}\{tag}Vendor");
        let outside = format!(r"{}\{tag}Vendor", util::env("ProgramData"));
        for d in [&own, &old, &format!(r"{vendor}\Logs"), &outside] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(format!(r"{vendor}\Logs\a.log"), b"x").unwrap();
        // an empty folder beside it is not listed
        fs::write(format!(r"{old}\temp.bin"), b"x").unwrap();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.create_subkey(format!(r"Software\{tag}Vendor\Products")).unwrap().0.set_value("BN", &"1").unwrap();
        let r = Removed {
            name: format!("{tag} 7"),
            scope: "user".into(),
            dirs: vec![own.clone()],
            install: own.clone(),
            queued: vec![vendor.clone(), format!(r"{vendor}\Logs"), outside.clone()],
            when: "2026-12-20 22:57".into(),
            ..Default::default()
        };
        let pl = places(&r, &Installed::default());
        let taken = places(&r, &Installed { publishers: [format!("{tag}vendor").to_lowercase()].into_iter().collect(), ..Default::default() });
        let found = find(&r, &Installed::default());
        let _ = hkcu.delete_subkey_all(format!(r"Software\{tag}Vendor"));
        for d in [&own, &old, &vendor, &outside] {
            let _ = fs::remove_dir_all(d);
        }
        assert!(pl.iter().any(|p| p.norm == norm(&old) && !p.own), "{pl:?}");
        assert!(pl.iter().any(|p| p.norm == norm(&vendor) && p.own && p.std), "{pl:?}");
        assert!(!pl.iter().any(|p| p.norm == norm(&format!(r"{vendor}\Logs"))), "inside a place already");
        assert!(!pl.iter().any(|p| p.norm == norm(&outside)), "a per-user program's queue outside the profile");
        assert!(taken.iter().any(|p| p.norm == norm(&vendor) && !p.own), "another program's publisher: beside only");
        let on = |kind: &str, path: &str| found.iter().find(|x| x.kind == kind && norm(&x.path) == norm(path)).map(|x| x.default_on);
        assert_eq!(on("folder", &vendor), Some(true));
        assert_eq!(on("folder", &old), Some(false));
        assert_eq!(on("key", &format!(r"{HKCU_NAME}\Software\{tag}Vendor")), Some(true), "{found:?}");
    }

    /// CCleaner 7's old updater folder `Program Files\CCleaner` is found beside
    /// `Program Files\Piriform\CCleaner 7` by the name without its version, unticked; another
    /// program whose name only starts so is not.
    #[test]
    fn companion_named_without_the_version() {
        assert_eq!(unversioned("CCleaner 7").as_deref(), Some("CCleaner"));
        assert_eq!(unversioned("Thing v2.1").as_deref(), Some("Thing"));
        assert_eq!(unversioned("Foo 2"), None); // too short
        assert_eq!(unversioned("CCleaner"), None);
        assert_eq!(unversioned("7"), None);
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RwBare{}", std::process::id());
        let own = format!(r"{la}\Programs\Vendor{tag}\{tag} 7");
        let bare = format!(r"{la}\{tag}");
        let other = format!(r"{la}\{tag} Browser");
        for d in [&own, &bare, &other] {
            fs::create_dir_all(d).unwrap();
        }
        let r = Removed { name: format!("{tag} 7"), scope: "user".into(), dirs: vec![own.clone()], when: "2026-12-20 22:59".into(), ..Default::default() };
        let found = places(&r, &Installed::default());
        let _ = fs::remove_dir_all(format!(r"{la}\Programs\Vendor{tag}"));
        let _ = fs::remove_dir_all(&bare);
        let _ = fs::remove_dir_all(&other);
        assert!(found.iter().any(|p| p.norm == norm(&bare) && !p.own), "{found:?}");
        assert!(!found.iter().any(|p| p.norm == norm(&other)), "{found:?}");
    }

    /// Chrome installed for one user: `Google\Chrome` holds `Application` and the profile. The profile
    /// is never ticked, and nothing is listed once Chrome is installed again for all users.
    #[test]
    fn a_browser_profile_is_never_ticked() {
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RwProf{}", std::process::id());
        let base = format!(r"{la}\{tag}\Browser");
        let app = format!(r"{base}\Application");
        fs::create_dir_all(format!(r"{base}\User Data\Default")).unwrap();
        fs::write(format!(r"{base}\User Data\Default\Bookmarks"), "x").unwrap();
        fs::create_dir_all(&app).unwrap();
        fs::write(format!(r"{app}\old.dll"), "x").unwrap();
        // the same without a profile, and one whose folder holds only its generic part
        let tool = format!(r"{la}\{tag}\Tool");
        fs::create_dir_all(format!(r"{tool}\bin")).unwrap();
        fs::write(format!(r"{tool}\bin\a.dll"), "x").unwrap();
        let rec = |dir: String| Removed { name: format!("{tag} Browser"), scope: "user".into(), dirs: vec![dir.clone()], install: dir, when: "2026-12-22 13:00".into(), ..Default::default() };
        let folders = |r: &Removed, inst: &Installed| -> Vec<(String, bool)> { find(r, inst).into_iter().filter(|x| x.kind == "folder").map(|x| (norm(&x.path), x.default_on)).collect() };
        let browser = folders(&rec(app.clone()), &Installed::default());
        let again = folders(&rec(app.clone()), &Installed { full_names: vec![format!("{tag} browser").to_lowercase()], ..Default::default() });
        let _ = fs::remove_dir_all(&app);
        let gone = folders(&rec(app.clone()), &Installed::default());
        let alone = folders(&rec(format!(r"{tool}\bin")), &Installed::default());
        // a portable browser whose install folder is the one with the profile
        let whole = folders(&rec(base.clone()), &Installed::default());
        let _ = fs::remove_dir_all(format!(r"{la}\{tag}"));
        assert!(browser.contains(&(norm(&base), false)) && browser.contains(&(norm(&app), true)), "{browser:?}");
        assert!(again.is_empty(), "{again:?}");
        assert_eq!(gone, [(norm(&base), false)]);
        assert_eq!(alone, [(norm(&tool), true)]);
        assert!(whole.contains(&(norm(&base), false)), "{whole:?}");
    }

    /// WeMod's uninstaller left `Start Menu\Programs\WeMod` empty: the folder is found by the
    /// program's name, ticked, under 快捷方式; one holding any other file is not, and neither is a
    /// name an installed program still has or Windows' own Startup folder.
    #[test]
    fn empty_start_menu_folder() {
        use windows::Win32::UI::Shell::FOLDERID_Programs;
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RwMenu{}", std::process::id());
        let own = format!(r"{la}\{tag}");
        fs::create_dir_all(&own).unwrap();
        let menu = util::known_folder(&FOLDERID_Programs).unwrap().join(&tag);
        fs::create_dir_all(menu.join("sub")).unwrap();
        let r = Removed { name: format!("{tag} 2.1"), scope: "user".into(), dirs: vec![own.clone()], install: own.clone(), when: "2026-12-21 00:17".into(), ..Default::default() };
        let names = menu_names(&r, &Installed::default());
        let empty = find(&r, &Installed::default());
        fs::write(menu.join("readme.txt"), "x").unwrap();
        let with_file = find(&r, &Installed::default());
        let taken = Installed { names: [tag.to_lowercase()].into_iter().collect(), ..Default::default() };
        let names_taken = menu_names(&r, &taken);
        let _ = fs::remove_dir_all(&menu);
        let _ = fs::remove_dir_all(&own);
        let shown = menu.to_string_lossy().to_string();
        assert!(names.contains(&tag.to_lowercase()), "{names:?}");
        let hit = empty.iter().find(|x| x.path == shown).unwrap_or_else(|| panic!("menu folder not found: {empty:?}"));
        assert_eq!((hit.kind.as_str(), hit.group.as_str(), hit.default_on, hit.admin), ("shortcut", "shortcut", true, false));
        assert!(!with_file.iter().any(|x| x.path == shown), "{with_file:?}");
        assert!(!names_taken.contains(&tag.to_lowercase()), "{names_taken:?}");
        assert!(menu_names(&Removed { name: "Startup".into(), ..Default::default() }, &Installed::default()).is_empty());
    }

    #[test]
    fn a_per_user_entry_cannot_point_at_machine_folders() {
        let pf = util::env("ProgramFiles");
        let inst = Installed::default();
        let r = Removed { name: "x".into(), scope: "user".into(), dirs: vec![format!(r"{pf}\Common Files\Something")], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // shared folders and roots never
        let r = Removed { name: "x".into(), scope: "machine".into(), dirs: vec![pf.clone(), util::env("LOCALAPPDATA")], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // a folder an installed program still uses
        let la = util::env("LOCALAPPDATA");
        let d = format!(r"{la}\Programs\Busy");
        let inst = Installed { dirs: vec![norm(&format!(r"{d}\sub"))], ..Default::default() };
        let r = Removed { name: "x".into(), scope: "user".into(), dirs: vec![d.clone()], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // another MSI product's files inside it (Epic Online Services in the Epic Games folder), but
        // not a file an MSI product put into a shared folder above it
        let inst = Installed { msi: vec![("X".into(), norm(&format!(r"{d}\Online Services\service")))], ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        let inst = Installed { msi: vec![("X".into(), norm(&format!(r"{la}\Programs")))], ..Default::default() };
        assert_eq!(places(&r, &inst).len(), 1);
    }

    /// A task and a key go into a backup folder and come back from it the way 还原 brings them back
    /// (schtasks /XML for tasks.json, reg import for the .reg file). Current-user task and HKCU key only.
    /// Tasks the index lists but the task list lost count as failed, not as nothing to restore.
    #[test]
    fn lost_task_list_counts_as_failed() {
        let dir = std::env::temp_dir().join(format!("rw-lost-tasks-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let rows = serde_json::json!([{ "category": "leftover_task" }, { "category": "leftover_task" }, { "category": "leftover" }]);
        util::write_atomic(&dir.join("index.json"), rows.to_string()).unwrap();
        let (ok, bad, notes) = restore_tasks(&dir, true);
        assert_eq!((ok, bad, notes.len()), (0, 2, 1));
        fs::write(dir.join("tasks.json"), b"\0\0\0").unwrap(); // zero-filled after a freeze
        assert_eq!(restore_tasks(&dir, true).1, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_and_key_come_back_from_the_backup() {
        let tag = format!("RigWiseBackupTest{}", std::process::id());
        let dir = std::env::temp_dir().join(&tag);
        fs::create_dir_all(&dir).unwrap();
        // a task in a folder of its own, as Chromium's updaters make them
        let task = format!(r"\{tag}\Inner\Check");
        let o = util::run("schtasks.exe", &["/Create", "/TN", &task, "/SC", "ONCE", "/ST", "23:59", "/SD", "01/01/2099", "/TR", r"C:\Windows\System32\cmd.exe /c exit", "/F"], Duration::from_secs(60)).unwrap();
        assert!(o.ok(), "schtasks /Create: {}", o.stdout);
        remove_task(&task, &dir.join("0001_task.xml")).unwrap();
        let gone = |t: &str| !util::run("schtasks.exe", &["/Query", "/TN", t], Duration::from_secs(60)).map(|o| o.ok()).unwrap_or(false);
        assert!(gone(&task));
        // its now-empty folders went too
        assert!(gone(&format!(r"\{tag}\")));
        util::write_atomic(&dir.join("tasks.json"), serde_json::to_vec(&vec![TaskBackup { file: "0001_task.xml".into(), path: task.clone() }]).unwrap()).unwrap();
        assert_eq!(restore_tasks(&dir, true), (1, 0, vec![]));
        assert!(!gone(&task));
        let _ = util::run("schtasks.exe", &["/Delete", "/TN", &task, "/F"], Duration::from_secs(60));
        unsafe {
            use windows::core::BSTR;
            let root = crate::startup::task_service().unwrap().GetFolder(&BSTR::from("\\")).unwrap();
            let _ = root.DeleteFolder(&BSTR::from(format!(r"\{tag}\Inner").as_str()), 0);
            let _ = root.DeleteFolder(&BSTR::from(format!(r"\{tag}").as_str()), 0);
        }
        // a key with a subkey and values
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let sub = format!(r"Software\{tag}");
        let (k, _) = hkcu.create_subkey(format!(r"{sub}\Child")).unwrap();
        k.set_value("Path", &r"C:\nowhere\x.exe").unwrap();
        let key = format!(r"HKEY_CURRENT_USER\{sub}");
        let issue = RegIssue { id: "x".into(), category: "leftover".into(), category_name: String::new(), key: key.clone(), value: None, detail: String::new(), missing: String::new(), file: String::new(), ignored: false };
        let file = dir.join("0002_leftover.reg");
        registry::backup_and_delete(&issue, HKEY_CURRENT_USER, &sub, &file).unwrap();
        assert!(hkcu.open_subkey(&sub).is_err());
        let f = file.to_string_lossy().to_string();
        assert!(util::run("reg.exe", &["import", &f], Duration::from_secs(60)).unwrap().ok());
        let back: String = hkcu.open_subkey(format!(r"{sub}\Child")).unwrap().get_value("Path").unwrap();
        assert_eq!(back, r"C:\nowhere\x.exe");
        let _ = hkcu.delete_subkey_all(&sub);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Elevated: a file of its own in System32 goes to the Recycle Bin (it stays there).
    #[test]
    #[ignore]
    fn live_recycle_system_file() {
        let p = Path::new(&util::windir()).join("System32").join("RigWiseTestOrphan.txt");
        assert!(!p.exists());
        fs::write(&p, "RigWise test").unwrap();
        let r = recycle(&p.to_string_lossy());
        let there = p.exists();
        let _ = fs::remove_file(&p);
        assert_eq!((r, there), (Ok(()), false));
    }

    /// The elevated app's move outside the profile: refused through a junction above the item, a
    /// held folder can't be renamed, and a real folder goes to the Recycle Bin (taken out of it
    /// again here).
    #[test]
    fn recycle_checks_the_real_path() {
        // %TEMP% is an 8.3 path when the profile folder's name is longer than eight characters (the
        // 13900KS; "RUNNER~1" on GitHub's build machine); the checks compare the long form, as
        // `find` lists it
        let tmp = PathBuf::from(canon(&std::env::temp_dir().to_string_lossy()).unwrap());
        let tag = format!("RwRecycle{}", std::process::id());
        let real = tmp.join(format!("{tag}real"));
        let link = tmp.join(format!("{tag}link"));
        fs::create_dir_all(real.join("victim")).unwrap();
        fs::write(real.join("victim").join("keep.txt"), b"x").unwrap();
        let o = util::run("cmd.exe", &["/d", "/c", "mklink", "/J", &link.to_string_lossy(), &real.to_string_lossy()], Duration::from_secs(30)).unwrap();
        assert!(o.ok(), "mklink: {}", o.stdout);
        let through = canon(&link.join("victim").to_string_lossy()).unwrap();
        let refused = recycle_checked(Path::new(&through));
        assert!(refused.is_err(), "{refused:?}");
        assert!(real.join("victim").join("keep.txt").exists());
        let _ = fs::remove_dir(&link);
        // a held folder can't be renamed away while the move runs
        let held = open_checked(&real, true).unwrap();
        assert!(fs::rename(&real, tmp.join(format!("{tag}moved"))).is_err());
        drop(held);
        // the real thing goes
        let victim = canon(&real.join("victim").to_string_lossy()).unwrap();
        recycle_checked(Path::new(&victim)).unwrap();
        assert!(!Path::new(&victim).exists());
        let _ = fs::remove_dir_all(&real);
        // out of the Recycle Bin again: its $I file names the original path
        let bin = Path::new(&victim[..3]).join("$Recycle.Bin").join(crate::startup::current_sid());
        for e in fs::read_dir(&bin).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let Some(rest) = n.strip_prefix("$I") else { continue };
            let Ok(b) = fs::read(e.path()) else { continue };
            if b.len() < 28 {
                continue;
            }
            let u: Vec<u16> = b[28..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            if norm(&String::from_utf16_lossy(&u)) == norm(&victim) {
                let _ = fs::remove_dir_all(bin.join(format!("$R{rest}")));
                let _ = fs::remove_file(e.path());
            }
        }
    }

    #[test]
    fn restored_programs_need_a_locked_folder() {
        let win = util::windir();
        assert!(admin_folder(&format!(r"{win}\System32")));
        assert!(admin_folder(&util::env("ProgramFiles")));
        assert!(!admin_folder(&std::env::temp_dir().to_string_lossy()));
        assert!(!admin_folder(&format!(r"{}\RigWiseNoSuchFolder{}", util::env("ProgramData"), std::process::id())));
        assert!(!admin_folder(&util::env("ProgramData")), "normal programs may add files right in ProgramData");
        assert!(!admin_folder(&format!("{}\\", util::system_drive())));
        assert_eq!(program_folder(r"\SystemRoot\System32\drivers\x.sys").map(|d| norm(&d)), Some(norm(&format!(r"{win}\System32\drivers"))));
        assert_eq!(program_folder(r"System32\drivers\x.sys").map(|d| norm(&d)), Some(norm(&format!(r"{win}\System32\drivers"))));
        assert_eq!(program_folder(r#""C:\Program Files\X\a.exe" -k svc"#).as_deref(), Some(r"c:\program files\x"));
        let xml = r#"<Task><Actions><Exec><Command>"C:\Program Files\A &amp; B\a.exe"</Command><Arguments>/x</Arguments></Exec><Exec><Command>%windir%\System32\cmd.exe</Command></Exec></Actions></Task>"#;
        assert_eq!(task_commands(xml), vec![r#""C:\Program Files\A & B\a.exe""#.to_string(), format!(r"{win}\System32\cmd.exe")]);
        // a .reg backup of a service, as reg.exe writes it: UTF-16, ImagePath as hex(2) or a string
        let text = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Gone]\r\n\"Type\"=dword:00000010\r\n\"ImagePath\"=hex(2):22,00,43,00,3a,00,5c,00,47,00,6f,00,6e,00,65,00,5c,00,73,00,\\\r\n  2e,00,65,00,78,00,65,00,22,00,00,00\r\n\r\n[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\Gone\\Parameters]\r\n\"ImagePath\"=\"ignored\"\r\n\r\n[HKEY_LOCAL_MACHINE\\SYSTEM\\ControlSet001\\Services\\Plain]\r\n\"ImagePath\"=\"\\\"C:\\\\Plain Dir\\\\p.exe\\\" -k\"\r\n";
        let f = std::env::temp_dir().join(format!("rw-svc-{}.reg", std::process::id()));
        let mut b = vec![0xFF, 0xFE];
        text.encode_utf16().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
        fs::write(&f, b).unwrap();
        let got: Vec<(String, String)> = programs_in_reg(&f).into_iter().filter(|p| p.kind == "service").map(|p| (p.name, p.program)).collect();
        let _ = fs::remove_file(&f);
        assert_eq!(got, vec![("Gone".to_string(), r#""C:\Gone\s.exe""#.to_string()), ("Plain".to_string(), r#""C:\Plain Dir\p.exe" -k"#.to_string())]);
        assert!(!program_folder(&got[0].1).is_some_and(|d| admin_folder(&d)));
    }

    fn package(inf: &str, name: &str, provider: &str, from: &str) -> Package {
        Package { inf: inf.into(), key: format!("{name}_amd64_00112233445566aa"), name: name.into(), provider: provider.into(), from: from.into(), ..Default::default() }
    }

    fn used_by(ids: &[(&str, &str)]) -> DriverUse {
        DriverUse { devices: ids.iter().map(|(i, n)| Device { id: i.to_string(), name: n.to_string() }).collect(), ..Default::default() }
    }

    /// Reads this PC's services: Windows' own folder has many, a made-up one none.
    #[test]
    fn a_folder_with_a_service_is_told() {
        assert!(serves(&format!(r"{}\System32", util::windir())));
        assert!(!serves(r"C:\RigWiseTest\nothing here"));
    }

    /// The value as the 13900KS's driver database has it for its NVIDIA display driver (class, date, version).
    #[test]
    fn a_packages_class_is_read() {
        let mut v = vec![0u8; 48];
        v[8..24].copy_from_slice(&[0x68, 0xe9, 0x36, 0x4d, 0x25, 0xe3, 0xce, 0x11, 0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18]);
        assert_eq!(package_class(&v), "{4d36e968-e325-11ce-bfc1-08002be10318}");
        assert_eq!(package_class(&v[..20]), "");
        assert_eq!(package_class(&[]), "");
    }

    /// Which drivers may go with a program: Voicemod's virtual sound card may, and nothing a real
    /// device, Windows' start or another device needs (packages of the 9800X3D, 2026-12-23).
    #[test]
    fn only_software_made_devices_drivers_go() {
        let vm = package("oem43.inf", "voicemodvad.inf", "Voicemod S.L.", r"C:\Program Files\Voicemod V3\driver");
        let u = used_by(&[(r"ROOT\MEDIA\0000", "Voicemod")]);
        assert!(may_go(&vm, &u));
        assert_eq!(driver_shown(&vm, &u), "Voicemod (voicemodvad.inf)");
        assert_eq!(driver_shown(&vm, &used_by(&[(r"ROOT\MEDIA\0000", "")])), "voicemodvad.inf");
        // two devices of one name are named once
        assert_eq!(driver_shown(&vm, &used_by(&[(r"ROOT\NET\0000", "Tap"), (r"ROOT\NET\0001", "Tap"), (r"ROOT\NET\0002", "Tun")])), "Tap, Tun (voicemodvad.inf)");
        // a real device beside the made one, also one that is only unplugged now
        assert!(!may_go(&vm, &used_by(&[(r"ROOT\MEDIA\0000", "Voicemod"), (r"USB\VID_0DB0&PID_CD0E\1", "Headset")])));
        assert!(!may_go(&vm, &used_by(&[(r"PCI\VEN_1022&DEV_43F7\3&1", "")])));
        assert!(!may_go(&vm, &used_by(&[(r"SWD\DRIVERENUM\{1}#X&1", "")])));
        // no device: it may be for hardware that isn't there yet
        assert!(!may_go(&vm, &DriverUse::default()));
        for bad in [DriverUse { boot: true, ..u.clone() }, DriverUse { filter: true, ..u.clone() }, DriverUse { unsure: true, ..u.clone() }] {
            assert!(!may_go(&vm, &bad), "{bad:?}");
        }
        assert!(!may_go(&package("oem64.inf", "cdrom.inf", "Microsoft", r"C:\Program Files\CCleaner\Data"), &u));
        // only published names reach pnputil
        for inf in ["cdrom.inf", "oem.inf", "oem43", "oem43.inf /force", "oem4x.inf", ""] {
            assert!(!is_oem_inf(inf) && !may_go(&Package { inf: inf.into(), ..vm.clone() }, &u), "{inf}");
        }
        assert!(is_oem_inf("OEM43.INF"));
        assert_eq!(remove_driver("oem99999.inf"), (false, Err(tr!("现在有别的设备在用这个驱动，没有删除"))));
    }

    /// Ticked only when the maker is the program's and no installed program may be the maker's too;
    /// "made by another company" is said only when that is so.
    #[test]
    fn another_makers_driver_is_not_ticked() {
        let r = Removed { name: "Voicemod".into(), publisher: "Voicemod Inc., Sucursal en España".into(), scope: "machine".into(), ..Default::default() };
        let none = Installed::default();
        assert_eq!(driver_why("Voicemod S.L.", &r, &none, false), "");
        // its virtual network adapter's driver may serve another maker's VPN program
        assert_eq!(driver_why("Voicemod S.L.", &r, &none, true), "sibling");
        let updater = Removed { name: "CCleaner 7".into(), publisher: "Piriform Software Ltd".into(), ..r.clone() };
        for other in ["Advanced Micro Devices, Inc.", "Voicemod S.L.", "", "  "] {
            assert_eq!(driver_why(other, &updater, &none, false), "maker", "{other}");
        }
        let another = Installed { publishers: ["voicemod inc.".to_string()].into(), ..Default::default() };
        assert_eq!(driver_why("Voicemod S.L.", &r, &another, false), "sibling");
        // as on the 13900KS: the program and its driver are ASUS's, and so are more programs there
        let asus = Removed { name: "Two-Way AI Noise Cancelation".into(), publisher: "ASUSTek Computer Inc.".into(), ..r.clone() };
        let crate_too = Installed { publishers: ["asustek computer inc.".to_string()].into(), ..Default::default() };
        assert_eq!(driver_why("ASUSTek Computer Inc.", &asus, &crate_too, false), "sibling");
        assert_eq!(driver_why("Realtek Semiconductor Corp.", &asus, &crate_too, true), "maker");
        // a maker that ships many programs, also when none of them shows (Armoury Crate is a Store app)
        for name in ["Logitech", "ASUSTek Computer Inc.", "NVIDIA", "Intel(R) Corporation", "Advanced Micro Devices, Inc.", "Micro-Star INT'L CO., LTD."] {
            let own = Removed { name: format!("{name} Tool"), publisher: name.into(), ..r.clone() };
            assert_eq!(driver_why(name, &own, &none, false), "sibling", "{name}");
        }
        // a city says nothing about the maker
        let huion = Removed { name: "HuionTablet v15.7.6".into(), publisher: "Shenzhen Huion Animation Technology Co.,LTD".into(), ..r.clone() };
        assert_eq!(driver_why("Huion", &huion, &none, false), "");
        assert_eq!(driver_why("Shenzhen Gaomon Technology Co., Ltd", &huion, &none, false), "maker");
        assert_eq!(driver_why("Shenzhen", &huion, &none, false), "maker");
        for (n, w) in WHY.iter().enumerate() {
            assert_eq!(lvl_of(w) as usize, n);
        }
    }

    /// Windows' own list of a service's packages, as on the 13900KS (2026-12-23).
    #[test]
    fn a_services_owners_tell_its_package() {
        let o = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(brought(&o(&["oem151.inf"]), "oem151.inf"));
        assert!(brought(&o(&["oem4.inf", "!nvhda.inf_amd64_f2068f38e238ec78"]), "OEM4.inf"));
        assert!(brought(&o(&["oem194.inf", "oem68.inf", "oem9.inf"]), "oem9.inf"));
        assert!(!brought(&o(&["oem15.inf"]), "oem151.inf"));
        // Windows' keyboard class driver, which that package only uses
        assert!(!brought(&o(&["whyperkbd.inf", "oem9.inf", "keyboard.inf"]), "oem9.inf"));
        assert!(!brought(&[], "oem9.inf"));
    }

    /// The driver's source folder is compared like every other path.
    #[test]
    fn a_drivers_source_folder_is_in_the_programs() {
        let dir = r"C:\Program Files\RigWiseNoSuchProgram";
        let pl = [Place { norm: norm(dir), shown: dir.into(), own: true, std: true }];
        let f = Finder { places: &pl, out: Vec::new(), progids: HashMap::new(), clsids: HashMap::new() };
        let lvl = |from: &str| canon(from).and_then(|d| f.at(norm(&d))).map(|h| h.lvl);
        assert_eq!(lvl(&format!(r"{dir}\driver")), Some(0));
        assert_eq!(lvl(&format!(r"\\?\{}\Driver\", dir.to_uppercase())), Some(0));
        assert_eq!(lvl(&format!(r"{dir} 2\driver")), None);
        assert_eq!(lvl(&format!(r"{dir}\..\Other\driver")), None);
        assert_eq!(lvl(r"C:\WINDOWS\SoftwareDistribution\Download\Install"), None);
    }

    /// Every third-party driver package on this PC, where it came from and whether it could go with
    /// its program (read-only); none that pnputil lists may be missing: `cargo test --lib live_driver_packages -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_driver_packages() {
        let t = std::time::Instant::now();
        let all = packages();
        println!("{} packages in {} ms", all.len(), t.elapsed().as_millis());
        for p in &all {
            let t = std::time::Instant::now();
            let u = driver_use(p);
            println!("{} {} [{}] from {}: may go {} (boot {}, filter {}, net {}, unsure {}, {} ms)", p.inf, driver_shown(p, &u), p.provider, p.from, may_go(p, &u), u.boot, u.filter, u.net, u.unsure, t.elapsed().as_millis());
            for d in &u.devices {
                println!("    {}", d.id);
            }
        }
        let listed = util::run("pnputil.exe", &["/enum-drivers"], Duration::from_secs(60)).unwrap().stdout;
        let missing: Vec<&str> = listed.split_whitespace().filter(|w| is_oem_inf(w) && !all.iter().any(|p| p.inf.eq_ignore_ascii_case(w))).collect();
        assert!(!all.is_empty() && missing.is_empty(), "not found: {missing:?}");
    }

    /// pnputil takes a package out of the driver store again. Changes this PC: it adds the signed
    /// driver RIGWISE_STAGE_INF=<path of an .inf> to the store, without a device, and removes it.
    #[test]
    #[ignore]
    fn live_staged_driver_goes() {
        let Ok(inf) = std::env::var("RIGWISE_STAGE_INF") else { return };
        let (dir, name) = inf.rsplit_once('\\').expect("a full path");
        let of = || packages().into_iter().filter(|p| p.name.eq_ignore_ascii_case(name)).collect::<Vec<_>>();
        assert!(of().is_empty(), "already in the store");
        pnputil(&["/add-driver", &inf]).unwrap();
        let p = of().pop().expect("the staged package");
        println!("{p:?}");
        let (from, refused, gone) = (canon(&p.from).map(|d| norm(&d)), remove_driver(&p.inf), pnputil(&["/delete-driver", &p.inf, "/uninstall"]));
        assert!(of().is_empty(), "still there: {gone:?}");
        assert_eq!(from, canon(dir).map(|d| norm(&d)));
        assert!(refused.1.is_err(), "no device uses it");
        assert_eq!(gone, Ok(false));
        assert!(pnputil(&["/delete-driver", &p.inf]).is_err(), "gone already");
    }

    /// A path without quotes: Windows tries `…\Foo.js` before `…\Foo.js Tools\svc.exe`, so the folder
    /// of both must be locked, not only that of the program that is there.
    #[test]
    fn unquoted_paths_need_every_folder_locked() {
        if !util::is_admin() {
            return;
        }
        let d = format!(r"{}\RigWiseTest{}.js Tools", util::env("ProgramData"), std::process::id());
        fs::create_dir_all(&d).unwrap();
        fs::write(format!(r"{d}\svc.exe"), "x").unwrap();
        let icacls = |args: &[&str]| util::run("icacls", &[&[d.as_str()], args].concat(), Duration::from_secs(20)).is_ok_and(|o| o.ok());
        let locked = icacls(&["/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"]) && icacls(&["/setowner", "*S-1-5-32-544"]);
        let safe = |program: String| reg_program_safe(&RegProgram { kind: "service", name: "x".into(), program });
        let got = (admin_folder(&d), safe(format!(r#""{d}\svc.exe" -k"#)), safe(format!(r"{d}\svc.exe -k")));
        let _ = fs::remove_dir_all(&d);
        assert!(locked, "icacls failed");
        assert_eq!(got, (true, true, false));
    }

    /// A service's key that came back from a backup: Windows knows it only after a restart.
    #[test]
    fn a_service_windows_does_not_know_yet() {
        assert_eq!(remove_service(&format!("RigWiseNoSuchService{}", std::process::id())), Err(tr!("还原的服务要重启电脑后才会出现，重启前没法启动它。")));
    }

    /// A path the backup had to write as bytes (a line break or a NUL in the string) is checked like
    /// any other, up to the NUL where Windows stops reading.
    #[test]
    fn a_program_written_as_bytes_is_checked_too() {
        let hex = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(",");
        let text = format!(
            "[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Services\\x]\r\n\"ImagePath\"=hex(1):{}\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\y.exe]\r\n@=hex(1):{}\r\n",
            hex("C:\\Users\\Public\\x\\svc.exe\0C:\\Windows\\a.exe\0"),
            hex("C:\\Users\\Public\\x\\y.exe\n\0")
        );
        let got: Vec<(String, String, String)> = reg_strings(&text);
        assert_eq!(got.iter().map(|g| g.2.as_str()).collect::<Vec<_>>(), ["C:\\Users\\Public\\x\\svc.exe", "C:\\Users\\Public\\x\\y.exe\n"]);
    }

    /// The other HKLM keys an elevated import would let administrators' programs load or start:
    /// COM servers, type libraries (with a resource number), App Paths and its Path folders. HKCU
    /// keys and values that are no strings don't count.
    #[test]
    fn com_typelib_and_app_paths_in_a_backup() {
        let win = util::windir();
        let text = [
            "Windows Registry Editor Version 5.00",
            "",
            r"[HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{11111111-2222-3333-4444-555555555555}\InprocServer32]",
            r#"@="C:\\Users\\Public\\x\\srv.dll""#,
            r#""ThreadingModel"="Both""#,
            r"[HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Classes\CLSID\{11111111-2222-3333-4444-555555555556}\LocalServer32]",
            r#"@="\"C:\\Program Files\\Y\\y.exe\" -Embedding""#,
            r"[HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\{11111111-2222-3333-4444-555555555557}\InprocServer32]",
            r#"@="combase.dll""#,
            r"[HKEY_LOCAL_MACHINE\SOFTWARE\Classes\TypeLib\{AAAAAAAA-2222-3333-4444-555555555555}\1.0\0\win64]",
            r#"@="C:\\Users\\Public\\x\\srv.dll\\2""#,
            r"[HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\x.exe]",
            r#"@="C:\\Users\\Public\\x\\x.exe""#,
            r#""Path"="C:\\Users\\Public\\x;C:\\Program Files\\Y""#,
            r#""Flags"=dword:00000001"#,
            r#""Bin"=hex:01,02,\"#,
            "  03,04",
            r"[HKEY_CURRENT_USER\Software\Classes\CLSID\{11111111-2222-3333-4444-555555555558}\InprocServer32]",
            r#"@="C:\\Users\\Public\\x\\user.dll""#,
            "",
        ]
        .join("\r\n");
        let f = std::env::temp_dir().join(format!("rw-com-{}.reg", std::process::id()));
        let mut b = vec![0xFF, 0xFE];
        text.encode_utf16().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
        fs::write(&f, b).unwrap();
        let got = programs_in_reg(&f);
        let _ = fs::remove_file(&f);
        let kinds: Vec<(&str, &str)> = got.iter().map(|p| (p.kind, p.program.as_str())).collect();
        assert_eq!(
            kinds,
            vec![
                ("com", r"C:\Users\Public\x\srv.dll"),
                ("com", r#""C:\Program Files\Y\y.exe" -Embedding"#),
                ("com", "combase.dll"),
                ("typelib", r"C:\Users\Public\x\srv.dll"),
                ("apppath", r"C:\Users\Public\x\x.exe"),
                ("apppath-folder", r"C:\Users\Public\x"),
                ("apppath-folder", r"C:\Program Files\Y"),
            ]
        );
        // only administrators may change Program Files' folders, everyone C:\Users\Public; a bare
        // name is Windows' own; a folder that isn't there never passes
        let safe: Vec<bool> = got.iter().map(reg_program_safe).collect();
        assert_eq!(safe, vec![false, false, true, false, false, false, false], "{got:?}");
        let sys = RegProgram { kind: "com", name: String::new(), program: format!(r"{win}\System32\combase.dll") };
        assert!(reg_program_safe(&sys));
        let pf = RegProgram { kind: "apppath-folder", name: String::new(), program: util::env("ProgramFiles") };
        assert!(reg_program_safe(&pf));
        let pd = RegProgram { kind: "apppath-folder", name: String::new(), program: util::env("ProgramData") };
        assert!(!reg_program_safe(&pd), "normal programs may add files right in ProgramData");
    }

    /// What a path really names: `..` resolved before comparing, a stream name never inside.
    #[test]
    fn dots_and_streams_in_paths() {
        assert_eq!(target_of(r"C:\Program Files\Foo\..\Bar\x.exe").as_deref(), Some(r"c:\program files\bar\x.exe"));
        assert_eq!(target_of(r#""C:\Program Files\Foo\.\x.exe" /s"#).as_deref(), Some(r"c:\program files\foo\x.exe"));
        assert_eq!(target_of(r"C:\Program Files\Foo\x.exe:evil"), None);
        assert_eq!(target_of(r"\\?\C:\Program Files\Foo\..\Bar\x.exe").as_deref(), Some(r"c:\program files\bar\x.exe"));
        assert!(canon(r"C:\Program Files\Foo::$INDEX_ALLOCATION").is_none());
        assert!(canon(r"C:\Windows:stream").is_none());
        assert!(canon(r"C:\Windows").is_some());
    }

    /// A ProgID whose verb names another program's COM handler, an interface whose proxy is another
    /// program's class: shared, never taken whole or listed.
    #[test]
    fn delegates_and_proxies_of_other_programs() {
        let tag = format!("RwDeleg{}", std::process::id());
        let la = util::env("LOCALAPPDATA");
        let dir = format!(r"{la}\Programs\{tag}");
        fs::create_dir_all(&dir).unwrap();
        let exe = format!(r"{dir}\{tag}.exe");
        fs::write(&exe, b"x").unwrap();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let classes = r"Software\Classes";
        let (cmd, _) = hkcu.create_subkey(format!(r"{classes}\{tag}.Doc\shell\open\command")).unwrap();
        cmd.set_value("", &format!("\"{exe}\" \"%1\"")).unwrap();
        // a verb that only names Windows' own "Open with" handler: another program's class
        let (pv, _) = hkcu.create_subkey(format!(r"{classes}\{tag}.Doc\shell\print\command")).unwrap();
        pv.set_value("DelegateExecute", &"{e44e9428-bdbc-4987-a099-40dc8fd255e7}").unwrap();
        // its own ProgID, all paths in its folder, beside it
        let (own, _) = hkcu.create_subkey(format!(r"{classes}\{tag}.Own\shell\open\command")).unwrap();
        own.set_value("", &format!("\"{exe}\"")).unwrap();
        // a type library in its folder and two interfaces it describes: one with the standard
        // marshaler, one whose proxy is a class of another program
        let lib = "{0b5e7a10-0000-4000-8000-000000000001}";
        let (tl, _) = hkcu.create_subkey(format!(r"{classes}\TypeLib\{lib}\1.0\0\win64")).unwrap();
        tl.set_value("", &format!(r"{dir}\{tag}.tlb")).unwrap();
        let mine = "{0b5e7a10-0000-4000-8000-000000000002}";
        let theirs = "{0b5e7a10-0000-4000-8000-000000000003}";
        for (iid, proxy) in [(mine, STANDARD_PROXIES[0]), (theirs, "{0b5e7a10-0000-4000-8000-0000000000ff}")] {
            let (k, _) = hkcu.create_subkey(format!(r"{classes}\Interface\{iid}\TypeLib")).unwrap();
            k.set_value("", &lib).unwrap();
            let (p, _) = hkcu.create_subkey(format!(r"{classes}\Interface\{iid}\ProxyStubClsid32")).unwrap();
            p.set_value("", &proxy).unwrap();
        }
        let r = Removed { name: tag.clone(), scope: "user".into(), dirs: vec![dir.clone()], install: dir.clone(), when: "x".into(), ..Default::default() };
        let found = find(&r, &Installed::default());
        let cleanup = || {
            for k in [format!(r"{classes}\{tag}.Doc"), format!(r"{classes}\{tag}.Own"), format!(r"{classes}\TypeLib\{lib}"), format!(r"{classes}\Interface\{mine}"), format!(r"{classes}\Interface\{theirs}")] {
                let _ = hkcu.delete_subkey_all(&k);
            }
            let _ = fs::remove_dir_all(&dir);
        };
        cleanup();
        let has = |end: &str| found.iter().find(|x| x.path.to_lowercase().ends_with(&end.to_lowercase()));
        assert!(has(&format!(r"\{tag}.Own")).is_some_and(|x| x.default_on), "{found:#?}");
        assert!(has(&format!(r"\{tag}.Doc")).is_none(), "a key with another program's handler went whole: {found:#?}");
        assert!(has(&format!(r"\{tag}.Doc\shell\open")).is_some_and(|x| x.why == "shared" && !x.default_on), "{found:#?}");
        assert!(has(&format!(r"\{tag}.Doc\shell\print")).is_none());
        assert!(has(&format!(r"\Interface\{mine}")).is_some());
        assert!(has(&format!(r"\Interface\{theirs}")).is_none(), "{found:#?}");
    }

    /// The program's own folder outside the usual places (C:\Tools …): the folder and what points
    /// into it are listed, none ticked.
    #[test]
    fn own_folder_in_an_odd_place() {
        let tag = format!("RwOdd{}", std::process::id());
        let dir = format!(r"{}\Downloads\{tag}", util::env("USERPROFILE"));
        fs::create_dir_all(&dir).unwrap();
        let exe = format!(r"{dir}\{tag}.exe");
        fs::write(&exe, b"x").unwrap();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let run = r"Software\Microsoft\Windows\CurrentVersion\Run";
        let (rk, _) = hkcu.create_subkey(run).unwrap();
        rk.set_value(&tag, &format!("\"{exe}\" /tray")).unwrap();
        let r = Removed { name: tag.clone(), scope: "user".into(), dirs: vec![dir.clone()], install: dir.clone(), exe: format!("{tag}.exe"), when: "x".into(), ..Default::default() };
        let found = find(&r, &Installed::default());
        let _ = rk.delete_value(&tag);
        let _ = fs::remove_dir_all(&dir);
        let folder = found.iter().find(|x| x.kind == "folder").expect("the folder");
        assert!(!folder.default_on && folder.why == "odd", "{folder:?}");
        let value = found.iter().find(|x| x.value.as_deref() == Some(tag.as_str())).expect("the Run value");
        assert!(!value.default_on && value.why == "odd", "{value:?}");
    }

    #[test]
    fn recycle_helper_takes_only_profile_paths() {
        let hexed = |s: &str| s.encode_utf16().map(|u| format!("{u:04x}")).collect::<String>();
        assert_eq!(recycle_helper(Some(&hexed(r"C:\Windows\System32"))), 1);
        assert_eq!(recycle_helper(Some(&"zz".to_string())), 1);
        assert_eq!(recycle_helper(None), 1);
    }

    /// What an installed program would leave behind if it were uninstalled now and its files stayed,
    /// to judge what `find` takes (read-only): RIGWISE_AS_IF="Discord;Ollama" (parts of names).
    #[test]
    #[ignore]
    fn live_leftovers_as_if() {
        let want: Vec<String> = std::env::var("RIGWISE_AS_IF").unwrap_or_default().split(';').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        let apps = apps::installed_apps();
        for a in apps.iter().filter(|a| want.iter().any(|w| a.name.to_lowercase().contains(w))) {
            let inst = installed_except(Some(&a.key_name));
            let r = record(a, None, &[], "x");
            let found = find(&r, &inst);
            println!("== {} [{}] {} → {} items, {} ticked", a.name, a.scope, a.dir, found.len(), found.iter().filter(|x| x.default_on).count());
            for x in &found {
                println!("  [{}] {} {} {} {} -> {} {}", if x.default_on { "x" } else { " " }, x.group, x.kind, x.path, x.value.as_deref().unwrap_or(""), x.target, x.why);
            }
        }
    }

    /// What the record's programs left behind on this PC, without removing anything:
    /// `cargo test --lib live_leftovers -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_leftovers() {
        let t = std::time::Instant::now();
        for s in scan() {
            println!("== {} ({}) {} items", s.name, s.when, s.items.len());
            for x in &s.items {
                println!("  [{}] {} {} {} {} -> {}{}", if x.default_on { "x" } else { " " }, x.group, x.kind, x.path, x.value.as_deref().unwrap_or(""), x.target, if x.size > 0 { format!(" ({} MB)", x.size / 1_048_576) } else { String::new() });
            }
        }
        println!("{} ms", t.elapsed().as_millis());
    }
}
