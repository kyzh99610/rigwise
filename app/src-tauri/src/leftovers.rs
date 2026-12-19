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
//! with the folders its entry named. Those folders, plus folders directly under the usual roots
//! whose name is the install folder's or starts with it (5 characters or more: Quark → QuarkUpdater)
//! and Vendor\Product twins of the install folder in the other roots, make the program's places;
//! a folder that holds or sits inside a program still installed is never one, nor is a shared
//! folder (`apps::is_shared_dir`). A leftover is then anything that points only into those places:
//! COM servers, type libraries and their interfaces, ProgIDs and protocols whose every command and
//! icon is there (or whose CLSID is a removed one), "Open with" and association-toast values naming
//! those ProgIDs, App Paths, Run values and their StartupApproved switches, default-program
//! registrations, MuiCache names, `Software\<folder name>` keys, scheduled tasks, shortcuts, and
//! (machine-wide programs only) services. A per-user program's leftovers are looked for in the
//! user's own folders, HKCU and tasks the user may change only: its entry was writable by any
//! program of the user, so it must not be able to aim the elevated app at machine-wide places.
//!
//! How they go (`clean`): registry items are exported to a .reg file first (registry.rs's backup
//! folder, so the registry page lists the backup and restores it), tasks are exported as XML into
//! the same backup and restored with schtasks, services are exported and deleted through the
//! service manager only when stopped, and folders and shortcuts go to the Recycle Bin (Windows
//! asks first when one is too big for it). In the elevated app, files in the user's profile are
//! recycled by a normal-rights copy of RigWise (`--recycle`, through `elevation::run_as_user`),
//! so a junction a normal-rights program put in place can't turn the elevated app's move against
//! another folder. Everything is looked for again right before it goes: only what is still found
//! and was ticked in the window is touched.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::*;

use crate::apps;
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
    /// its install folder and the folders of its uninstaller and its own exe, as the entry named them
    pub dirs: Vec<String>,
    /// file name of its own exe ("quark.exe"), "" if none
    #[serde(default)]
    pub exe: String,
    /// local time of the uninstall, "2026-12-19 01:12"
    pub when: String,
}

