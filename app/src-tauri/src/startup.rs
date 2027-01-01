//! Startup manager: programs that start with Windows (Run keys, Startup folders, scheduled tasks
//! that run at sign-in or boot, Store apps) and third-party services that start automatically.
//!
//! Turning one off never deletes anything and is undone by turning it back on:
//! - Run entries and Startup-folder shortcuts are switched off the way Task Manager does it
//!   (the StartupApproved values), so Task Manager shows the same state;
//! - scheduled tasks are disabled in Task Scheduler;
//! - Store apps are switched where Task Manager switches them (`storestart.rs`);
//! - services are set to Manual (they can still start when the program that needs them asks); the
//!   previous start type (automatic or delayed) is kept in `startup-changes.json` for turning it
//!   back on.
//!
//! Changes take effect at the next start; nothing that is running now is stopped. Windows' own
//! services, driver components (DriverStore) and services hosted in svchost are never listed.
//! Hints: a tool for hardware this PC doesn't have ("unused", e.g. Samsung Magician without a
//! Samsung drive), or something better left on ("keep", e.g. remote-access tools).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IPersistFile, STGM_READ};
use windows::Win32::System::Services::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{IShellLinkW, SHLoadIndirectString, SLGP_RAWPATH, ShellLink};
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, PWSTR};
use winreg::RegKey;
use winreg::enums::*;

use crate::progress::Reporter;
use crate::registry::{PathState, check_path, program_of};
use crate::{system, util};

#[derive(Serialize, Clone, Debug)]
pub struct Item {
    /// stable id: run:<HKCU|HKLM|HKLM32>:<value>, folder:<user|common>:<file>, task:<path>, svc:<name>,
    /// store:<package family>:<TaskId>
    pub id: String,
    /// run | folder | task | service | store
    pub kind: String,
    pub name: String,
    pub command: String,
    /// where Windows keeps it (registry key, folder, task path, service name, package family and task)
    pub location: String,
    /// company name from the program's version information, else its valid signature's signer
    pub publisher: String,
    /// the installed program it belongs to (uninstall entry's name), empty when none fits
    pub program: String,
    /// the program file `publisher` was looked up in
    #[serde(skip)]
    pub(crate) file: Option<String>,
    /// it crashed: a task whose last run ended in a crash, a service Windows saw end unexpectedly
    #[serde(skip)]
    pub(crate) crash: Option<Crash>,
    /// starts automatically now
    pub enabled: bool,
    /// changing it needs administrator rights
    pub needs_admin: bool,
    /// services: auto | delayed | manual | disabled
    pub start: String,
    /// services: running right now
    pub running: bool,
    /// the program file is gone
    pub missing: bool,
    pub hint: Option<Hint>,
    /// what the program calls itself, where the entry's name and `program` don't say it (`own_names`)
    pub aka: Vec<String>,
    /// the program's file name; empty when there is none, or only a host such as cmd.exe that runs a script
    pub exe: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Hint {
    /// unused (hardware for it isn't here) | keep (better left on) | gone (file missing) | crash |
    /// optional (safe to turn off, or off unless the text's “if” applies) | fixed (can't be switched)
    pub level: String,
    pub text: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Change {
    pub id: String,
    pub enable: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct ChangeResult {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub message: String,
}

/// A startup item that an app's update or uninstall switched on (apps.rs `ItemResult::startup`,
/// uninstall.rs `Uninstalled::startup`).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Switched {
    pub id: String,
    pub name: String,
    /// it was there before and off; false = there was no such item before
    pub again: bool,
}

/// The last scan: only items listed there can be changed.
static LAST: Mutex<Vec<Item>> = Mutex::new(Vec::new());
/// One restore point per run of the app is enough for these small, reversible changes.
static RESTORE_POINT_DONE: AtomicBool = AtomicBool::new(false);

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

// ------------------------------------------------------------------ scanning

#[derive(Serialize, Clone, Debug, Default)]
pub struct Scan {
    pub items: Vec<Item>,
    /// what Windows couldn't be asked for, by name: such items or their crash hints are missing
    pub unread: Vec<String>,
}

pub fn scan() -> Scan {
    let mut v = Vec::new();
    let mut unread = Vec::new();
    scan_run(&mut v);
    scan_folders(&mut v);
    scan_tasks(&mut v, &mut unread);
    scan_services(&mut v, &mut unread);
    let hw = Hardware::detect();
    let signers = fill_signers(&mut v, &hw);
    // Microsoft's own services are left out (`scan_services`); those whose file names no company
    // or a placeholder are known only now, by their signer. One RigWise changed stays, to undo it.
    let journal = Journal::load();
    v.retain(|i| !(i.kind == "service" && i.publisher == "Microsoft Corporation" && !i.id.strip_prefix("svc:").is_some_and(|n| journal.services.contains_key(n))));
    fill_programs(&mut v);
    // these name their app and publisher themselves
    crate::storestart::scan(&mut v, &mut unread);
    fill_names(&mut v);
    for it in v.iter_mut().filter(|i| i.hint.is_none()) {
        it.hint = hint_for(it, &hw, it.file.as_ref().and_then(|f| signers.get(f)).map_or("", String::as_str));
    }
    // hints first (most useful at the top), then by name
    let rank = |i: &Item| match i.hint.as_ref().map(|h| h.level.as_str()) {
        Some("unused") => 0,
        Some("gone") | Some("crash") => 1,
        _ => 2,
    };
    v.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    if let Ok(mut l) = LAST.lock() {
        *l = v.clone();
    }
    Scan { items: v, unread }
}

/// What starts with Windows right now, to compare before and after an app's update (`switched_on`).
/// Quick and read-only: no signers, hints or crash records. Of the services only those RigWise set
/// to Manual: an installer that writes its service anew makes them start by themselves again.
pub fn snapshot() -> Scan {
    let mut s = start_entries();
    if let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SERVICES) {
        s.items.extend(Journal::load().services.into_keys().filter_map(|n| root.open_subkey(&n).ok().map(|k| service_entry(&n, &k))));
    }
    s
}

/// `snapshot` for an uninstall, with every service of other makers whatever its start type: an
/// uninstaller may switch on what is not its own. CCleaner 7's (7800X3D, 2026-12-25) woke the services
/// its Performance Optimizer had put to sleep: three of other programs went from disabled to
/// automatic or manual. Not for updates, whose own new service is part of what the user installs.
pub fn snapshot_all() -> Scan {
    let mut s = start_entries();
    match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SERVICES) {
        Ok(root) => s.items.extend(util::sub_keys(&root).iter().filter_map(|n| {
            let k = root.open_subkey(n).ok()?;
            third_party(&k).map(|_| service_entry(n, &k))
        })),
        Err(_) => s.unread.push(tr!("后台服务")),
    }
    s
}

/// The snapshot to compare `before` with. When Windows gave everything then and doesn't now, it is
/// asked once more.
pub fn snapshot_after(before: &Scan, take: fn() -> Scan) -> Scan {
    let after = take();
    if after.unread.is_empty() || !before.unread.is_empty() {
        return after;
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    take()
}

fn start_entries() -> Scan {
    let mut v = Vec::new();
    let mut unread = Vec::new();
    scan_run(&mut v);
    scan_folders(&mut v);
    scan_tasks(&mut v, &mut unread);
    Scan { items: v, unread }
}

/// A service as the snapshots keep it.
fn service_entry(name: &str, k: &RegKey) -> Item {
    let image: String = k.get_value("ImagePath").unwrap_or_default();
    let file = program_file(&image);
    let start = start_type(k);
    Item {
        id: format!("svc:{name}"),
        kind: "service".into(),
        name: service_title(name, k),
        command: image,
        location: name.into(),
        publisher: String::new(),
        program: String::new(),
        missing: file.as_deref().is_some_and(|f| !exists(f, false)),
        file,
        crash: None,
        enabled: matches!(start, "auto" | "delayed"),
        needs_admin: true,
        start: start.into(),
        running: false,
        hint: None,
        aka: vec![],
        exe: String::new(),
    }
}

/// The startup items an update or uninstall switched on, from the snapshots right before its installer
/// and after it: those that were off (Discord on the 5980HX and Samsung Magician on two PCs, 2026-12-23: off
/// for years, on again after the update) and new ones. A program that already started with Windows
/// and now does so through another entry isn't news (TRCC 2.1.8 has a task where 1.5.5 had a Run
/// value); one that was switched off and came back under another entry is. Tasks and services Windows
/// didn't give before aren't new ones. A service that went from disabled to manual isn't among them:
/// it doesn't start with Windows (`startable`).
pub fn switched_on(before: &Scan, after: &Scan) -> Vec<Switched> {
    // what a host runs is in its command line: two items of cmd.exe are not the same program
    let program = |i: &Item| i.file.as_deref().map(|f| if is_host(f) { i.command.to_lowercase() } else { program_key(f) });
    after
        .items
        .iter()
        .filter(|a| a.enabled && !a.missing)
        .filter_map(|a| {
            let again = match before.items.iter().find(|b| b.id.eq_ignore_ascii_case(&a.id)) {
                Some(b) if b.enabled => return None,
                Some(_) => true,
                None if !before.unread.is_empty() && matches!(a.kind.as_str(), "task" | "service") => return None,
                None => {
                    let mut same = before.items.iter().filter(|b| program(b).is_some() && program(b) == program(a)).peekable();
                    let known = same.peek().is_some();
                    if same.any(|b| b.enabled) {
                        return None;
                    }
                    known
                }
            };
            Some(Switched { id: a.id.clone(), name: a.name.clone(), again })
        })
        .collect()
}

/// The services that were disabled and are manual now, by name. They don't start with Windows, and the
/// startup page doesn't list them, but other programs can start them again: somebody had switched them
/// off for good, so an uninstall says it, apart from what `switched_on` finds.
pub fn startable(before: &Scan, after: &Scan) -> Vec<String> {
    let was_disabled = |a: &Item| before.items.iter().any(|b| b.start == "disabled" && b.id.eq_ignore_ascii_case(&a.id));
    after.items.iter().filter(|a| a.kind == "service" && a.start == "manual" && !a.missing && was_disabled(a)).map(|a| a.name.clone()).collect()
}

/// Windows' programs that only run somebody else's command or script.
fn is_host(file: &str) -> bool {
    let name = file.rsplit('\\').next().unwrap_or(file).to_lowercase();
    matches!(name.as_str(), "cmd.exe" | "powershell.exe" | "pwsh.exe" | "wscript.exe" | "cscript.exe" | "mshta.exe" | "rundll32.exe" | "conhost.exe" | "explorer.exe")
}

/// The program's file name and its own names, so that an entry is found by the name one knows it by.
fn fill_names(v: &mut [Item]) {
    for it in v.iter_mut() {
        let Some(f) = it.file.clone().or_else(|| program_file(&it.command)).filter(|f| !is_host(f)) else { continue };
        it.exe = f.rsplit('\\').next().unwrap_or(&f).to_string();
        if it.file.is_some() {
            let f = util::expand_env(&f);
            it.aka = own_names(&util::version_string(&f, "ProductName"), &util::version_string(&f, "FileDescription"), &[&it.name, &it.program]);
        }
    }
}

/// A program's product name and its description (Task Manager's list of processes shows that one), without
/// what `known` says already. ASUS's DriverHub is the task "AsusDriverHub", the product "ASUS DriverHub"
/// and in Task Manager "ASUS-Driver-Update": the owner looked for the last one and found nothing (13900KS,
/// 2026-12-27). Left out: placeholders ("TODO: <產品名稱>"), Windows' own product name and names for the
/// maker's own use ("RazerAppEngineLauncher.exe", "WPBT_with_Universal_LAN_20231228_I226only…").
fn own_names(product: &str, description: &str, known: &[&str]) -> Vec<String> {
    let flat = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    // "Intel® Graphics Software" and "Intel(R) …" say what "Intel …" says
    let plain = |s: &str| ["(r)", "(tm)", "®", "™"].iter().fold(s.to_lowercase(), |s, m| s.replace(m, ""));
    let mut out: Vec<String> = vec![];
    for n in [product, description].map(str::trim) {
        let low = n.to_lowercase();
        let internal = low.starts_with("todo") || low.ends_with(".exe") || low.ends_with(".dll") || low.contains('_') || low.contains("windows® operating system") || low == "host process";
        if internal || !(3..=60).contains(&n.chars().count()) || known.iter().any(|k| plain(k).contains(&plain(n))) || out.iter().any(|o| flat(o) == flat(n)) {
            continue;
        }
        out.push(n.to_string());
    }
    out
}

/// A program file's path without the versions in its folders' names, which an update changes:
/// "…\Discord\app-1.0.9224\Discord.exe", "…\GoogleUpdater\160.0.8193.0\updater.exe",
/// "…\Corsair iCUE5 Software\cuepkg-2.24.6\cuepkg.exe".
fn program_key(path: &str) -> String {
    let number = |c: &str| {
        let c = c.strip_prefix('v').unwrap_or(c);
        c.contains('.') && c.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let plain = |c: &str| match c.rsplit_once('-') {
        Some((name, tail)) if number(tail) => name.to_string(),
        None if number(c) => String::new(),
        _ => c.to_string(),
    };
    path.to_lowercase().split('\\').map(plain).filter(|c| !c.is_empty()).collect::<Vec<_>>().join("\\")
}

/// The program file of a startup command. A task may name it with forward slashes, which Windows takes
/// as well: Corsair's "C:/Program Files/Corsair/…/cuepkg.exe" had no file, so iCUE's next update would
/// have shown its new task as something added.
pub(crate) fn program_file(cmd: &str) -> Option<String> {
    let slashes = matches!(cmd.trim().trim_start_matches('"').as_bytes(), [d, b':', b'/', ..] if d.is_ascii_alphabetic());
    if slashes { program_of(&cmd.replace('/', "\\")) } else { program_of(cmd) }
}

/// Programs with no company name in their version information get their valid Authenticode
/// signer instead, in one PowerShell run for all of them. On the 13900KS test PC: MSI Afterburner
/// (MICRO-STAR INTERNATIONAL CO., LTD.), ASUS's AsusUpdateCheck and Armoury Crate socket server,
/// NZXT CAM's service and SONiX's DDR lighting service. A script run by wscript and the like has
/// no `file` and stays without a publisher (the host's signature is Microsoft's).
/// In the same run go the files whose hint depends on who signed them (`SIGNED`). Returns the valid
/// signer of every file it asked for.
fn fill_signers(v: &mut [Item], hw: &Hardware) -> HashMap<String, String> {
    let nameless = |i: &Item| i.publisher.is_empty() || placeholder_company(&i.publisher);
    let mut signers = HashMap::new();
    let idx: Vec<usize> = v.iter().enumerate().filter(|(_, i)| (nameless(i) || signed_rule(i, hw).is_some()) && !i.missing && i.file.is_some()).map(|(k, _)| k).collect();
    if idx.is_empty() {
        return signers;
    }
    let paths: Vec<PathBuf> = idx.iter().filter_map(|&k| v[k].file.as_deref()).map(|f| PathBuf::from(util::expand_env(f))).collect();
    let sigs = crate::verify::authenticode_many(&paths);
    if sigs.len() != idx.len() {
        return signers;
    }
    for (k, s) in idx.into_iter().zip(sigs) {
        if s.state == crate::verify::SigState::Valid && !s.signer.is_empty() {
            signers.extend(v[k].file.clone().map(|f| (f, s.signer.clone())));
            if nameless(&v[k]) {
                v[k].publisher = s.signer;
            }
        }
    }
    signers
}

/// "The Chromium Authors": the company name in Chromium's source, which browsers and updaters built
/// on it often keep, so it names nobody. Quark (BD790i, 2026-12-19): quark.exe says "The Quark
/// Authors", its updater "The Chromium Authors", both signed by ALIBABA (CHINA) NETWORK TECHNOLOGY
/// CO.,LTD.; `fill_signers` shows that signer instead (the placeholder stays when there is none).
/// Also "Windows (R) Win 7 DDK provider", the company name in the Windows driver kit's template:
/// Microsoft's own GameInput services keep it (9800X3D, 2026-12-20: GameInputRedistService.exe and
/// XboxService.exe, both signed by Microsoft Corporation), and so do some makers' driver tools.
fn placeholder_company(c: &str) -> bool {
    let c = c.trim().to_ascii_lowercase();
    (c.starts_with("the ") && c.ends_with(" authors")) || (c.starts_with("windows (r) ") && c.ends_with(" ddk provider"))
}

/// Lower case, backslashes, no quotes or trailing separator.
fn norm_path(p: &str) -> String {
    p.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// An uninstall entry's install folder, for `program_for`.
struct Owner {
    /// as `norm_path` gives it
    dir: String,
    /// the entry's name; empty for an entry the programs list hides (it claims its files for nobody)
    name: String,
    /// another entry's folder lies inside it (a vendor folder such as "Program Files (x86)\Intel",
    /// or Steam's with its games): it claims only the files directly in it
    shared: bool,
}

/// Which installed program each item belongs to, from the uninstall entries' folders, so an item
/// named only by its registry value ("quark") or a vendor's updater says whose it is.
fn fill_programs(v: &mut [Item]) {
    if v.iter().all(|i| i.file.is_none()) {
        return;
    }
    let apps = crate::apps::installed_apps();
    let mut owners: Vec<Owner> = apps
        .iter()
        .filter(|a| !a.dir.is_empty() && !crate::apps::is_shared_dir(&a.dir) && !crate::apps::borrowed_dir(a))
        .map(|a| Owner { dir: norm_path(&a.dir), name: a.name.clone(), shared: false })
        .chain(crate::apps::hidden_install_dirs().iter().map(|d| Owner { dir: norm_path(d), name: String::new(), shared: false }))
        .collect();
    mark_shared(&mut owners);
    let local = util::env("LOCALAPPDATA");
    let roots: Vec<String> = [local.clone(), format!("{local}\\Programs"), util::env("APPDATA"), util::env("ProgramFiles"), util::env("ProgramFiles(x86)"), util::env("ProgramData")]
        .iter()
        .filter(|r| r.len() > 3 && !r.starts_with('\\'))
        .map(|r| norm_path(r))
        .collect();
    let mut msi: Option<Vec<Owner>> = None;
    for it in v.iter_mut() {
        if let Some(f) = it.file.as_deref() {
            let file = norm_path(&util::expand_env(f));
            it.program = program_for(&file, &owners, &roots).unwrap_or_default();
            if it.program.is_empty() {
                it.program = program_for(&file, msi.get_or_insert_with(|| msi_owners(&apps)), &[]).unwrap_or_default();
            }
        }
    }
}

/// Folders of machine-wide MSI products whose uninstall entry names none of its own, from their key
/// files (`trust::msi_exes`, which opens the cached package): OpenRGB 1.1.0's entry has only
/// "MsiExec.exe /X{…}", so its Startup-folder shortcut and its service (C:\Program Files\OpenRGB)
/// said nothing about whose they are (9800X3D, 2026-12-20). Looked up only when an item is left
/// without a program.
fn msi_owners(apps: &[crate::apps::InstalledApp]) -> Vec<Owner> {
    let mut out: Vec<Owner> = Vec::new();
    for a in apps.iter().filter(|a| a.scope == "machine" && (a.dir.is_empty() || crate::apps::is_shared_dir(&a.dir))) {
        for exe in crate::trust::msi_exes(&a.key_name) {
            let Some(d) = exe.parent().map(|d| d.to_string_lossy().to_string()) else { continue };
            if crate::apps::is_shared_dir(&d) {
                continue;
            }
            let dir = norm_path(&d);
            if !out.iter().any(|o| o.dir == dir) {
                out.push(Owner { dir, name: a.name.clone(), shared: false });
            }
        }
    }
    mark_shared(&mut out);
    out
}

fn mark_shared(owners: &mut [Owner]) {
    let dirs: Vec<String> = owners.iter().map(|o| o.dir.clone()).collect();
    for o in owners.iter_mut() {
        let inner = format!("{}\\", o.dir);
        o.shared = dirs.iter().any(|d| d.starts_with(&inner));
    }
}

/// The program whose folder holds `file` (the most specific folder; a shared folder only for files
/// directly in it; a hidden entry's folder for nobody); else, for a program's own helper in a
/// folder beside it, the one program whose (not shared) folder sits directly under one of `roots`
/// and whose folder name (5 characters or more) starts the name of the folder `file` sits in under
/// a root: Quark is %LOCALAPPDATA%\Programs\Quark and its updater %LOCALAPPDATA%\QuarkUpdater\….
/// All paths as `norm_path` gives them.
fn program_for(file: &str, owners: &[Owner], roots: &[String]) -> Option<String> {
    let holder = owners
        .iter()
        .filter(|o| file.strip_prefix(&format!("{}\\", o.dir)).is_some_and(|rest| !o.shared || !rest.contains('\\')))
        .max_by_key(|o| o.dir.len());
    if let Some(o) = holder {
        return (!o.name.is_empty()).then(|| o.name.clone());
    }
    // the part below the deepest root ("quarkupdater\…" below %LOCALAPPDATA%, "quark" below its Programs)
    let under = |p: &str| roots.iter().filter_map(|r| p.strip_prefix(&format!("{r}\\"))).min_by_key(|rest| rest.len()).map(str::to_string);
    let top = under(file)?.split('\\').next().filter(|t| !t.is_empty())?.to_string();
    let mut names: Vec<&String> = owners
        .iter()
        .filter(|o| !o.name.is_empty() && !o.shared)
        .filter(|o| under(&o.dir).is_some_and(|rest| !rest.contains('\\') && rest.chars().count() >= 5 && top.starts_with(&rest)))
        .map(|o| &o.name)
        .collect();
    names.sort();
    names.dedup();
    (names.len() == 1).then(|| names[0].clone())
}

/// Graphics-card tuning programs that start with Windows (enabled Run entries, Startup-folder
/// shortcuts and scheduled tasks, not services), by product name. Such a program can put a raised
/// power limit or clock offsets back after every restart. On the 13900KS test PC: MSI Afterburner's
/// logon task "\MSIAfterburner" (`MSIAfterburner.exe /s`), while GPU Tweak III and NVIDIA App
/// were installed but not started this way.
pub fn gpu_tuners() -> Vec<String> {
    let mut v = Vec::new();
    scan_run(&mut v);
    scan_folders(&mut v);
    scan_tasks(&mut v, &mut vec![]);
    let mut out: Vec<String> = vec![];
    for it in v.iter().filter(|i| i.enabled && !i.missing) {
        if let Some(n) = tuner_name(&format!("{} {}", it.name, it.command)) {
            if !out.iter().any(|x| x == n) {
                out.push(n.to_string());
            }
        }
    }
    out
}

/// A running program (exe name, lower case, without ".exe") that can drive a graphics card's fans
/// itself: while one runs, manual fan control is its doing. Exact names where a prefix would also
/// catch other programs (ASUS's board service is AsusFanControlService).
pub fn gpu_fan_tool(exe: &str) -> bool {
    const PREFIX: [&str; 11] = ["msiafterburner", "gputweak", "precisionx", "aorus", "thundermaster", "firestorm", "argusmonitor", "xtremetuner", "igamecenter", "expertool", "speedfan"];
    const EXACT: [&str; 3] = ["fancontrol", "nzxt cam", "tuneit"];
    PREFIX.iter().any(|p| exe.starts_with(p)) || EXACT.contains(&exe)
}

/// A fan tool's name for people: the product name for the tuning programs `tuner_name` knows, else
/// the exe name as it was given.
pub fn fan_tool_name(exe: &str) -> String {
    tuner_name(exe).map(str::to_string).unwrap_or_else(|| exe.to_string())
}

/// The tuning program a startup entry (name + command line) belongs to.
fn tuner_name(s: &str) -> Option<&'static str> {
    let s = s.to_lowercase();
    const TUNERS: [(&[&str], &str); 6] = [
        (&["msiafterburner", "msi afterburner"], "MSI Afterburner"),
        (&["gputweak", "gpu tweak"], "ASUS GPU Tweak"),
        (&["precisionx", "precision x1"], "EVGA Precision X1"),
        (&["aorusengine", "aorus engine"], "GIGABYTE AORUS Engine"),
        (&["thundermaster"], "ThunderMaster"),
        (&["zotac firestorm", "firestorm.exe"], "ZOTAC FireStorm"),
    ];
    TUNERS.iter().find(|(k, _)| k.iter().any(|w| s.contains(w))).map(|(_, n)| *n)
}

/// (id tag, hive, Run key, StartupApproved subkey, 32-bit view)
fn run_sources() -> [(&'static str, winreg::HKEY, &'static str, &'static str, bool); 3] {
    [
        ("HKCU", HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "Run", false),
        ("HKLM", HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", "Run", false),
        ("HKLM32", HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32", true),
    ]
}

fn hive_text(h: winreg::HKEY) -> &'static str {
    if h == HKEY_CURRENT_USER { "HKEY_CURRENT_USER" } else { "HKEY_LOCAL_MACHINE" }
}

/// Task Manager's switch: a missing value or an even first byte means on.
fn approved(hive: winreg::HKEY, sub: &str, name: &str) -> bool {
    RegKey::predef(hive)
        .open_subkey(format!(r"{APPROVED}\{sub}"))
        .and_then(|k| k.get_raw_value(name))
        .map(|v| v.bytes.first().is_none_or(|b| b & 1 == 0))
        .unwrap_or(true)
}

fn exists(p: &str, wow: bool) -> bool {
    !matches!(check_path(p, wow), PathState::Missing(_))
}

fn scan_run(out: &mut Vec<Item>) {
    for (tag, hive, key, sub, wow) in run_sources() {
        let Ok(k) = RegKey::predef(hive).open_subkey(key) else { continue };
        for (name, val) in util::key_values(&k) {
            if val.vtype != REG_SZ && val.vtype != REG_EXPAND_SZ {
                continue;
            }
            let cmd = val.to_string();
            // GOG Galaxy leaves its Run value there without a command when its own switch is turned
            // off (9800X3D + 4080 SUPER, 2026-12-23): Windows starts nothing for it
            if cmd.trim().is_empty() {
                continue;
            }
            let exe = program_file(&cmd);
            out.push(Item {
                id: format!("run:{tag}:{name}"),
                kind: "run".into(),
                name: name.clone(),
                publisher: exe.as_deref().map(company).unwrap_or_default(),
                missing: exe.as_deref().is_some_and(|e| !exists(e, wow)),
                file: exe.clone(),
                program: String::new(),
                crash: None,
                command: cmd,
                location: format!(r"{}\{key}", hive_text(hive)),
                enabled: approved(hive, sub, &name),
                needs_admin: hive != HKEY_CURRENT_USER,
                start: String::new(),
                running: false,
                hint: None,
                aka: vec![],
                exe: String::new(),
            });
        }
    }
}

fn startup_folders() -> [(&'static str, winreg::HKEY, String); 2] {
    [
        ("user", HKEY_CURRENT_USER, format!(r"{}\Microsoft\Windows\Start Menu\Programs\Startup", util::env("APPDATA"))),
        ("common", HKEY_LOCAL_MACHINE, format!(r"{}\Microsoft\Windows\Start Menu\Programs\Startup", util::env("ProgramData"))),
    ]
}

fn scan_folders(out: &mut Vec<Item>) {
    for (tag, hive, dir) in startup_folders() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if file.eq_ignore_ascii_case("desktop.ini") || !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let path = e.path();
            let target = if file.to_lowercase().ends_with(".lnk") { shortcut_target(&path) } else { Some(path.to_string_lossy().to_string()) };
            let name = Path::new(&file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(file.clone());
            out.push(Item {
                id: format!("folder:{tag}:{file}"),
                kind: "folder".into(),
                name,
                publisher: target.as_deref().map(company).unwrap_or_default(),
                missing: target.as_deref().is_some_and(|t| !exists(t, false)),
                file: target.clone(),
                program: String::new(),
                crash: None,
                command: target.unwrap_or_else(|| path.to_string_lossy().to_string()),
                location: path.to_string_lossy().to_string(),
                enabled: approved(hive, "StartupFolder", &file),
                needs_admin: tag == "common",
                start: String::new(),
                running: false,
                hint: None,
                aka: vec![],
                exe: String::new(),
            });
        }
    }
}

/// The program a .lnk file points at.
pub(crate) fn shortcut_target(lnk: &Path) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        let s = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
        (!s.is_empty()).then(|| util::expand_env(&s))
    }
}

// ------------------------------------------------------------------ scheduled tasks

pub(crate) fn task_service() -> Result<ITaskService, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        let v = VARIANT::default();
        s.Connect(&v, &v, &v, &v).map_err(|e| e.message())?;
        Ok(s)
    }
}