impl Removed {
    fn key(&self) -> String {
        hash(&format!("{}|{}", self.name, self.when))
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Leftover {
    pub id: String,
    /// folder | shortcut | task | service | key | value
    pub kind: String,
    /// how the window groups it: folder | shortcut | task | service | startup | assoc | com | settings
    pub group: String,
    /// folder or file path, full registry key, task path or service name
    pub path: String,
    pub value: Option<String>,
    /// what it points at (a file in the program's places, a removed ProgID or CLSID), "" for folders
    pub target: String,
    pub size: u64,
    pub files: u64,
    /// ticked when the window shows it: everything but the data folders beside the install folder
    pub default_on: bool,
    /// needs administrator rights: HKLM, services, files outside the user's profile, tasks the user can't change
    pub admin: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct LeftoverSet {
    pub key: String,
    pub name: String,
    pub when: String,
    pub items: Vec<Leftover>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CleanResult {
    /// items removed (registry, tasks, services) or moved to the Recycle Bin (folders, shortcuts)
    pub done: usize,
    pub failed: usize,
    pub recycled: usize,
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
pub(crate) fn remember(app: &apps::InstalledApp, uninstaller: Option<&Path>) {
    let mut dirs: Vec<String> = Vec::new();
    let mut add = |d: String| {
        if !d.trim().is_empty() && !dirs.iter().any(|x| norm(x) == norm(&d)) {
            dirs.push(d);
        }
    };
    add(app.dir.clone());
    for f in [uninstaller.map(|p| p.to_string_lossy().to_string()), (!app.exe.is_empty()).then(|| app.exe.clone())].into_iter().flatten() {
        if let Some(p) = Path::new(&f).parent() {
            add(p.to_string_lossy().to_string());
        }
    }
    let exe = Path::new(&app.exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let name = app.name.strip_suffix(&format!(" {}", app.version)).unwrap_or(&app.name).to_string();
    let r = Removed { name, publisher: app.publisher.clone(), scope: app.scope.clone(), dirs, exe, when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string() };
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

/// 不用了: stop looking for this program's leftovers.
pub fn forget(key: &str) {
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
fn in_profile(p: &str) -> bool {
    let p = norm(p);
    ["USERPROFILE", "LOCALAPPDATA", "APPDATA"].iter().map(|v| norm(&util::env(v))).any(|r| r.len() > 3 && under(&p, &r))
}

fn is_link(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(true)
}

/// A file path in a command line, an icon reference ("C:\x\a.exe,0") or a plain path, normalized.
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
    Some(norm(&p))
}

/// The program's places: own folders (from its entry) and folders beside them that carry its name.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    norm: String,
    shown: String,
    own: bool,
}

/// What is installed now: folders (normalized) and names (lower case) that must never count as leftovers.
struct Installed {
    dirs: Vec<String>,
    names: HashSet<String>,
    /// folders of the files Windows Installer keeps for each installed product (packed product
    /// code, folder): an MSI entry often names no folder of its own. Epic Online Services (MSI,
    /// no InstallLocation) lives in `Program Files (x86)\Epic Games\Epic Online Services`, inside the
    /// folder the Epic Games Launcher's entry names, so without these the launcher's leftovers
    /// would have taken the whole `Epic Games` folder and the EOS service with it (BD790i, 2026-12-19).
    msi: Vec<(String, String)>,
}

fn installed_now() -> Installed {
    let apps = apps::installed_apps();
    let mut dirs: Vec<String> = Vec::new();
    let mut names = HashSet::new();
    for a in &apps {
        names.insert(a.name.to_lowercase());
        for d in [a.dir.clone(), Path::new(&a.exe).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()] {
            if !d.is_empty() && !apps::is_shared_dir(&d) {
                names.insert(leaf(&norm(&d)).to_string());
                dirs.push(norm(&d));
            }
        }
    }
    for d in apps::hidden_install_dirs() {
        dirs.push(norm(&d));
    }
    Installed { dirs, names, msi: msi_component_dirs() }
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
            for (product, v) in k.enum_values().flatten() {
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
}

fn places(r: &Removed, inst: &Installed) -> Vec<Place> {
    let (user_roots, machine_roots) = roots();
    let user = r.scope != "machine";
    let allowed: Vec<String> = if user { user_roots.clone() } else { user_roots.iter().chain(machine_roots.iter()).cloned().collect() };
    let is_root = |d: &str| user_roots.iter().chain(machine_roots.iter()).any(|x| norm(x) == d);
    let mut out: Vec<Place> = Vec::new();
    for d in &r.dirs {
        let mut shown = util::expand_env(d.trim().trim_matches('"')).trim_end_matches('\\').to_string();
        if GENERIC.contains(&leaf(&shown).to_lowercase().as_str()) {
            if let Some(p) = Path::new(&shown).parent() {
                shown = p.to_string_lossy().to_string();
            }
        }
        let n = norm(&shown);
        if !n.contains(":\\") || apps::is_shared_dir(&shown) || is_root(&n) || inst.owns(&n) || out.iter().any(|p| p.norm == n) {
            continue;
        }
        // a per-user program lives in the user's profile: anything else its entry names is ignored
        if user && !in_profile(&n) {
            continue;
        }
        out.push(Place { norm: n, shown, own: true });
    }
    let own: Vec<Place> = out.clone();
    for p in &own {
        let name = leaf(&p.shown).to_string();
        let lname = name.to_lowercase();
        if lname.is_empty() {
            continue;
        }
        let prefix = name.chars().count() >= 5;
        for root in &allowed {
            let Ok(rd) = fs::read_dir(root) else { continue };
            for e in rd.flatten() {
                let sub = e.file_name().to_string_lossy().to_string();
                let ls = sub.to_lowercase();
                if !(ls == lname || (prefix && ls.starts_with(&lname))) {
                    continue;
                }
                // a folder named like another installed program is that program's
                if ls != lname && inst.names.contains(&ls) {
                    continue;
                }
                let path = e.path();
                let shown = path.to_string_lossy().to_string();
                let n = norm(&shown);
                if !path.is_dir() || is_link(&path) || apps::is_shared_dir(&shown) || is_root(&n) || inst.owns(&n) || out.iter().any(|x| x.norm == n) {
                    continue;
                }
                out.push(Place { norm: n, shown, own: false });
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
                        out.push(Place { norm: n, shown, own: false });
                    }
                }
            }
        }
    }
    out
}

// ------------------------------------------------------------------ finding

struct Finder<'a> {
    places: &'a [String],
    out: Vec<Leftover>,
    progids: HashSet<String>,
    clsids: HashSet<String>,
}

const HKCU_NAME: &str = "HKEY_CURRENT_USER";
const HKLM_NAME: &str = "HKEY_LOCAL_MACHINE";

/// Top keys of Classes that are not ProgIDs or protocols.
const NOT_PROGIDS: &[&str] = &[
    "clsid", "interface", "typelib", "appid", "wow6432node", "local settings", "applications", "systemfileassociations", "*", "directory", "folder", "drive",
    "allfilesystemobjects", "desktopbackground", "unknown", "mime", "installer", "extensions", "packagedcom", "activatableclasses", "record", "component categories",
    "filetype", "media type", "protocols", "cid", "network", "exefile", "lnkfile", "batfile", "cmdfile", "comfile", "dllfile", "msi.package",
];

/// Settings keys under Software that belong to many programs.
const SHARED_KEYS: &[&str] = &[
    "microsoft", "classes", "clients", "policies", "wow6432node", "registeredapplications", "appdatalow", "intel", "nvidia corporation", "amd", "google",
    "mozilla", "apple inc.", "oracle", "odbc", "khronos", "realtek", "logitech", "asus", "msi", "gigabyte", "valve", "adobe", "programs",
];

fn open(h: &RegKey, path: &str) -> Option<RegKey> {
    h.open_subkey_with_flags(path, KEY_READ).ok()
}

fn sv(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).unwrap_or_default()
}

fn subkeys(k: &RegKey) -> Vec<String> {
    k.enum_keys().flatten().collect()
}

fn values(k: &RegKey) -> Vec<String> {
    k.enum_values().flatten().map(|(n, _)| n).collect()
}

impl<'a> Finder<'a> {
    fn inside(&self, raw: &str) -> Option<String> {
        let t = target_of(raw)?;
        self.places.iter().any(|d| under(&t, d)).then_some(t)
    }

    /// Every path given points into the places (and there is at least one): the first, else None.
    fn all_inside(&self, raws: &[String]) -> Option<String> {
        let raws: Vec<&String> = raws.iter().filter(|r| !r.trim().is_empty()).collect();
        if raws.is_empty() {
            return None;
        }
        let mut first = None;
        for r in raws {
            let t = self.inside(r)?;
            first.get_or_insert(t);
        }
        first
    }

    fn push(&mut self, kind: &str, group: &str, path: String, value: Option<String>, target: String, admin: bool) {
        let id = hash(&format!("{kind}|{group}|{path}|{}", value.as_deref().unwrap_or("")));
        if self.out.iter().any(|x| x.id == id) {
            return;
        }
        self.out.push(Leftover { id, kind: kind.into(), group: group.into(), path, value, target, size: 0, files: 0, default_on: true, admin });
    }

    fn key(&mut self, group: &str, full: String, target: String) {
        let admin = full.starts_with(HKLM_NAME);
        self.push("key", group, full, None, target, admin);
    }

    fn value(&mut self, group: &str, full: String, name: String, target: String) {
        let admin = full.starts_with(HKLM_NAME);
        self.push("value", group, full, Some(name), target, admin);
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
                if let Some(t) = self.all_inside(&servers) {
                    self.clsids.insert(g.to_lowercase());
                    self.key("com", format!(r"{hname}\{classes}\{clsid_root}\{g}"), t);
                }
            }
        }
        // type libraries: every registered file of every version and language in the places
        let mut typelibs = HashSet::new();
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
                if let Some(t) = self.all_inside(&files) {
                    typelibs.insert(g.to_lowercase());
                    self.key("com", format!(r"{hname}\{classes}\TypeLib\{g}"), t);
                }
            }
        }
        // interfaces described by those type libraries
        if !typelibs.is_empty() {
            for iface_root in ["Interface", r"WOW6432Node\Interface"] {
                let Some(ir) = open(&root, iface_root) else { continue };
                for g in subkeys(&ir).into_iter().filter(|g| g.starts_with('{')) {
                    let Some(tl) = open(&ir, &format!(r"{g}\TypeLib")) else { continue };
                    let lib = sv(&tl, "").to_lowercase();
                    if typelibs.contains(&lib) {
                        self.key("com", format!(r"{hname}\{classes}\{iface_root}\{g}"), lib);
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
        let mut aumids: HashSet<String> = HashSet::new();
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
            let target = if has_paths {
                self.all_inside(&paths)
            } else {
                classes_named.iter().map(|c| c.to_lowercase()).find(|c| self.clsids.contains(c))
            };
            if let Some(t) = target {
                self.progids.insert(n.to_lowercase());
                let a = aumid_of(&k);
                if !a.is_empty() {
                    aumids.insert(a.to_lowercase());
                }
                self.key("assoc", format!(r"{hname}\{classes}\{n}"), t);
            } else if !has_paths && classes_named.iter().all(|c| c.trim().is_empty()) {
                husks.push((n.clone(), aumid_of(&k)));
            }
        }
        // what the program's own uninstaller emptied: Quark's uninstaller left QuarkHTM with only its
        // name and AppUserModelId "Quark", the identity of the Quark ProgID found above, while
        // QuarkHTM.mp3 … still named quark.exe
        for (n, a) in husks {
            let l = n.to_lowercase();
            let same_app = !a.is_empty() && aumids.contains(&a.to_lowercase());
            let family = self.progids.iter().any(|p| p.strip_prefix(&l).is_some_and(|rest| rest.starts_with('.')));
            if same_app || family {
                let why = if same_app { a } else { l.clone() };
                self.progids.insert(l);
                self.key("assoc", format!(r"{hname}\{classes}\{n}"), why);
            }
        }
        // "Open with" lists of file types naming those ProgIDs
        if !self.progids.is_empty() {
            for n in names.iter().filter(|n| n.starts_with('.')) {
                let Some(k) = open(&root, &format!(r"{n}\OpenWithProgids")) else { continue };
                for v in values(&k) {
                    if self.progids.contains(&v.to_lowercase()) {
                        self.value("assoc", format!(r"{hname}\{classes}\{n}\OpenWithProgids"), v.clone(), v);
                    }
                }
            }
        }
    }

    /// Per-hive places outside Classes: App Paths, Run and its StartupApproved switches, default
    /// programs, settings keys.
    fn software(&mut self, hive: &RegKey, hname: &str, soft: &str, r: &Removed, place_names: &[String], inst: &Installed) {
        let cv = format!(r"{soft}\Microsoft\Windows\CurrentVersion");
        // App Paths
        if let Some(ap) = open(hive, &format!(r"{cv}\App Paths")) {
            for n in subkeys(&ap) {
                let Some(k) = open(&ap, &n) else { continue };
                let exe = sv(&k, "");
                let t = if exe.trim().is_empty() { self.inside(&sv(&k, "Path")) } else { self.inside(&exe) };
                if let Some(t) = t {
                    self.key("assoc", format!(r"{hname}\{cv}\App Paths\{n}"), t);
                }
            }
        }
        // Run values
        let mut runs = vec![format!(r"{cv}\Run"), format!(r"{cv}\RunOnce")];
        if hname == HKLM_NAME {
            runs.push(format!(r"{soft}\WOW6432Node\Microsoft\Windows\CurrentVersion\Run"));
            runs.push(format!(r"{soft}\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce"));
        }
        let mut gone_names: HashSet<String> = HashSet::new();
        let mut all_names: HashSet<String> = HashSet::new();
        for run in &runs {
            let Some(k) = open(hive, run) else { continue };
            for v in values(&k) {
                all_names.insert(v.to_lowercase());
                if let Some(t) = self.inside(&sv(&k, &v)) {
                    gone_names.insert(v.to_lowercase());
                    self.value("startup", format!(r"{hname}\{run}"), v, t);
                }
            }
        }
        // their Task Manager switches, and switches left without a Run value that carry the program's name
        let stem = Path::new(&r.exe).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let named = |v: &str| !v.is_empty() && (v == stem || place_names.iter().any(|p| p == v));
        for sw in ["Run", "Run32"] {
            let path = format!(r"{cv}\Explorer\StartupApproved\{sw}");
            let Some(k) = open(hive, &path) else { continue };
            for v in values(&k) {
                let l = v.to_lowercase();
                if gone_names.contains(&l) || (!all_names.contains(&l) && named(&l)) {
                    self.value("startup", format!(r"{hname}\{path}"), v.clone(), v);
                }
            }
        }
        // default-program registrations (browsers, mail, media players)
        for clients in [format!(r"{soft}\Clients"), format!(r"{soft}\WOW6432Node\Clients")] {
            let Some(c) = open(hive, &clients) else { continue };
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
                        self.key("assoc", format!(r"{hname}\{clients}\{ty}\{n}"), t);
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
                if place_names.contains(&l) && !SHARED_KEYS.contains(&l.as_str()) && !inst.names.contains(&l) {
                    self.key("settings", format!(r"{hname}\{sr}\{n}"), String::new());
                }
            }
        }
        // "registered applications" pointing at a key that goes
        let reg_apps = format!(r"{soft}\RegisteredApplications");
        if let Some(k) = open(hive, &reg_apps) {
            for v in values(&k) {
                let target = format!(r"{hname}\{}", sv(&k, &v).trim_matches('\\')).to_lowercase();
                let hit = self.out.iter().any(|x| x.kind == "key" && under(&target, &x.path.to_lowercase()));
                if hit {
                    self.value("assoc", format!(r"{hname}\{reg_apps}"), v.clone(), target);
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
                    self.value("settings", format!(r"{HKCU_NAME}\{mui}"), v, t);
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
                let hit = self.progids.iter().find(|p| l.strip_prefix(p.as_str()).is_some_and(|rest| rest.starts_with('_') || rest.starts_with('.'))).cloned();
                if let Some(p) = hit {
                    self.value("assoc", format!(r"{HKCU_NAME}\{toasts}"), v, p);
                }
            }
        }
        let exts = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
        if let Some(fe) = open(hkcu, exts) {
            for ext in subkeys(&fe) {
                let Some(k) = open(&fe, &format!(r"{ext}\OpenWithProgids")) else { continue };
                for v in values(&k) {
                    if self.progids.contains(&v.to_lowercase()) {
                        self.value("assoc", format!(r"{HKCU_NAME}\{exts}\{ext}\OpenWithProgids"), v.clone(), v);
                    }
                }
            }
        }
    }

    /// Scheduled tasks whose program is in the places. A per-user program's only when the user may
    /// change the task (`user_only`).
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
                    let mut hit = None;
                    for a in 1..=n {
                        let Ok(a) = acts.get_Item(a) else { continue };
                        let Ok(x) = a.cast::<IExecAction>() else { continue };
                        let mut p = BSTR::new();
                        let _ = x.Path(&mut p);
                        if let Some(t) = self.inside(&format!("\"{}\"", util::expand_env(p.to_string().trim().trim_matches('"')))) {
                            hit = Some(t);
                            break;
                        }
                    }
                    let Some(target) = hit else { continue };
                    let sddl = t.GetSecurityDescriptor(4).map(|b| b.to_string()).unwrap_or_default();
                    let writable = crate::startup::user_can_write(&sddl, &sid);
                    if user_only && !writable {
                        continue;
                    }
                    let Ok(path) = t.Path() else { continue };
                    self.push("task", "task", path.to_string(), None, target, !writable);
                }
            }
        }
    }

    /// Shortcuts on the desktop and in the Start menu (machine-wide ones for machine-wide programs).
    fn shortcuts(&mut self, machine: bool) {
        use windows::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop};
        let mut ids = vec![FOLDERID_Desktop, FOLDERID_Programs];
        if machine {
            ids.extend([FOLDERID_PublicDesktop, FOLDERID_CommonPrograms]);
        }
        for id in ids {
            let Some(dir) = util::known_folder(&id) else { continue };
            let mut stack = vec![(dir, 0)];
            while let Some((d, depth)) = stack.pop() {
                let Ok(rd) = fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    if is_link(&p) {
                        continue;
                    }
                    if p.is_dir() {
                        if depth < 3 {
                            stack.push((p, depth + 1));
                        }
                    } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                        let Some(t) = crate::startup::shortcut_target(&p).and_then(|t| self.inside(&format!("\"{t}\""))) else { continue };
                        let shown = p.to_string_lossy().to_string();
                        let admin = !in_profile(&shown);
                        self.push("shortcut", "shortcut", shown, None, t, admin);
                    }
                }
            }
        }
    }

    /// Services whose program is in the places (machine-wide programs only).
    fn services(&mut self) {
        let Some(root) = open(&RegKey::predef(HKEY_LOCAL_MACHINE), r"SYSTEM\CurrentControlSet\Services") else { return };
        for n in subkeys(&root) {
            let Some(k) = open(&root, &n) else { continue };
            let img = sv(&k, "ImagePath");
            if let Some(t) = self.inside(&img) {
                self.push("service", "service", n, None, t, true);
            }
        }
    }
}