fn scan_tasks(out: &mut Vec<Item>, unread: &mut Vec<String>) {
    let root = match task_service().and_then(|s| unsafe { s.GetFolder(&BSTR::from("\\")) }.map_err(|e| e.message())) {
        Ok(r) => r,
        Err(e) => {
            util::log(&format!("scheduled tasks: {e}"));
            return unread.push(tr!("计划任务"));
        }
    };
    let sid = current_sid();
    let mut stack = vec![root];
    while let Some(f) = stack.pop() {
        unsafe {
            if let Ok(subs) = f.GetFolders(0) {
                for i in 1..=subs.Count().unwrap_or(0) {
                    if let Ok(sf) = subs.get_Item(&VARIANT::from(i)) {
                        // Windows' own tasks live under \Microsoft
                        if !sf.Path().map(|p| p.to_string().to_lowercase().starts_with("\\microsoft")).unwrap_or(true) {
                            stack.push(sf);
                        }
                    }
                }
            }
            let Ok(tasks) = f.GetTasks(TASK_ENUM_HIDDEN.0) else { continue };
            for i in 1..=tasks.Count().unwrap_or(0) {
                let Ok(t) = tasks.get_Item(&VARIANT::from(i)) else { continue };
                if let Some(it) = task_item(&t, &sid) {
                    out.push(it);
                }
            }
        }
    }
}

unsafe fn task_item(t: &IRegisteredTask, sid: &str) -> Option<Item> {
    unsafe {
        let def = t.Definition().ok()?;
        let trig = def.Triggers().ok()?;
        let mut n = 0;
        trig.Count(&mut n).ok()?;
        let at_start = (1..=n).any(|i| {
            trig.get_Item(i).is_ok_and(|tr| {
                let mut ty = TASK_TRIGGER_TYPE2::default();
                tr.Type(&mut ty).is_ok() && (ty == TASK_TRIGGER_LOGON || ty == TASK_TRIGGER_BOOT)
            })
        });
        if !at_start {
            return None;
        }
        let (mut exe, mut args) = (String::new(), String::new());
        if let Ok(acts) = def.Actions() {
            let mut an = 0;
            let _ = acts.Count(&mut an);
            for i in 1..=an {
                let Ok(a) = acts.get_Item(i) else { continue };
                let mut ty = TASK_ACTION_TYPE::default();
                if a.Type(&mut ty).is_ok() && ty == TASK_ACTION_EXEC {
                    if let Ok(x) = a.cast::<IExecAction>() {
                        let (mut p, mut g) = (BSTR::new(), BSTR::new());
                        let _ = x.Path(&mut p);
                        let _ = x.Arguments(&mut g);
                        exe = util::expand_env(p.to_string().trim().trim_matches('"'));
                        args = g.to_string();
                        break;
                    }
                }
            }
        }
        // who may change it: installers often register a task for the user that only admins can
        // modify (the user gets read access only)
        let sddl = t.GetSecurityDescriptor(4 /* DACL_SECURITY_INFORMATION */).map(|b| b.to_string()).unwrap_or_default();
        let path = t.Path().ok()?.to_string();
        let exe_path = if exe.contains(":\\") || exe.contains(":/") { program_file(&format!("\"{exe}\"")) } else { None };
        Some(Item {
            id: format!("task:{path}"),
            kind: "task".into(),
            name: t.Name().ok()?.to_string(),
            publisher: exe_path.as_deref().map(company).unwrap_or_default(),
            missing: exe_path.as_deref().is_some_and(|e| !exists(e, false)),
            file: exe_path.clone(),
            program: String::new(),
            crash: task_crash(t),
            command: if args.is_empty() { exe } else { format!("{exe} {args}") },
            location: path,
            enabled: t.Enabled().map(|b| b.as_bool()).unwrap_or(false),
            needs_admin: !user_can_write(&sddl, sid),
            start: String::new(),
            running: false,
            hint: None,
            aka: vec![],
            exe: String::new(),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Crash {
    /// tasks: the exit code of the crash (0xC0000005 …); services: none
    code: Option<u32>,
    /// services: how many times in the last 30 days; tasks: 1
    pub(crate) count: u32,
    /// local time: when the task last started, when the service last ended
    pub(crate) time: String,
}

/// Exit codes of a process that crashed: access violation, illegal instruction, stack overflow,
/// heap corruption, stack buffer overrun (/GS, also abort()), fail fast.
const CRASH_CODES: [u32; 6] = [0xC000_0005, 0xC000_001D, 0xC000_00FD, 0xC000_0374, 0xC000_0409, 0xC000_0602];

/// A task whose last run ended in a crash. MSI Afterburner's logon task on the 13900KS test PC
/// (2026-12-17): started 12-15 04:41, LastTaskResult 0xC0000005 (it crashed 12-16 00:03).
unsafe fn task_crash(t: &IRegisteredTask) -> Option<Crash> {
    let code = unsafe { t.LastTaskResult() }.ok()? as u32;
    if !CRASH_CODES.contains(&code) {
        return None;
    }
    let time = unsafe { t.LastRunTime() }.ok().and_then(ole_date).unwrap_or_default();
    Some(Crash { code: Some(code), count: 1, time })
}

/// An OLE automation date (days since 1899-12-30, local time) as "2026-12-15 04:41".
fn ole_date(d: f64) -> Option<String> {
    if d <= 0.0 {
        return None;
    }
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?;
    let t = base + chrono::Duration::milliseconds((d * 86_400_000.0).round() as i64);
    Some(t.format("%Y-%m-%d %H:%M").to_string())
}

/// Services Windows saw end unexpectedly (Service Control Manager 7031 / 7034) in the last 30 days,
/// by lowercase service key name: how many times, the newest local time.
fn service_crashes() -> Result<std::collections::HashMap<String, Crash>, String> {
    let q = "/q:*[System[Provider[@Name='Service Control Manager'] and (EventID=7031 or EventID=7034) and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
    util::events("System", q, 500).map(|xml| parse_service_crashes(&xml))
}

/// The events as wevtutil prints them (newest first). The service's key name is in the binary data
/// (UTF-16): param1 is its display name, in whatever language Windows logged it.
pub(crate) fn parse_service_crashes(xml: &str) -> std::collections::HashMap<String, Crash> {
    let mut m: std::collections::HashMap<String, Crash> = Default::default();
    for ev in xml.split("<Event ").skip(1) {
        let Some(hex) = ev.split("<Binary>").nth(1).and_then(|r| r.split("</Binary>").next()) else { continue };
        let bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect();
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
        let name = String::from_utf16_lossy(&units).trim().to_lowercase();
        if name.is_empty() {
            continue;
        }
        let time = ev
            .split("SystemTime='")
            .nth(1)
            .and_then(|r| r.split('\'').next())
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        m.entry(name).and_modify(|c| c.count += 1).or_insert(Crash { code: None, count: 1, time });
    }
    m
}

/// The SID of the user this process runs as ("S-1-5-21-…"), "" if it can't be read.
pub(crate) fn current_sid() -> String {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return String::new();
        }
        let mut len = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        let ok = len > 0 && GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len).is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return String::new();
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s).is_err() {
            return String::new();
        }
        let r = s.to_string().unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(s.0 as _)));
        r
    }
}

/// Whether an allow entry in the DACL (SDDL) lets this user (or every user) write. Admin entries
/// don't count: without elevation they don't apply.
pub(crate) fn user_can_write(sddl: &str, sid: &str) -> bool {
    let Some(dacl) = sddl.split("D:").nth(1) else { return false };
    dacl.split('(').skip(1).filter_map(|a| a.split(')').next()).any(|ace| {
        let f: Vec<&str> = ace.split(';').collect();
        if f.len() < 6 || f[0] != "A" {
            return false;
        }
        let who = f[5];
        if !(who == sid && !sid.is_empty()) && !["AU", "BU", "WD", "IU"].contains(&who) {
            return false;
        }
        let rights = f[2];
        if let Some(hex) = rights.strip_prefix("0x") {
            // FILE_WRITE_DATA, GENERIC_ALL, GENERIC_WRITE
            return u32::from_str_radix(hex, 16).is_ok_and(|m| m & (0x2 | 0x1000_0000 | 0x4000_0000) != 0);
        }
        rights.as_bytes().chunks(2).any(|c| matches!(c, b"FA" | b"FW" | b"GA" | b"GW"))
    })
}

// ------------------------------------------------------------------ services

const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";

fn scan_services(out: &mut Vec<Item>, unread: &mut Vec<String>) {
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SERVICES) else { return unread.push(tr!("后台服务")) };
    let journal = Journal::load();
    let crashes = service_crashes().unwrap_or_else(|_| {
        unread.push(tr!("服务崩溃记录"));
        Default::default()
    });
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.ok();
    for name in util::sub_keys(&root) {
        let Ok(k) = root.open_subkey(&name) else { continue };
        let start = start_type(&k);
        let enabled = matches!(start, "auto" | "delayed");
        if !enabled && !journal.services.contains_key(&name) {
            continue;
        }
        let Some((image, exe, publisher)) = third_party(&k) else { continue };
        out.push(Item {
            id: format!("svc:{name}"),
            kind: "service".into(),
            name: service_title(&name, &k),
            command: image,
            location: name.clone(),
            publisher,
            enabled,
            needs_admin: true,
            start: start.into(),
            running: scm.is_some_and(|m| service_running(m, &name)),
            missing: !exists(&exe, false),
            file: Some(exe),
            program: String::new(),
            // one stop alone happens when an installer ends the service during an update
            crash: crashes.get(&name.to_lowercase()).filter(|c| c.count >= 2).cloned(),
            hint: None,
            aka: vec![],
            exe: String::new(),
        });
    }
    if let Some(m) = scm {
        unsafe {
            let _ = CloseServiceHandle(m);
        }
    }
}

/// The command, program file and company of a service another maker installed. None for drivers,
/// per-user services, what svchost hosts, driver components (DriverStore) and Microsoft's own.
fn third_party(k: &RegKey) -> Option<(String, String, String)> {
    let ty: u32 = k.get_value("Type").unwrap_or(0);
    // own or shared process, not a per-user service template / instance, not a driver
    if ty & 0x30 == 0 || ty & 0x40 != 0 {
        return None;
    }
    let image: String = k.get_value("ImagePath").unwrap_or_default();
    let exe = program_file(&image)?;
    let low = exe.to_lowercase();
    if low.ends_with("\\svchost.exe") || low.contains("\\driverstore\\") {
        return None;
    }
    let publisher = company(&exe);
    (!publisher.to_lowercase().contains("microsoft")).then_some((image, exe, publisher))
}

/// `Item::start` of a service.
fn start_type(k: &RegKey) -> &'static str {
    match k.get_value::<u32, _>("Start").unwrap_or(0) {
        2 if k.get_value::<u32, _>("DelayedAutostart").unwrap_or(0) == 1 => "delayed",
        2 => "auto",
        3 => "manual",
        4 => "disabled",
        _ => "other",
    }
}

/// A service's display name, else its key's.
pub(crate) fn service_title(name: &str, k: &RegKey) -> String {
    let display: String = k.get_value("DisplayName").unwrap_or_default();
    let display = if display.starts_with('@') { indirect(&display).unwrap_or_default() } else { display };
    if display.is_empty() { name.to_string() } else { display }
}

/// Whether a service runs now (false when there is no such service).
pub fn service_is_running(name: &str) -> bool {
    let Ok(scm) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }) else { return false };
    let r = service_running(scm, name);
    let _ = unsafe { CloseServiceHandle(scm) };
    r
}

fn service_running(scm: SC_HANDLE, name: &str) -> bool {
    unsafe {
        let Ok(h) = OpenServiceW(scm, &HSTRING::from(name), SERVICE_QUERY_STATUS) else { return false };
        let mut st = SERVICE_STATUS::default();
        let ok = QueryServiceStatus(h, &mut st).is_ok() && st.dwCurrentState == SERVICE_RUNNING;
        let _ = CloseServiceHandle(h);
        ok
    }
}

/// Whether it is stopped for certain: Some(false) also for one the service manager doesn't know (yet).
/// None = Windows didn't say.
pub(crate) fn service_runs(name: &str) -> Option<bool> {
    service_status(name).map(|(state, _)| state != SERVICE_STOPPED.0)
}

/// A service's state and exit code as the service manager has them; one it doesn't know counts as stopped
/// without an error. None = Windows didn't say.
pub(crate) fn service_status(name: &str) -> Option<(u32, u32)> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.ok()?;
    let r = match unsafe { OpenServiceW(scm, &HSTRING::from(name), SERVICE_QUERY_STATUS) } {
        Ok(h) => {
            let mut st = SERVICE_STATUS::default();
            let q = unsafe { QueryServiceStatus(h, &mut st) };
            let _ = unsafe { CloseServiceHandle(h) };
            q.ok().map(|_| (st.dwCurrentState.0, st.dwWin32ExitCode))
        }
        Err(e) if e.code() == windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Some((SERVICE_STOPPED.0, 0)),
        Err(_) => None,
    };
    let _ = unsafe { CloseServiceHandle(scm) };
    r
}

/// "@C:\path\x.dll,-101" display names.
pub(crate) fn indirect(s: &str) -> Option<String> {
    let mut buf = [0u16; 512];
    unsafe { SHLoadIndirectString(&HSTRING::from(s), &mut buf, None) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]))
}

/// Who made a program: the CompanyName in its version information, or for a Microsoft Store
/// (MSIX) app, whose files often carry none, the publisher its package manifest names.
pub fn company(path: &str) -> String {
    let c = version_company(path);
    if c.is_empty() { package_publisher(&util::expand_env(path)) } else { c }
}

/// `PublisherDisplayName` from the AppxManifest.xml of the package folder under WindowsApps that
/// holds this file ("" elsewhere, or when the name is a resource reference).
fn package_publisher(path: &str) -> String {
    const DIR: &str = "\\windowsapps\\";
    let Some(i) = path.to_ascii_lowercase().find(DIR) else { return String::new() };
    let root = i + DIR.len();
    let Some(pkg) = path[root..].split('\\').next().filter(|p| !p.is_empty()) else { return String::new() };
    let Ok(xml) = std::fs::read_to_string(format!("{}{pkg}\\AppxManifest.xml", &path[..root])) else { return String::new() };
    manifest_publisher(&xml)
}

fn manifest_publisher(xml: &str) -> String {
    let Some((_, rest)) = xml.split_once("<PublisherDisplayName>") else { return String::new() };
    let Some((v, _)) = rest.split_once("</PublisherDisplayName>") else { return String::new() };
    let v = v.trim();
    if v.starts_with("ms-resource:") {
        return String::new();
    }
    v.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// CompanyName from the file's version information ("" when there is none).
fn version_company(path: &str) -> String {
    let s = util::version_string(&util::expand_env(path), "CompanyName");
    // placeholder text some vendors ship ("TODO: <公司名稱>")
    if s.starts_with("TODO") { String::new() } else { s }
}

// ------------------------------------------------------------------ hints

/// What hardware this PC has, as far as the hints need it. Empty lists mean "couldn't tell":
/// then no "unused" hint is given.
#[derive(Default, Debug)]
pub struct Hardware {
    /// disk models, lowercase
    pub disks: Vec<String>,
    /// display adapter vendors: nvidia | amd | intel | other
    pub gpus: Vec<String>,
    /// USB vendor IDs of connected devices (also Bluetooth devices that carry one), uppercase hex
    pub usb: HashSet<String>,
    /// PCI subsystem vendor IDs (who built the board or card), uppercase hex
    pub subsys: HashSet<String>,
    /// motherboard manufacturer, lowercase
    pub board: String,
    /// memory module manufacturer and part number, lowercase
    pub memory: Vec<String>,
    pub known: bool,
}

impl Hardware {
    pub fn detect() -> Hardware {
        let Ok(w) = system::wmi() else { return Hardware::default() };
        let col = |q: &str, f: &str| -> Vec<String> {
            system::wmi_rows(&w, q).iter().map(|r| system::var_str(r.get(f)).trim().to_lowercase()).collect()
        };
        let mut h = Hardware {
            disks: col("SELECT Model FROM Win32_DiskDrive", "Model"),
            gpus: system::gpus(&w).into_iter().map(|g| g.vendor).collect(),
            board: col("SELECT Manufacturer FROM Win32_BaseBoard", "Manufacturer").join(" "),
            memory: system::wmi_rows(&w, "SELECT Manufacturer, PartNumber FROM Win32_PhysicalMemory")
                .iter()
                .map(|r| format!("{} {}", system::var_str(r.get("Manufacturer")).trim(), system::var_str(r.get("PartNumber")).trim()).to_lowercase())
                .collect(),
            ..Default::default()
        };
        for id in col("SELECT PNPDeviceID FROM Win32_PnPEntity", "PNPDeviceID") {
            let up = id.to_uppercase();
            if let Some(v) = hex_after(&up, "VID_") {
                h.usb.insert(v);
            }
            // Bluetooth, classic and LE (2 = the number is a USB vendor ID)
            if let Some((2, v)) = crate::drivers::bluetooth_vid(&up) {
                h.usb.insert(v);
            }
            // PCI\VEN_10DE&DEV_2F04&SUBSYS_8A8A1043: the last 4 digits name who built the card
            if let Some(rest) = up.strip_prefix("PCI\\").and_then(|r| r.split("SUBSYS_").nth(1)) {
                let s: String = rest.chars().skip(4).take(4).collect();
                if s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit()) {
                    h.subsys.insert(s);
                }
            }
        }
        h.known = !h.disks.is_empty() && !h.gpus.is_empty() && !h.usb.is_empty();
        h
    }
}

/// The 4 hex digits after `key` ("VID_046D" -> "046D").
fn hex_after(s: &str, key: &str) -> Option<String> {
    let rest = &s[s.find(key)? + key.len()..];
    let v: String = rest.chars().take(4).collect();
    (v.len() == 4 && v.chars().all(|c| c.is_ascii_hexdigit())).then_some(v)
}

struct Rule {
    /// any of these in the lowercase command / location / name
    any: &'static [&'static str],
    /// but none of these
    not: &'static [&'static str],
    /// the hardware the tool is for is present
    has: fn(&Hardware) -> bool,
    text: &'static str,
}

fn disk_has(h: &Hardware, words: &[&str]) -> bool {
    h.disks.iter().any(|d| words.iter().any(|w| d.contains(w)))
}

const UNUSED: &[Rule] = &[
    Rule {
        any: &["\\samsung magician\\", "\\samsung data migration\\", "samsungmagician"],
        not: &[],
        has: |h| disk_has(h, &["samsung"]),
        text: tk!("这台电脑上没有三星（Samsung）的硬盘，Samsung Magician 用不上。"),
    },
    Rule {
        any: &["\\sandisk\\", "\\western digital\\", "wd dashboard", "\\wdc\\"],
        not: &[],
        has: |h| disk_has(h, &["wdc", "wd ", "wds", "wd_", "western digital", "sandisk"]),
        text: tk!("这台电脑上没有西部数据（WD）或闪迪（SanDisk）的硬盘，它们的 Dashboard 用不上。"),
    },
    Rule {
        any: &["storage executive", "\\crucial\\"],
        not: &[],
        has: |h| disk_has(h, &["crucial", "micron"]) || h.disks.iter().any(|d| d.starts_with("ct")),
        text: tk!("这台电脑上没有英睿达（Crucial）的硬盘，Crucial Storage Executive 用不上。"),
    },
    Rule {
        any: &["\\kingston\\", "kingston ssd manager"],
        not: &[],
        has: |h| disk_has(h, &["kingston"]),
        text: tk!("这台电脑上没有金士顿（Kingston）的硬盘，Kingston SSD Manager 用不上。"),
    },
    Rule {
        any: &["\\nvidia corporation\\"],
        not: &[],
        has: |h| h.gpus.iter().any(|g| g == "nvidia"),
        text: tk!("这台电脑上没有 NVIDIA 显卡，NVIDIA 的这个程序用不上。"),
    },
    Rule {
        any: &["\\amd\\cnext\\", "radeonsoftware", "amdrsserv", "\\amdow.exe"],
        not: &[],
        has: |h| h.gpus.iter().any(|g| g == "amd"),
        text: tk!("这台电脑上没有 AMD 显卡，AMD Software（Adrenalin）用不上。"),
    },
    Rule {
        any: &["intel graphics software", "intelgraphicssoftware", "intel graphics command center", "igfxem", "igfxtray"],
        not: &[],
        has: |h| h.gpus.iter().any(|g| g == "intel"),
        text: tk!("这台电脑上没有在用的 Intel 核显（可能在 BIOS 里关掉了），Intel 显卡控制程序用不上。"),
    },
    Rule {
        any: &["\\asus\\", "\\asustek\\", "\\lightingservice\\", "\\rog live service\\", "armourycrate", "asusupdatecheck"],
        not: &[],
        has: |h| h.board.contains("asus") || h.usb.contains("0B05") || h.subsys.contains("1043"),
        text: tk!("这台电脑上没有找到华硕（ASUS）的主板或设备，华硕的这个程序用不上。"),
    },
    Rule {
        any: &["\\msi\\", "mystic light", "msi center", "dragon center"],
        not: &["afterburner", "kombustor"],
        has: |h| h.board.contains("micro-star") || h.board.contains("msi") || h.usb.contains("1462") || h.usb.contains("0DB0") || h.subsys.contains("1462"),
        text: tk!("这台电脑上没有找到微星（MSI）的主板或设备，微星的这个程序用不上。"),
    },
    Rule {
        any: &["\\gigabyte\\", "\\aorus\\", "rgbfusion"],
        not: &[],
        has: |h| h.board.contains("gigabyte") || h.subsys.contains("1458") || h.usb.contains("1044"),
        text: tk!("这台电脑上没有找到技嘉（GIGABYTE）的主板或设备，技嘉的这个程序用不上。"),
    },
    Rule {
        any: &["\\corsair\\"],
        not: &[],
        has: |h| h.usb.contains("1B1C") || h.memory.iter().any(|m| m.contains("corsair") || m.split_whitespace().any(|w| w.starts_with("cmk") || w.starts_with("cmw") || w.starts_with("cmh") || w.starts_with("cmt") || w.starts_with("cmp"))),
        text: tk!("这台电脑上没有找到海盗船（Corsair）的设备，iCUE 用不上。"),
    },
    Rule {
        any: &["\\lghub\\", "\\logitech\\", "\\logi\\", "logioptionsplus"],
        not: &[],
        has: |h| h.usb.contains("046D"),
        text: tk!("这台电脑上没有找到罗技（Logitech）的设备，罗技的这个程序用不上。"),
    },
];