/// What `r` left behind now.
fn find(r: &Removed, inst: &Installed) -> Vec<Leftover> {
    let pl = places(r, inst);
    if pl.is_empty() {
        return vec![];
    }
    let (user_roots, machine_roots) = roots();
    let std_root = |n: &str| user_roots.iter().chain(machine_roots.iter()).any(|x| under(n, &norm(x)));
    let norms: Vec<String> = pl.iter().map(|p| p.norm.clone()).collect();
    let mut f = Finder { places: &norms, out: Vec::new(), progids: HashSet::new(), clsids: HashSet::new() };
    let machine = r.scope == "machine";
    // the folders themselves
    for p in &pl {
        let path = Path::new(&p.shown);
        if !path.is_dir() || is_link(path) {
            continue;
        }
        let (size, files) = util::dir_size(path);
        let id = hash(&format!("folder|folder|{}|", p.shown));
        let admin = !in_profile(&p.shown);
        f.out.push(Leftover { id, kind: "folder".into(), group: "folder".into(), path: p.shown.clone(), value: None, target: String::new(), size, files, default_on: p.own && std_root(&p.norm), admin });
    }
    f.shortcuts(machine);
    f.tasks(!machine);
    if machine {
        f.services();
    }
    let place_names: Vec<String> = pl.iter().map(|p| leaf(&p.norm).to_string()).filter(|n| !n.is_empty()).collect();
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
    let list = load();
    if list.is_empty() {
        return vec![];
    }
    let inst = installed_now();
    let day_ago = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d %H:%M").to_string();
    let mut sets = Vec::new();
    let mut keep = Vec::new();
    for r in list.iter().rev() {
        let items = find(r, &inst);
        if !items.is_empty() || r.when >= day_ago {
            keep.push(r.clone());
            sets.push(LeftoverSet { key: r.key(), name: r.name.clone(), when: r.when.clone(), items });
        }
    }
    if keep.len() != list.len() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        keep.reverse();
        save(&keep);
    }
    let n: usize = sets.iter().map(|s| s.items.len()).sum();
    log(&tr!("卸载残留：{p} 个卸载过的软件，找到 {n} 项残留", p = sets.len(), n));
    sets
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
    recycle_here(p)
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
            let h = h.map_err(|e| e.message())?;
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