/// Rules for which a folder's name isn't enough: they hold only for a program with a valid signature
/// of this maker, as (hint level, certificate name, rule). Any program may lie in a folder called
/// "Razer", and Razer's own hold others' files too (Microsoft's createdump.exe in GMS3, 7800X3D,
/// 2026-12-25). An unsigned file, or one whose signature couldn't be read, gets no hint.
const SIGNED: &[(&str, &str, Rule)] = &[
    (
        "unused",
        RAZER,
        Rule {
            // the Haptic Service ("Wyvrn, a Razer company.", "Interhaptics Sensa Mixer") is for the haptics
            // in Razer's own headsets, cushions and controllers: the only device provider in its folder is
            // Interhaptics.RazerProvider.dll (7800X3D, 2026-12-25)
            any: &["\\razer\\", "\\interhaptics\\hapticservice\\"],
            not: &["cortex"],
            has: |h| h.usb.contains("1532"),
            text: tk!("这台电脑上没有找到雷蛇（Razer）的设备，雷蛇的这个程序用不上。"),
        },
    ),
    // Made for hardware that isn't here, but other makers' hardware can use it as well, which RigWise
    // can't tell: "optional" with an “if”, never "unused", which the page counts and switches off in one
    // go. Four services (RzSDKService, RzSDKServer, RzChromaStreamServer, RzDiagnosticService); Razer
    // names partners whose lights follow Chroma: Philips Hue, Nanoleaf, Govee … (razer.com/chroma), Lian
    // Li, MSI … (wyvrn.com/chromargb)
    (
        "optional",
        RAZER,
        Rule {
            any: &["\\razer chroma sdk\\"],
            not: &[],
            has: |h| h.usb.contains("1532"),
            text: tk!("这台电脑上没有找到雷蛇（Razer）的设备。Chroma SDK 让游戏和软件控制雷蛇设备的灯光，有些别家的灯和设备（比如飞利浦 Hue）也能通过它跟着变。没有用雷蛇 Chroma 让别家的灯光跟着变的话，可以关掉。"),
        },
    ),
];

/// The certificate name on Razer's programs (31 files on the 7800X3D, 2026-12-25), Interhaptics' Haptic
/// Service included.
const RAZER: &str = "Razer USA Ltd.";

impl Rule {
    fn fits(&self, hay: &str) -> bool {
        self.any.iter().any(|w| hay.contains(w)) && !self.not.iter().any(|w| hay.contains(w))
    }
}

/// What the rules look for their words in.
fn hay(it: &Item) -> String {
    format!("{} | {} | {}", it.command, it.location, it.name).to_lowercase()
}

/// The rule of `SIGNED` an item comes under on this PC, if its program turns out to be that maker's.
fn signed_rule(it: &Item, hw: &Hardware) -> Option<&'static (&'static str, &'static str, Rule)> {
    let hay = hay(it);
    SIGNED.iter().find(|(_, _, r)| hw.known && r.fits(&hay) && !(r.has)(hw))
}

const KEEP: &[(&[&str], &str)] = &[
    (&["securityhealth"], tk!("Windows 安全中心的图标和提醒，建议保留。")),
    (
        &["remoting_host", "\\teamviewer", "anydesk", "rustdesk", "\\parsec\\", "parsecd", "\\sunshine\\", "todesk", "sunloginclient", "\\oray\\"],
        tk!("远程控制软件：关掉后就不能从别的设备远程连进这台电脑了。"),
    ),
    (&["rtkaudu", "nahimic", "\\realtek\\audio"], tk!("声卡驱动附带的程序：关掉后声卡设置、插孔检测或音效可能不工作。")),
    (&["syntp", "etdctrl", "\\synaptics\\", "\\elantech\\"], tk!("触控板驱动附带的程序：关掉后触控板手势和设置可能不工作。")),
    // MediaTek, Realtek and Intel Bluetooth driver services
    (&["mtkbtsvc", "rtkbtmanserv", "ibtsiva"], tk!("蓝牙驱动附带的服务：关掉后蓝牙耳机、手柄等可能连不上或断断续续。")),
    // Google Updater (Chrome …), Mozilla Maintenance Service, Edge's updater
    (&["\\google\\googleupdater\\", "googleupdate.exe", "\\mozilla maintenance service\\", "\\microsoft\\edgeupdate\\"], tk!("浏览器（Chrome、Firefox 等）的自动更新服务：关掉后安全更新可能会晚到。")),
];

/// What a program is for, only where that is certain: "optional" = nothing the user works with depends on it,
/// "keep" = something does. Asked last, after missing hardware, a missing file and a crash; the hint of a
/// crashed item to keep says both.
const ROLES: &[(&str, &[&str], &str)] = &[
    // StartAUEP (AUEPMaster.exe), the "AMD User Experience Program Data Uploader" service (AUEPDU.exe)
    // and the logon task AMDInstallUEP (AMDInstallUEP.exe, "AMD Install User Experience Program",
    // which Adrenalin 26.12.1 put on the 9800X3D, 2026-12-20)
    ("optional", &["auepmaster.exe", "auepdu.exe", "amdinstalluep.exe", "amd user experience program"],tk!("AMD 用户体验计划：把使用情况统计发给 AMD。关掉不影响显卡驱动和 AMD Software。")),
    // ADU.exe, the task \ASUS\AsusDriverHub (1.0.7.1 on the 13900KS, 2026-12-27); what it is for: asus.com's FAQ 1053934
    ("optional", &["\\asusdriverhub\\"], tk!("华硕的驱动更新工具（ASUS DriverHub）：认出华硕的主板和设备，给它们找新驱动。关掉后它不再一开机就在后台运行，要用时手动打开就行。机灵查驱动不靠它。")),
    // puts AsusUpdateCheck.exe into System32 through the BIOS table WPBT, which its file description names
    // (13900KS); that the BIOS's Armoury Crate option brings it back: techpowerup.com/248827, ASUS's own forum
    ("optional", &["asusupdatecheck"], tk!("华硕主板的 BIOS 放进 Windows 的小程序，用来推荐安装华硕的软件（Armoury Crate）。关掉不影响硬件和已经装好的软件；BIOS 里下载 Armoury Crate 的选项开着时，它可能会自己回来。")),
    // msedge.exe --no-startup-window --win-session-start (13900KS, 2026-12-27)
    ("optional", &["microsoftedgeautolaunch_"], tk!("Edge 浏览器：登录 Windows 后先在后台启动，不开窗口，这样打开时快一些。关掉后 Edge 照常能用。")),
    // what the tasks ASUSUpdateTaskMachine… and the service "asus" say of themselves in Windows
    ("keep", &["\\asus\\update\\asusupdate.exe"], tk!("华硕软件的自动更新程序（ASUS Update）：关掉后华硕的软件不会自动更新，安全更新也会晚到。")),
    // the board's own fan control (Q-Fan in the BIOS) turns the fans; after the service crashed on the
    // 13900KS (2026-12-24 00:37) it stayed off and the PC ran on for more than 4 hours
    ("keep", &["\\asus\\asusfancontrolservice\\"], tk!("华硕主板的风扇控制服务，Armoury Crate 用它在 Windows 里调风扇。关掉后风扇仍由主板控制，照样会转，但在 Armoury Crate 里调过的风扇设置可能不起作用。")),
    // the services `armoury.rs` watches, and the tasks in Armoury Crate's own folder
    (
        "keep",
        &["\\asus\\armourydevice\\", "\\asus\\armoury crate service\\", "\\asus\\rog live service\\", "\\lightingservice\\", "\\asus\\axsp\\", "\\asus\\asuscertservice\\"],
        tk!("华硕 Armoury Crate 的一部分（灯光、风扇、外设等）：在用 Armoury Crate 就留着，关掉后这些功能可能不工作。"),
    ),
];

/// `signer`: who validly signed the item's program file, "" when that isn't known (only `SIGNED` asks).
fn hint_for(it: &Item, hw: &Hardware, signer: &str) -> Option<Hint> {
    let hay = hay(it);
    if let Some((_, text)) = KEEP.iter().find(|(any, _)| any.iter().any(|w| hay.contains(w))) {
        return Some(Hint { level: "keep".into(), text: crate::i18n::t(text) });
    }
    if it.missing {
        return Some(Hint { level: "gone".into(), text: tr!("程序文件已经不在了，这一项开机时不会运行。") });
    }
    let role = ROLES.iter().find(|(_, any, _)| any.iter().any(|w| hay.contains(w)));
    let unused = UNUSED.iter().find(|r| hw.known && r.fits(&hay)).filter(|r| !(r.has)(hw));
    if let Some(c) = &it.crash {
        // never "turn it off if you don't need it" for something this PC uses
        if let Some((_, _, role)) = role.filter(|(level, _, _)| *level == "keep" && unused.is_none()) {
            let role = crate::i18n::t(role);
            let text = match c.code {
                Some(code) => tr!("{role}上次 {time} 启动后程序崩溃退出了（错误代码 {code}），现在多半没在运行。可以更新或重新安装它。", role, time = c.time, code = format!("0x{code:08X}")),
                None => tr!("{role}最近 30 天 Windows 记录到它意外停止了 {n} 次，最近一次 {time}。经常这样的话，更新或重新安装它。", role, n = c.count, time = c.time),
            };
            return Some(Hint { level: "keep".into(), text });
        }
        let text = match c.code {
            Some(code) => tr!("上次 {time} 启动后程序崩溃退出了（错误代码 {code}），现在多半没在运行。可以更新或重新安装它；用不上的话可以关掉。", time = c.time, code = format!("0x{code:08X}")),
            None => tr!("最近 30 天 Windows 记录到它意外停止了 {n} 次，最近一次 {time}。经常这样的话，更新或重新安装它；用不上的话可以关掉。", n = c.count, time = c.time),
        };
        return Some(Hint { level: "crash".into(), text });
    }
    if hw.known {
        if let Some(r) = unused {
            return Some(Hint { level: "unused".into(), text: crate::i18n::t(r.text) });
        }
        if let Some((level, _, r)) = signed_rule(it, hw).filter(|(_, by, _)| *by == signer) {
            return Some(Hint { level: (*level).into(), text: crate::i18n::t(r.text) });
        }
    }
    if let Some((level, _, text)) = role {
        return Some(Hint { level: (*level).into(), text: crate::i18n::t(text) });
    }
    None
}

// ------------------------------------------------------------------ changing

/// Previous start types of the services RigWise set to Manual, for turning them back on.
#[derive(Serialize, Deserialize, Default)]
struct Journal {
    services: BTreeMap<String, String>,
}