#[derive(Serialize, Deserialize)]
struct TaskBackup {
    file: String,
    path: String,
}

/// Remove the ticked leftovers of one program (see the module comment).
pub fn clean(key: &str, ids: &[String], rep: &Reporter) -> Result<CleanResult, String> {
    let r = load().into_iter().find(|r| r.key() == key).ok_or_else(|| tr!("找不到这个软件的记录了，请重新扫描"))?;
    let inst = installed_now();
    // looked for again right before anything goes: only what is still found counts
    let now = find(&r, &inst);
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
    let dir = if needs_backup { Some(registry::new_backup_dir()?) } else { None };
    let mut done_rows: Vec<RegIssue> = Vec::new();
    let mut tasks: Vec<TaskBackup> = Vec::new();
    let mut kept = 0usize;
    // what stops a start first, files last: tasks, services, values, keys, shortcuts, folders
    let order = |x: &&Leftover| match x.kind.as_str() {
        "task" => 0,
        "service" => 1,
        "value" => 2,
        "key" => 3,
        "shortcut" => 4,
        _ => 5,
    };
    let mut chosen = chosen;
    chosen.sort_by_key(order);
    for (n, x) in chosen.iter().enumerate() {
        rep.send(&x.id, "clean", &tr!("正在清理…"));
        let what = match &x.value {
            Some(v) => format!("{} → {v}", x.path),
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
        };
        let outcome: Result<bool, String> = match x.kind.as_str() {
            "key" | "value" => {
                let d = dir.as_ref().expect("backup folder");
                let file = d.join(format!("{:04}_leftover.reg", n + 1));
                match registry::split_key(&x.path) {
                    None => Err(tr!("键路径不对")),
                    Some((hive, sub)) => match registry::backup_and_delete(&row("leftover"), hive, &sub, &file) {
                        Ok(()) => {
                            kept += 1;
                            done_rows.push(row("leftover"));
                            Ok(false)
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
                match remove_task(&x.path, &d.join(&fname)) {
                    Ok(()) => {
                        kept += 1;
                        tasks.push(TaskBackup { file: fname, path: x.path.clone() });
                        done_rows.push(row("leftover_task"));
                        Ok(false)
                    }
                    Err(e) => {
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
                        done_rows.push(i);
                        Ok(false)
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&file);
                        Err(e)
                    }
                }
            }
            _ => recycle(&x.path).map(|_| true),
        };
        match outcome {
            Ok(recycled) => {
                res.done += 1;
                if recycled {
                    res.recycled += 1;
                }
                rep.send(&x.id, "done", &if recycled { tr!("已移到回收站") } else { tr!("已删除（已备份）") });
                log(&tr!("卸载残留 {name}：已清理 {what}", name = r.name, what));
            }
            Err(e) => {
                res.failed += 1;
                let denied = e.contains("拒绝访问") || e.contains("denied") || e.contains("(os error 5)"); // i18n-ignore
                let msg = if denied { tr!("需要管理员权限") } else { e.clone() };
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
            let _ = util::write_atomic(&d.join("index.json"), serde_json::to_string_pretty(&done_rows).unwrap_or_default());
            if !tasks.is_empty() {
                let _ = util::write_atomic(&d.join("tasks.json"), serde_json::to_string_pretty(&tasks).unwrap_or_default());
            }
            res.backup = d.to_string_lossy().to_string();
        }
    }
    res.left = find(&r, &installed_now()).len();
    log(&tr!("卸载残留 {name}：清理了 {ok} 项（{bin} 项移到回收站），失败 {bad} 项，还剩 {left} 项", name = r.name, ok = res.done, bin = res.recycled, bad = res.failed, left = res.left));
    Ok(res)
}

/// The tasks a registry backup holds (`tasks.json`): restored with schtasks from the XML exported
/// before they were deleted, with the app's own rights or, for a backup in the user's folder, the
/// desktop user's normal rights. (ok, failed)
pub(crate) fn restore_tasks(dir: &Path, own_rights: bool) -> (usize, usize) {
    let Ok(t) = fs::read_to_string(dir.join("tasks.json")) else { return (0, 0) };
    let list: Vec<TaskBackup> = serde_json::from_str(&t).unwrap_or_default();
    let (mut ok, mut bad) = (0, 0);
    for b in list {
        if b.file.contains(['\\', '/']) || b.file.contains("..") {
            bad += 1;
            continue;
        }
        let xml = dir.join(&b.file).to_string_lossy().to_string();
        let args = ["/Create".to_string(), "/TN".to_string(), b.path.clone(), "/XML".to_string(), xml, "/F".to_string()];
        let o = if own_rights {
            let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            util::run("schtasks.exe", &a, Duration::from_secs(60))
        } else {
            crate::elevation::run_as_user("schtasks.exe", &args, Duration::from_secs(60))
        };
        match o {
            Ok(o) if o.ok() => ok += 1,
            _ => bad += 1,
        }
    }
    (ok, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    #[test]
    fn finds_a_removed_programs_leftovers() {
        let la = util::env("LOCALAPPDATA");
        let tag = format!("RigWiseLeftTest{}", std::process::id());
        let install = format!(r"{la}\Programs\{tag}");
        let data = format!(r"{la}\{tag}");
        let upd = format!(r"{la}\{tag}Updater");
        fs::create_dir_all(&data).unwrap();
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
        let r = Removed { name: tag.clone(), scope: "user".into(), dirs: vec![install.clone()], exe: format!("{tag}.exe"), when: "2026-12-19 01:12".into(), ..Default::default() };
        let inst = Installed { dirs: vec![], names: HashSet::new(), msi: vec![] };
        let found = find(&r, &inst);
        let has = |kind: &str, path_end: &str| found.iter().any(|x| x.kind == kind && x.path.to_lowercase().ends_with(&path_end.to_lowercase()));
        // cleanup before asserting
        let _ = hkcu.delete_subkey_all(&cls);
        let _ = hkcu.delete_subkey_all(&mixed);
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Husk"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Other"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\CLSID\{clsid}"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{tag}Updater.Update"));
        let _ = hkcu.delete_subkey_all(format!(r"Software\{tag}Updater"));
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
    }

    #[test]
    fn a_per_user_entry_cannot_point_at_machine_folders() {
        let pf = util::env("ProgramFiles");
        let inst = Installed { dirs: vec![], names: HashSet::new(), msi: vec![] };
        let r = Removed { name: "x".into(), scope: "user".into(), dirs: vec![format!(r"{pf}\Common Files\Something")], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // shared folders and roots never
        let r = Removed { name: "x".into(), scope: "machine".into(), dirs: vec![pf.clone(), util::env("LOCALAPPDATA")], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // a folder an installed program still uses
        let la = util::env("LOCALAPPDATA");
        let d = format!(r"{la}\Programs\Busy");
        let inst = Installed { dirs: vec![norm(&format!(r"{d}\sub"))], names: HashSet::new(), msi: vec![] };
        let r = Removed { name: "x".into(), scope: "user".into(), dirs: vec![d.clone()], when: "2026-12-19 01:12".into(), ..Default::default() };
        assert!(places(&r, &inst).is_empty());
        // another MSI product's files inside it (Epic Online Services in the Epic Games folder), but
        // not a file an MSI product put into a shared folder above it
        let inst = Installed { dirs: vec![], names: HashSet::new(), msi: vec![("X".into(), norm(&format!(r"{d}\Online Services\service")))] };
        assert!(places(&r, &inst).is_empty());
        let inst = Installed { dirs: vec![], names: HashSet::new(), msi: vec![("X".into(), norm(&format!(r"{la}\Programs")))] };
        assert_eq!(places(&r, &inst).len(), 1);
    }

    /// A task and a key go into a backup folder and come back from it the way 还原 brings them back
    /// (schtasks /XML for tasks.json, reg import for the .reg file). Current-user task and HKCU key only.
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
        assert_eq!(restore_tasks(&dir, true), (1, 0));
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
        let issue = RegIssue { id: "x".into(), category: "leftover".into(), category_name: String::new(), key: key.clone(), value: None, detail: String::new(), missing: String::new() };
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
            let mut inst = installed_now();
            let mine: Vec<String> = [a.dir.clone(), Path::new(&a.exe).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()].into_iter().filter(|d| !d.is_empty()).map(|d| norm(&d)).collect();
            inst.dirs.retain(|d| !mine.contains(d));
            if let Some(packed) = apps::packed_guid(&a.key_name) {
                inst.msi.retain(|(p, _)| *p != packed);
            }
            inst.names.remove(&a.name.to_lowercase());
            for d in &mine {
                inst.names.remove(leaf(d));
            }
            let r = Removed { name: a.name.clone(), scope: a.scope.clone(), dirs: vec![a.dir.clone()], exe: Path::new(&a.exe).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), when: "x".into(), ..Default::default() };
            let found = find(&r, &inst);
            println!("== {} [{}] {} → {} items", a.name, a.scope, a.dir, found.len());
            for x in &found {
                println!("  [{}] {} {} {} {} -> {}", if x.default_on { "x" } else { " " }, x.group, x.kind, x.path, x.value.as_deref().unwrap_or(""), x.target);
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