impl Journal {
    fn path() -> std::path::PathBuf {
        util::data_dir().join("startup-changes.json")
    }
    fn load() -> Journal {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn save(&self) -> Result<(), String> {
        let s = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // the previous start types live only here: a freeze must not leave the file zero-filled
        util::write_atomic(&Self::path(), s).map_err(|e| e.to_string())
    }
}

/// Items of the last scan the changes refer to (unknown ids are dropped).
fn lookup(changes: &[Change]) -> Vec<(Change, Item)> {
    let last = LAST.lock().map(|l| l.clone()).unwrap_or_default();
    changes.iter().filter_map(|c| last.iter().find(|i| i.id == c.id).map(|i| (c.clone(), i.clone()))).collect()
}

pub fn needs_admin(changes: &[Change]) -> bool {
    lookup(changes).iter().any(|(_, i)| i.needs_admin)
}

pub fn restore_point_due() -> bool {
    !RESTORE_POINT_DONE.load(Ordering::Relaxed)
}

pub fn restore_point_done() {
    RESTORE_POINT_DONE.store(true, Ordering::Relaxed);
}

pub fn apply(changes: &[Change], rep: &Reporter) -> Vec<ChangeResult> {
    let mut out = vec![];
    for (c, it) in lookup(changes) {
        rep.send(&it.id, "run", &if c.enable { tr!("正在打开…") } else { tr!("正在关闭…") });
        let r = match it.kind.as_str() {
            "run" | "folder" => set_approved(&it, c.enable),
            "task" => set_task(it.id.trim_start_matches("task:"), c.enable),
            "service" => set_service(&it.location, c.enable),
            "store" => crate::storestart::set(&it.id, c.enable),
            _ => Err(tr!("内部错误")),
        };
        let (ok, message) = match r {
            Ok(()) => (true, if c.enable { tr!("已打开，下次开机自动运行") } else { tr!("已关闭，下次开机不再自动运行") }),
            Err(e) => (false, e),
        };
        util::log(&if ok {
            if c.enable { tr!("开机启动：已打开 {name}（{where}）", name = it.name, where = it.location) } else { tr!("开机启动：已关闭 {name}（{where}）", name = it.name, where = it.location) }
        } else {
            tr!("开机启动：更改 {name} 失败：{e}", name = it.name, e = message)
        });
        rep.send(&it.id, if ok { "done" } else { "error" }, &message);
        out.push(ChangeResult { id: it.id.clone(), name: it.name.clone(), ok, message });
    }
    out
}

/// The 12-byte StartupApproved value: 2 = on; 3 + the time it was switched off = off.
fn approved_bytes(enable: bool) -> Vec<u8> {
    let mut b = vec![0u8; 12];
    if enable {
        b[0] = 2;
    } else {
        b[0] = 3;
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let ft = t.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
        b[4..].copy_from_slice(&ft.to_le_bytes());
    }
    b
}

fn set_approved(it: &Item, enable: bool) -> Result<(), String> {
    let mut parts = it.id.splitn(3, ':');
    let (kind, tag, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (hive, sub) = match (kind, tag) {
        ("run", "HKCU") => (HKEY_CURRENT_USER, "Run"),
        ("run", "HKLM") => (HKEY_LOCAL_MACHINE, "Run"),
        ("run", "HKLM32") => (HKEY_LOCAL_MACHINE, "Run32"),
        ("folder", "user") => (HKEY_CURRENT_USER, "StartupFolder"),
        ("folder", "common") => (HKEY_LOCAL_MACHINE, "StartupFolder"),
        _ => return Err(tr!("内部错误")),
    };
    let (k, _) = RegKey::predef(hive).create_subkey(format!(r"{APPROVED}\{sub}")).map_err(|e| e.to_string())?;
    k.set_raw_value(name, &winreg::RegValue { bytes: approved_bytes(enable).into(), vtype: REG_BINARY }).map_err(|e| e.to_string())
}

fn set_task(path: &str, enable: bool) -> Result<(), String> {
    let svc = task_service()?;
    let r = unsafe {
        svc.GetFolder(&BSTR::from("\\"))
            .and_then(|root| root.GetTask(&BSTR::from(path)))
            .and_then(|t| t.SetEnabled(if enable { VARIANT_TRUE } else { VARIANT_FALSE }))
    };
    // without elevation Windows answers "access denied" or "not supported"
    r.map_err(|e| if util::is_admin() { e.message() } else { tr!("需要管理员权限") })
}

fn set_service(name: &str, enable: bool) -> Result<(), String> {
    let mut j = Journal::load();
    let before = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"{SERVICES}\{name}")).map_err(|e| e.to_string())?;
    let delayed_now = before.get_value::<u32, _>("DelayedAutostart").unwrap_or(0) == 1;
    let start_now: u32 = before.get_value("Start").unwrap_or(0);
    // it doesn't start with Windows (any more): the page's list was older. "Manual" would let a service
    // that somebody has disabled since then start again (7950X3D, 2026-12-25)
    if !enable && start_now >= 3 {
        return Ok(());
    }
    // the start type to go back to is written down before the service changes: when it can't be
    // saved, nothing is changed (0.8.18 review: a failed save after the change lost it for good)
    let journaled = !enable && start_now == 2 && !j.services.contains_key(name);
    if !enable && start_now == 2 {
        j.services.insert(name.to_string(), if delayed_now { "delayed" } else { "auto" }.into());
        j.save().map_err(|e| tr!("没法记下这个服务原来的启动方式（{e}），没有改动", e))?;
    }
    // a closure, so an early error still reaches the journal's rollback below
    let changed = (|| -> Result<(), String> { unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| e.message())?;
        let h = match OpenServiceW(scm, &HSTRING::from(name), SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseServiceHandle(scm);
                return Err(e.message());
            }
        };
        let start = if enable { SERVICE_AUTO_START } else { SERVICE_DEMAND_START };
        let mut r = ChangeServiceConfigW(
            h,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .map_err(|e| e.message());
        if r.is_ok() && enable {
            let delayed = j.services.get(name).is_some_and(|s| s == "delayed");
            let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delayed.into() };
            r = ChangeServiceConfig2W(h, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&info as *const _ as *const _)).map_err(|e| e.message());
        }
        let _ = CloseServiceHandle(h);
        let _ = CloseServiceHandle(scm);
        r
    } })();
    if let Err(e) = changed {
        if journaled {
            // the service still starts as before: no note to go back to
            j.services.remove(name);
            let _ = j.save();
        }
        return Err(e);
    }
    if enable && j.services.remove(name).is_some() {
        // a note left behind only means the next "on" restores the same start type again
        let _ = j.save();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a signature, as for every rule but those of `SIGNED`.
    fn hint_for(it: &Item, hw: &Hardware) -> Option<Hint> {
        super::hint_for(it, hw, "")
    }

    /// Elevated: a service of its own that never runs. Turning off one that is manual or disabled
    /// already leaves it as it is.
    #[test]
    #[ignore]
    fn live_off_never_raises_the_start_type() {
        const NAME: &str = "RigWiseTestStartup";
        let sc = |args: &[&str]| crate::util::run("sc.exe", args, std::time::Duration::from_secs(20)).is_ok_and(|o| o.ok());
        let start = || RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"{SERVICES}\{NAME}")).and_then(|k| k.get_value::<u32, _>("Start")).ok();
        assert!(sc(&["create", NAME, "binPath=", r"C:\Windows\System32\RigWiseNoSuchFile.exe", "start=", "disabled"]));
        let disabled = (set_service(NAME, false), start());
        sc(&["config", NAME, "start=", "demand"]);
        let manual = (set_service(NAME, false), start());
        assert!(sc(&["delete", NAME]));
        assert_eq!((disabled, manual), ((Ok(()), Some(4)), (Ok(()), Some(3))));
    }

    /// Drivers answer as services do, and a name Windows doesn't know isn't running.
    #[test]
    fn a_service_runs_or_not() {
        assert_eq!(["RpcSs", "Tcpip", "RigWiseNoSuchService"].map(service_runs), [Some(true), Some(true), Some(false)]);
    }

    #[test]
    fn chromium_placeholder_names_nobody() {
        assert!(placeholder_company("The Chromium Authors"));
        assert!(placeholder_company("The Quark Authors"));
        assert!(!placeholder_company("Google LLC"));
        assert!(!placeholder_company("Authors Inc."));
    }

    #[test]
    fn what_an_update_switched_on() {
        let item = |id: &str, file: &str, enabled: bool| Item {
            id: id.into(), kind: "run".into(), name: id.rsplit([':', '\\']).next().unwrap().into(), command: file.into(), location: String::new(), publisher: String::new(), program: String::new(),
            file: Some(file.into()), crash: None, enabled, needs_admin: false, start: String::new(), running: false, missing: false, hint: None, aka: vec![], exe: String::new(),
        };
        let scan = |v: &[Item]| Scan { items: v.to_vec(), unread: vec![] };
        let on = |b: &[Item], a: &[Item]| switched_on(&scan(b), &scan(a)).into_iter().map(|s| (s.name, s.again)).collect::<Vec<_>>();
        let magician = r"C:\Program Files\Samsung\Samsung Magician\SamsungMagician.exe";
        // off for years, on again
        let off = item(r"task:\SamsungMagician", magician, false);
        let back = item(r"task:\SamsungMagician", magician, true);
        assert_eq!(on(&[off.clone()], &[back.clone()]), [("SamsungMagician".to_string(), true)]);
        // still off, or on before and after: nothing to say
        assert!(on(&[off.clone()], &[off.clone()]).is_empty());
        assert!(on(&[back.clone()], &[back.clone()]).is_empty());
        // a new one
        assert_eq!(on(&[], &[item("run:HKCU:HWiNFO", r"C:\Program Files\HWiNFO64\HWiNFO64.EXE", true)]), [("HWiNFO".to_string(), false)]);
        // TRCC: the Run value became a task, it started with Windows before as well
        let trcc = r"C:\Program Files (x86)\TRCC\TRCC.exe";
        assert!(on(&[item("run:HKLM32:TRCC", trcc, true)], &[item(r"task:\TRCC", trcc, true)]).is_empty());
        // switched off, back under another entry: that is what the user had switched off
        assert_eq!(on(&[item("run:HKLM32:TRCC", trcc, false)], &[item(r"task:\TRCC", trcc, true)]), [("TRCC".to_string(), true)]);
        // the version folder changed with the update
        assert!(on(
            &[item(r"task:\GoogleUpdater159", r"C:\Program Files (x86)\Google\GoogleUpdater\159.0.8154.0\updater.exe", true)],
            &[item(r"task:\GoogleUpdater160", r"C:\Program Files (x86)\Google\GoogleUpdater\160.0.8193.0\updater.exe", true)]
        ).is_empty());
        // two programs that both start through a file of the same name aren't one
        assert_eq!(on(&[item("run:HKCU:Slack", r"C:\Users\u\AppData\Local\slack\Update.exe", true)], &[item("run:HKCU:Discord", r"C:\Users\u\AppData\Local\Discord\Update.exe", true)]), [("Discord".to_string(), false)]);
        // two items of cmd.exe aren't one program either; the same command under another name is
        let cmd = |id: &str, args: &str| Item { command: format!(r"C:\Windows\System32\cmd.exe /c {args}"), ..item(id, r"C:\Windows\System32\cmd.exe", true) };
        assert_eq!(on(&[cmd(r"task:\Tool", r"C:\Tool\a.bat")], &[cmd(r"task:\New", r"C:\New\b.bat")]), [("New".to_string(), false)]);
        assert!(on(&[cmd(r"task:\Tool 1", r"C:\Tool\a.bat")], &[cmd(r"task:\Tool 2", r"C:\Tool\A.bat")]).is_empty());
        // the tasks couldn't be read before the update: none of them is new, a Run entry still is
        let now = scan(&[Item { kind: "task".into(), ..back.clone() }, item("run:HKCU:HWiNFO", r"C:\Program Files\HWiNFO64\HWiNFO64.EXE", true)]);
        assert_eq!(switched_on(&Scan { items: vec![], unread: vec!["tasks".into()] }, &now).into_iter().map(|s| s.name).collect::<Vec<_>>(), ["HWiNFO"]);
        assert_eq!(switched_on(&Scan::default(), &now).len(), 2);
        // its program file is gone: it starts nothing
        let mut dead = back;
        dead.missing = true;
        assert!(on(&[off], &[dead]).is_empty());
        assert_eq!(program_key(r"C:\Users\U\AppData\Local\Discord\app-1.0.9274\Discord.exe"), r"c:\users\u\appdata\local\discord\app\discord.exe");
        // iCUE's package tool: a task with a new name and a new version folder at every update
        let cue = |v: &str| program_file(&format!("C:/Program Files/Corsair/Corsair iCUE5 Software/cuepkg-{v}/cuepkg.exe --installdir \"C:/Program Files/Corsair\" --scheduled-start")).unwrap();
        assert_eq!(cue("2.24.6"), r"C:\Program Files\Corsair\Corsair iCUE5 Software\cuepkg-2.24.6\cuepkg.exe");
        assert!(on(&[item(r"task:\cuepkg-e2da", &cue("2.24.6"), true)], &[item(r"task:\cuepkg-77ab", &cue("2.25.0"), true)]).is_empty());
        assert_eq!(program_file(r#""C:\Program Files\A\a.exe" /background"#).as_deref(), Some(r"C:\Program Files\A\a.exe"));
        assert_eq!(program_file(r#""C:/Program Files/A/a.exe""#).as_deref(), Some(r"C:\Program Files\A\a.exe"));
        // an argument with slashes isn't the program's name
        assert_eq!(program_file(r#""C:\Program Files\A\a.exe" /url:https://x.y/z"#).as_deref(), Some(r"C:\Program Files\A\a.exe"));
    }

    /// CCleaner 7's uninstaller on the 7800X3D, with made-up services: disabled ones of other programs
    /// came back as automatic (named with what starts with Windows) or manual (named apart).
    #[test]
    fn what_an_uninstall_switched_on() {
        let svc = |name: &str, start: &str| Item {
            id: format!("svc:{name}"), kind: "service".into(), name: format!("{name} Service"), enabled: matches!(start, "auto" | "delayed"), start: start.into(),
            file: Some(format!(r"C:\Program Files\{name}\{name}.exe")), ..item(&format!(r"C:\Program Files\{name}\{name}.exe"), name)
        };
        let scan = |v: Vec<Item>| Scan { items: v, unread: vec![] };
        let names = |v: Vec<Switched>| v.into_iter().map(|s| (s.name, s.again)).collect::<Vec<_>>();
        let before = scan(vec![svc("Vpn", "disabled"), svc("Sync", "disabled"), svc("Print", "disabled"), svc("Backup", "manual"), svc("Chat", "auto"), svc("Tool", "manual"), svc("Off", "disabled")]);
        let mut gone = svc("Gone", "auto");
        gone.missing = true;
        let after = scan(vec![svc("Vpn", "auto"), svc("Sync", "delayed"), svc("Print", "manual"), svc("Backup", "auto"), svc("Chat", "delayed"), svc("Tool", "manual"), svc("Off", "disabled"), svc("New", "auto"), svc("Idle", "manual"), gone]);
        let on = |n: &str, again: bool| (format!("{n} Service"), again);
        assert_eq!(names(switched_on(&before, &after)), [on("Vpn", true), on("Sync", true), on("Backup", true), on("New", false)]);
        // manual before, or not there before: nobody had switched that one off
        assert_eq!(startable(&before, &after), ["Print Service"]);
        // the other way round (switched off meanwhile) and no change say nothing
        assert!(switched_on(&after, &before).is_empty());
        assert!(startable(&after, &before).is_empty() && startable(&before, &before).is_empty());
        // Windows didn't give the services before: none is new or was disabled then
        let unread = Scan { items: vec![], unread: vec!["services".into()] };
        assert!(switched_on(&unread, &after).is_empty() && startable(&unread, &after).is_empty());
        // the tasks weren't read, the services were: one of those is still known to have been off
        let half = Scan { items: before.items.clone(), unread: vec!["tasks".into()] };
        assert_eq!(names(switched_on(&half, &after)), [on("Vpn", true), on("Sync", true), on("Backup", true)]);
        // a disabled service whose file is gone can't be started by anybody
        let mut dead = svc("Print", "manual");
        dead.missing = true;
        assert!(startable(&before, &scan(vec![dead])).is_empty());
    }

    /// Read-only: what an uninstall's before/after comparison reads on this PC, and how long it takes.
    #[test]
    #[ignore]
    fn live_snapshot_all() {
        let t = std::time::Instant::now();
        let v = snapshot_all();
        println!("{} items in {:?}, not read: {:?}", v.items.len(), t.elapsed(), v.unread);
        for i in v.items.iter().filter(|i| i.kind == "service") {
            println!("{:8} | {} | {} | {:?}{}", i.start, i.id, i.name, i.file, if i.missing { " (missing)" } else { "" });
        }
        let again = snapshot_after(&v, snapshot_all);
        assert!(switched_on(&v, &again).is_empty() && startable(&v, &again).is_empty());
        // every service the startup page lists is among them
        let listed: Vec<String> = scan().items.into_iter().filter(|i| i.kind == "service" && !v.items.iter().any(|s| s.id == i.id)).map(|i| i.id).collect();
        assert!(listed.is_empty(), "{listed:?}");
    }

    /// Read-only: what an update's before/after comparison reads on this PC, and how long it takes.
    #[test]
    #[ignore]
    fn live_snapshot() {
        let t = std::time::Instant::now();
        let v = snapshot();
        println!("{} items in {:?}, {} of them on, not read: {:?}", v.items.len(), t.elapsed(), v.items.iter().filter(|i| i.enabled).count(), v.unread);
        for i in &v.items {
            println!("{} | {} | {:?}{}", if i.enabled { "on " } else { "off" }, i.id, i.file, if i.missing { " (missing)" } else { "" });
        }
        assert!(switched_on(&v, &snapshot()).is_empty());
    }

    #[test]
    fn startup_items_find_their_program() {
        let roots: Vec<String> = [r"C:\Users\u\AppData\Local", r"C:\Users\u\AppData\Local\Programs", r"C:\Program Files", r"C:\Program Files (x86)"].iter().map(|r| norm_path(r)).collect();
        let own = |d: &str, n: &str| Owner { dir: norm_path(d), name: n.to_string(), shared: false };
        let mut owners = vec![
            own(r"C:\Users\u\AppData\Local\Programs\Quark", "夸克"),
            own(r"C:\Program Files\NVIDIA Corporation\NVIDIA App", "NVIDIA App"),
            own(r"C:\Program Files\Git\", "Git"),
            // BD790i: Intel's Bluetooth package names the vendor folder, DSA's visible entry none,
            // its hidden MSI the real one
            own(r"C:\Program Files (x86)\Intel\", "Intel(R) Wireless Bluetooth(R)"),
            own(r"C:\Program Files (x86)\Intel\Driver and Support Assistant\", ""),
            own(r"C:\Program Files (x86)\Steam", "Steam"),
            own(r"C:\Program Files (x86)\Steam\steamapps\common\Some Game", "Some Game"),
        ];
        mark_shared(&mut owners);
        let f = |p: &str| program_for(&norm_path(p), &owners, &roots);
        assert_eq!(f(r"C:\Users\u\AppData\Local\Programs\Quark\quark.exe").as_deref(), Some("夸克"));
        // its updater beside it
        assert_eq!(f(r"C:\Users\u\AppData\Local\QuarkUpdater\QuarkUpdater\1.0.0.23\updater.exe").as_deref(), Some("夸克"));
        assert_eq!(f(r"C:\Program Files\NVIDIA Corporation\NVIDIA App\CEF\NVIDIA App.exe").as_deref(), Some("NVIDIA App"));
        assert_eq!(f(r"C:\Program Files\Git\cmd\git.exe").as_deref(), Some("Git"));
        assert_eq!(f(r"C:\Program Files (x86)\Intel\Driver and Support Assistant\x86\DSAService.exe"), None);
        assert_eq!(f(r"C:\Program Files (x86)\Intel\Other Tool\tool.exe"), None);
        assert_eq!(f(r"C:\Program Files (x86)\IntelligentThing\x.exe"), None);
        assert_eq!(f(r"C:\Program Files (x86)\Steam\steam.exe").as_deref(), Some("Steam"));
        assert_eq!(f(r"C:\Program Files (x86)\Steam\steamapps\common\Some Game\game.exe").as_deref(), Some("Some Game"));
        // a vendor folder isn't the program's, and short folder names don't match by prefix
        assert_eq!(f(r"C:\Program Files\NVIDIA Corporation\NvContainer\nvcontainer.exe"), None);
        assert_eq!(f(r"C:\Program Files\GitHub CLI\gh.exe"), None);
        assert_eq!(f(r"D:\Tools\quark.exe"), None);
    }

    fn item(command: &str, location: &str) -> Item {
        Item {
            id: "x".into(),
            kind: "task".into(),
            name: "x".into(),
            command: command.into(),
            location: location.into(),
            publisher: String::new(),
            enabled: true,
            needs_admin: false,
            start: String::new(),
            running: false,
            missing: false,
            file: None,
            program: String::new(),
            crash: None,
            hint: None,
            aka: vec![],
            exe: String::new(),
        }
    }

    #[test]
    fn the_names_a_program_goes_by() {
        // as read on the 13900KS (2026-12-27)
        let own = |product, description, known: &[&str]| super::own_names(product, description, known);
        assert_eq!(own("ASUS DriverHub", "ASUS-Driver-Update", &["AsusDriverHub", ""]), ["ASUS DriverHub", "ASUS-Driver-Update"]);
        assert_eq!(own("Microsoft® Windows® Operating System", "Windows Security notification icon", &["SecurityHealth", ""]), ["Windows Security notification icon"]);
        assert_eq!(own("Google Updater (x64)", "Google Updater (x64)", &["GoogleUpdaterTaskSystem160.0.8193.0{3E7587B6-D093-42D2-A0F1-A8A829F7DBA0}", ""]), ["Google Updater (x64)"]);
        assert_eq!(own("Chrome Remote Desktop", "Host Process", &["Chrome Remote Desktop Service", "Chrome Remote Desktop Host"]), [""; 0]);
        assert_eq!(own("Intel Graphics Software", "Intel Graphics Software", &["Intel® Graphics Software", ""]), [""; 0]);
        assert_eq!(own("Intel Driver & Support Assistant", "DSAService", &["Intel(R) Driver & Support Assistant", ""]), ["DSAService"]);
        for (product, description, name) in [("TODO: <產品名稱>", "TODO: <檔案說明>", "ArmourySocketServer"), ("RazerAppEngineLauncher.exe", "RazerAppEngineLauncher.exe", "RazerAppEngine"),
            ("", "WPBT_with_Universal_LAN_20231228_I226only_V1.1.4.42", "AsusUpdateCheck"), ("Steam", "Steam", "Steam"), ("", "", "ChatGPT")] {
            assert_eq!(own(product, description, &[name, ""]), [""; 0], "{name}");
        }
        // the tag and the sentence of ASUS's one, only on a PC with ASUS hardware; else it is unused
        let it = item(r"C:\Program Files\ASUS\AsusDriverHub\ADU.exe", r"\ASUS\AsusDriverHub");
        let mut hw = Hardware { board: "asustek computer inc.".into(), known: true, ..Default::default() };
        assert!(hint_for(&it, &hw).is_some_and(|h| h.level == "optional" && h.text.contains("ASUS DriverHub")));
        hw.board = "biostar group".into();
        assert!(hint_for(&it, &hw).is_some_and(|h| h.level == "unused"));
        // what else of ASUS's and Edge's says what it is for, and only there
        hw.board = "asustek computer inc.".into();
        for (command, name, level) in [
            (r"C:\WINDOWS\System32\AsusUpdateCheck.exe", "AsusUpdateCheck", Some("optional")),
            (r#""C:\Program Files (x86)\ASUS\Update\AsusUpdate.exe" /svc"#, "ASUS Update Service (asus)", Some("keep")),
            (r"C:\Program Files (x86)\ASUS\ArmouryDevice\dll\AcPowerNotification\AcPowerNotification.exe", "AcPowerNotification", Some("keep")),
            (r#""C:\Program Files (x86)\LightingService\LightingService.exe""#, "ASUS AURA SYNC lighting service", Some("keep")),
            (r#""C:\Program Files (x86)\ASUS\GameSDK Service\GameSDK.exe""#, "GameSDK Service", None),
            (r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --no-startup-window --win-session-start"#, "MicrosoftEdgeAutoLaunch_4E52", Some("optional")),
            (r"C:\Program Files (x86)\Microsoft\EdgeUpdate\MicrosoftEdgeUpdate.exe /c", "MicrosoftEdgeUpdateTaskMachineCore{1FBF}", Some("keep")),
        ] {
            let it = Item { name: name.into(), ..item(command, "") };
            assert_eq!(hint_for(&it, &hw).map(|h| h.level).as_deref(), level, "{name}");
        }
        // a script host's file name says nothing about what it runs, so the page shows the whole command
        let mut v = [item(r"C:\Windows\System32\cmd.exe /c C:\Tool\a.bat", "")];
        v[0].file = Some(r"C:\Windows\System32\cmd.exe".into());
        super::fill_names(&mut v);
        assert!(v[0].exe.is_empty() && v[0].aka.is_empty());
    }

    #[test]
    fn crashes() {
        // two 7034 events as wevtutil prints them on the 13900KS test PC (2026-12-17), newest first
        let ev = |time: &str, name: &str| {
            let hex: String = name.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).map(|b| format!("{b:02X}")).collect();
            format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Service Control Manager'/><EventID Qualifiers='49152'>7034</EventID><TimeCreated SystemTime='{time}'/></System><EventData><Data Name='param1'>{name}</Data><Data Name='param2'>1</Data><Binary>{hex}</Binary></EventData></Event>")
        };
        let xml = [ev("2026-12-12T05:46:34.1851044Z", "CMigrationService"), ev("2026-12-10T10:22:26.0544603Z", "AsusFanControlService"), ev("2026-12-09T08:00:00.0000000Z", "AsusFanControlService")].concat();
        let m = parse_service_crashes(&xml);
        let fan = &m["asusfancontrolservice"];
        assert_eq!(fan.count, 2);
        assert!(fan.time.starts_with("2026-12-10"), "{fan:?}");
        assert_eq!(m["cmigrationservice"].count, 1);
        // OLE date: 2026-12-15 04:41 local
        assert_eq!(ole_date(46371.0 + (4.0 * 60.0 + 41.0) / 1440.0).as_deref(), Some("2026-12-15 04:41"));
        assert_eq!(ole_date(0.0), None);
        // the hints
        let h = hw(&[], &[], &[]);
        let mut it = item("C:\\Program Files (x86)\\MSI Afterburner\\MSIAfterburner.exe /s", "\\MSIAfterburner");
        it.crash = Some(Crash { code: Some(0xC000_0005), count: 1, time: "2026-12-15 04:41".into() });
        let x = hint_for(&it, &h).expect("crash hint");
        assert!(x.level == "crash" && x.text.contains("0xC0000005") && x.text.contains("2026-12-15 04:41"), "{x:?}");
        it.crash = Some(Crash { code: None, count: 2, time: "2026-12-10 03:22".into() });
        let x = hint_for(&it, &h).expect("crash hint");
        assert!(x.level == "crash" && x.text.contains("2 次") && x.text.contains("用不上的话可以关掉"), "{x:?}");
        // the board's fan service: the same two stops, but it stays one to keep (13900KS, 2027-01-01)
        let mut fan = item("\"C:\\Program Files (x86)\\ASUS\\AsusFanControlService\\2.05.06\\AsusFanControlService.exe\"", "AsusFanControlService");
        let asus = Hardware { board: "asustek computer inc.".into(), known: true, ..Default::default() };
        let plain = hint_for(&fan, &asus).expect("role");
        assert!(plain.level == "keep" && plain.text.contains("照样会转"), "{plain:?}");
        fan.crash = it.crash.clone();
        // without ASUS hardware nothing needs it
        assert!(hint_for(&fan, &h).is_some_and(|x| x.level == "crash" && x.text.contains("用不上的话可以关掉")));
        let x = hint_for(&fan, &asus).expect("crash and role");
        assert!(x.level == "keep" && x.text.starts_with(&plain.text) && x.text.contains("2 次") && !x.text.contains("用不上"), "{x:?}");
        fan.crash = Some(Crash { code: Some(0xC000_0005), count: 1, time: "2026-12-15 04:41".into() });
        let x = hint_for(&fan, &asus).expect("crash and role");
        assert!(x.level == "keep" && x.text.contains("0xC0000005") && !x.text.contains("用不上"), "{x:?}");
    }

    fn hw(disks: &[&str], gpus: &[&str], usb: &[&str]) -> Hardware {
        Hardware {
            disks: disks.iter().map(|s| s.to_lowercase()).collect(),
            gpus: gpus.iter().map(|s| s.to_string()).collect(),
            usb: usb.iter().map(|s| s.to_string()).collect(),
            known: true,
            ..Default::default()
        }
    }

    #[test]
    fn store_app_publisher() {
        let xml = "<?xml version=\"1.0\"?><Package><Properties><DisplayName>Claude</DisplayName><PublisherDisplayName>Anthropic, PBC</PublisherDisplayName></Properties></Package>";
        assert_eq!(manifest_publisher(xml), "Anthropic, PBC");
        assert_eq!(manifest_publisher("<PublisherDisplayName>A &amp; B</PublisherDisplayName>"), "A & B");
        assert_eq!(manifest_publisher("<PublisherDisplayName>ms-resource:Publisher</PublisherDisplayName>"), "");
        assert_eq!(package_publisher(r"C:\Program Files\Foo\foo.exe"), "");
    }

    #[test]
    fn amd_usage_data_and_browser_updaters() {
        // as listed on the 8700G test PC
        let h = hw(&["x"], &["amd"], &[]);
        let level = |cmd: &str| hint_for(&item(cmd, "x"), &h).map(|h| h.level);
        assert_eq!(level(r#""C:\Program Files\AMD\Performance Profile Client\AUEPMaster.exe""#).as_deref(), Some("optional"));
        assert_eq!(level(r#""C:\Program Files\AMD\CIM\..\Performance Profile Client\AUEPDU.exe""#).as_deref(), Some("optional"));
        // the 9800X3D's logon task after Adrenalin 26.12.1
        assert_eq!(level(r"C:\Program Files\AMD\InstallUEP\AMDInstallUEP.exe").as_deref(), Some("optional"));
        assert!(placeholder_company("Windows (R) Win 7 DDK provider"));
        assert!(!placeholder_company("Windows Software Developer"));
        assert_eq!(level(r#""C:\Program Files (x86)\Google\GoogleUpdater\160.0.8193.0\updater.exe" --system --windows-service --service=update"#).as_deref(), Some("keep"));
        assert_eq!(level(r"C:\Program Files\AMD\CNext\CNext\\cncmd.exe startwithdelay"), None);
    }

    #[test]
    fn bluetooth_driver_services_stay() {
        // the MediaTek Bluetooth service on the 8700G test PC
        let it = item(r"%SystemRoot%\System32\mtkbtsvc.exe", "MTKBTSVC");
        let h = hint_for(&it, &hw(&["x"], &["amd"], &["0489"])).unwrap();
        assert_eq!(h.level, "keep");
    }

    #[test]
    fn samsung_magician_without_samsung_drive() {
        let it = item(r#""C:\Program Files (x86)\Samsung\Samsung Magician\SamsungMagician.exe""#, r"\SamsungMagician");
        let h = hint_for(&it, &hw(&["Netac NVMe SSD 1TB"], &["nvidia"], &["1532"])).expect("hint");
        assert_eq!(h.level, "unused");
        assert!(hint_for(&it, &hw(&["Samsung SSD 990 PRO 2TB"], &["nvidia"], &["1532"])).is_none());
        // the service of the same program
        let svc = item(r"C:\Program Files (x86)\Samsung\Samsung Magician\SamsungMagicianSVC.exe", "SamsungMagicianSVC");
        assert_eq!(hint_for(&svc, &hw(&["Netac NVMe SSD 1TB"], &["nvidia"], &["1532"])).unwrap().level, "unused");
    }

    #[test]
    fn no_unused_hint_when_hardware_is_unknown() {
        let it = item(r"C:\Program Files (x86)\Samsung\Samsung Magician\SamsungMagician.exe", "");
        assert!(hint_for(&it, &Hardware::default()).is_none());
    }

    #[test]
    fn razer_cortex_and_afterburner_need_no_device() {
        let h = hw(&["Netac"], &["nvidia"], &["046D"]);
        assert!(super::hint_for(&item(r"C:\Program Files (x86)\Razer\Razer Cortex\RazerCortex.exe", ""), &h, RAZER).is_none());
        assert_eq!(super::hint_for(&item(r"C:\Program Files\Razer\RazerAppEngine\RazerAppEngine.exe", ""), &h, RAZER).unwrap().level, "unused");
        assert!(hint_for(&item(r"C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe", ""), &h).is_none());
    }

    /// The services Synapse 4 leaves beside its own folder (7800X3D, 2026-12-25). Without a Razer device
    /// the Haptic Service has nothing to do, while the Chroma SDK may still light another maker's lamps:
    /// that one isn't called unused.
    #[test]
    fn razer_services_outside_razers_folder() {
        let without = hw(&["Netac"], &["nvidia"], &["046D"]);
        let with = hw(&["Netac"], &["nvidia"], &["046D", "1532"]);
        let hint = |it: &Item, hw: &Hardware| super::hint_for(it, hw, RAZER);
        let haptic = item(r#""C:\Program Files (x86)\Interhaptics\HapticService\HapticService.exe""#, "HapticService");
        assert_eq!(hint(&haptic, &without).unwrap().level, "unused");
        assert!(hint(&haptic, &with).is_none());
        for exe in ["RzSDKService", "RzSDKServer", "RzChromaStreamServer", "RzDiagnosticService"] {
            let it = item(&format!(r#""C:\Program Files (x86)\Razer Chroma SDK\bin\{exe}.exe""#), "Razer Chroma SDK Service");
            let h = hint(&it, &without).unwrap();
            assert!(h.level == "optional" && h.text.contains("别家"), "{exe}: {h:?}");
            assert!(hint(&it, &with).is_none(), "{exe}");
            assert!(hint(&it, &Hardware::default()).is_none(), "{exe}: hardware unknown");
        }
        // Interhaptics' design tools need no device, and Cortex none of Razer's
        assert!(hint(&item(r"C:\Program Files\Interhaptics\Haptic Composer\HapticComposer.exe", ""), &without).is_none());
        assert!(hint(&item(r"C:\Program Files (x86)\Razer\Razer Cortex\CortexLauncherService.exe", "CortexLauncherService"), &without).is_none());
    }

    /// A folder's name says nothing about whose a program is: no other company's gets Razer's hint.
    #[test]
    fn only_razers_own_programs_get_razers_hint() {
        let h = hw(&["Netac"], &["nvidia"], &["046D"]);
        let paths = [
            r"C:\Program Files\Razer\RazerAppEngine\RazerAppEngine.exe",
            r"C:\Program Files (x86)\Razer\Razer Services\GMS3\createdump.exe",
            r"C:\Program Files (x86)\Razer Chroma SDK\bin\RzSDKService.exe",
            r"C:\Program Files (x86)\Interhaptics\HapticService\HapticService.exe",
            r"D:\Games\Razer\Launcher.exe",
        ];
        for p in paths {
            let it = item(p, "");
            assert!(super::hint_for(&it, &h, RAZER).is_some(), "{p}");
            // not signed or not read, others' signatures, and names that only look like Razer's
            for by in ["", ".NET", "Microsoft Corporation", "SteelSeries ApS", "Razer", "Razer USA Ltd", "Razer USA Ltd. Tools", "Not Razer USA Ltd.", "RAZER USA LTD."] {
                assert!(super::hint_for(&it, &h, by).is_none(), "{p} signed by {by:?}");
            }
        }
        // Razer's signature doesn't make a program elsewhere one of these either
        assert!(super::hint_for(&item(r"C:\Program Files\Other\tool.exe", ""), &h, RAZER).is_none());
        // another rule's hint doesn't ask for a signature
        assert_eq!(super::hint_for(&item(r"C:\Program Files\LGHUB\lghub.exe", ""), &hw(&["Netac"], &["nvidia"], &["1532"]), "").unwrap().level, "unused");
        // the file whose signature counts is the one that runs, not one its command mentions; for
        // rundll32 it is the DLL
        let file = |cmd: &str| program_file(cmd).unwrap_or_default();
        assert_eq!(file(r#""C:\Tools\backup.exe" "C:\Program Files\Razer\""#), r"C:\Tools\backup.exe");
        assert_eq!(file(r"C:\Windows\System32\rundll32.exe C:\Program Files\Razer\x.dll,Run"), r"C:\Program Files\Razer\x.dll");
    }

    #[test]
    fn remote_access_is_kept() {
        let it = item(r"C:\Program Files (x86)\Google\Chrome Remote Desktop\159.0\remoting_host.exe", "chromoting");
        assert_eq!(hint_for(&it, &hw(&["x"], &["nvidia"], &["046D"])).unwrap().level, "keep");
    }

    #[test]
    fn bluetooth_vendor_ids_count() {
        assert_eq!(hex_after(r"USB\VID_1532&PID_0099\5&1", "VID_").as_deref(), Some("1532"));
        assert_eq!(hex_after("USB\\VID_12", "VID_"), None);
    }

    #[test]
    fn task_write_access_from_its_dacl() {
        let me = "S-1-5-21-1-2-3-1001";
        // what the SanDisk Dashboard installer registers: the user may only read it
        assert!(!user_can_write("D:(A;ID;0x1f019f;;;BA)(A;ID;0x1f019f;;;SY)(A;ID;FA;;;BA)(A;;FR;;;S-1-5-21-1-2-3-1001)", me));
        assert!(user_can_write("D:(A;ID;FA;;;BA)(A;;FA;;;S-1-5-21-1-2-3-1001)", me));
        assert!(user_can_write("D:(A;;0x1f019f;;;S-1-5-21-1-2-3-1001)", me));
        assert!(user_can_write("D:(A;;FRFW;;;AU)", me));
        assert!(!user_can_write("D:(A;;FA;;;S-1-5-21-9-9-9-1001)", me));
        assert!(!user_can_write("", me));
    }

    #[test]
    fn current_sid_reads() {
        assert!(current_sid().starts_with("S-1-5-"));
    }

    #[test]
    fn approved_values_follow_task_manager() {
        assert_eq!(approved_bytes(true), vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let off = approved_bytes(false);
        assert_eq!(off[0], 3);
        assert_eq!(off.len(), 12);
        assert!(u64::from_le_bytes(off[4..].try_into().unwrap()) > 130_000_000_000_000_000);
    }

    /// Lists this PC's startup items with hints (read-only).
    #[test]
    fn tuning_programs() {
        assert_eq!(super::tuner_name(r#"MSIAfterburner "C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe" /s"#), Some("MSI Afterburner"));
        assert_eq!(super::tuner_name(r"GPU Tweak III C:\Program Files\ASUS\GPU TweakIII\GPUTweakIII.exe"), Some("ASUS GPU Tweak"));
        assert_eq!(super::tuner_name(r"Steam C:\Program Files (x86)\Steam\steam.exe -silent"), None);
        assert_eq!(super::tuner_name("RTSS RTSS.exe"), None);
    }

    #[test]
    #[ignore]
    fn live_startup_scan() {
        let t = std::time::Instant::now();
        println!("GPU tuning programs that start with Windows: {:?} in {:?}", super::gpu_tuners(), t.elapsed());
        let t = std::time::Instant::now();
        let Scan { items: v, unread } = scan();
        println!("not read: {unread:?}");
        println!("{} items in {:?}", v.len(), t.elapsed());
        println!("{:?}", Hardware::detect());
        for i in &v {
            println!(
                "{:7} {:5} {:8} {:40} | {:30} | [{}] {:?} {} {}",
                i.kind,
                if i.enabled { "on" } else { "off" },
                i.start,
                i.name,
                i.publisher,
                i.program,
                i.aka,
                i.exe,
                i.hint.as_ref().map(|h| format!("[{}] {}", h.level, h.text)).unwrap_or_default()
            );
        }
    }
}
