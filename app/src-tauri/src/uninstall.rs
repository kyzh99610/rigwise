//! 卸载 on the installed-programs list (软件更新 page): the program's own uninstaller, with its
//! window, the way Windows' Installed apps page runs it, then a check that the entry is gone.
//! Nothing is removed silently: the uninstaller asks its own questions and the user may cancel it.
//! What it leaves behind (data folders, its updater, tasks, file types, COM registrations …) is
//! remembered and listed as 卸载残留 (leftovers.rs), removed only on the user's click, with a .reg
//! backup and the Recycle Bin.
//!
//! - MSI products run `msiexec /X{ProductCode}` from System32 (Windows Installer's own question
//!   and restore point), whatever their UninstallString says (/I opens the repair dialog).
//!   系统精简 (debloat.rs) has asked about its whole list already: there Windows Installer only
//!   shows its progress (`quiet`).
//! - An entry under HKCU, which any program running as the user may write, runs with the user's
//!   normal rights (`elevation::spawn_as_user_suspended`), never with the elevated app's: otherwise
//!   a planted "uninstall" command would run as administrator at the user's click.
//! - An uninstaller that only runs with administrator rights but mustn't get the elevated app's
//!   (most games': their entry is under HKCU, or their folder is one users can change) is started
//!   the way Windows' own page starts it: Windows asks with a UAC prompt, which names the program and
//!   its publisher (`elevation::ask_admin_helper`). Until 0.9.7 RigWise gave up there, with nothing
//!   in the log (two games, 7700X, 2026-12-28).
//! - The elevated app gives an uninstaller a fresh TEMP in its admin-only folder: NSIS and Inno
//!   uninstallers copy themselves to %TEMP% and run that copy, which a normal-rights program could
//!   swap in the user's own %TEMP%.
//! - Every uninstaller starts in System32, not in its own folder, which it could then not delete.
//! - The uninstaller joins a job object before it runs and RigWise waits until every process it
//!   started has ended (the NSIS copy outlives the uninstaller that started it), at most 2 h;
//!   nothing is ever killed.
//! - It stops waiting earlier when the entry is gone and nothing in the job has done anything for
//!   `QUIET` (`Quiet`): NVIDIA's uninstaller had removed the driver and its entry within half a
//!   minute, but its window stayed at "Removal in progress" with its buttons greyed out, and RigWise
//!   with it (7700X, 2026-12-28). The result then says that the window is still open.
//! - A game's entry that hands the uninstall to its platform ("steam.exe steam://uninstall/570")
//!   is waited for by its entry instead, a few minutes: that process says nothing about the game
//!   (it ends at once when Steam was open, or goes on as Steam itself; `platform_command`).
//! - Never offered: entries Windows marks NoRemove, RigWise itself and the WebView2 runtime (the
//!   window RigWise and many other programs draw in).
//! - What the uninstaller left for Windows to delete at the next restart (files in use, its own
//!   folders) is named in the result, and so is a queued folder that will stay because files
//!   nobody queued are still in it (`at_restart`).
//! - A wrapper that only hands the uninstall to an MSI product (Advanced Installer's "… /x {code}")
//!   but sits in a folder normal-rights programs can change is replaced by `msiexec /X{code}` when
//!   Windows Installer has that product installed for the machine (`msi_instead`).
//! - An entry gone while another entry of the same name stays is reported with that entry
//!   (`Uninstalled.remaining`): the one removed may have been a side record (ASUS Armoury Crate's
//!   InstallShield "GameFirst" record, whose uninstaller removes only itself, 9700X workstation,
//!   2026-12-19).
//! - What starts with Windows since the uninstall and didn't before is named with the result, other
//!   programs' services included, and so are services that were disabled and are manual now
//!   (`Uninstalled::startup` / `startable`): CCleaner 7's uninstaller set three disabled services of
//!   other programs to automatic or manual (7800X3D, 2026-12-25). RigWise changes none of them back.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::apps;
use crate::progress::Reporter;
use crate::util::{self, log};

/// What the window asks to uninstall: one entry of the installed list, as it showed it.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct Target {
    pub key_name: String,
    pub scope: String,
    pub x86: bool,
}

/// Files an uninstaller left in the program's own folder (the entry's InstallLocation, else the
/// uninstaller's folder). MathWorks' uninstaller runs from MATLAB's `bin\win64` and leaves itself
/// and its components there: R2025b kept 3981 files, 644 MB, with its entry gone (5980HX laptop,
/// 2026-12-19). RigWise deletes none of it: the window names the folder and offers 显示.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Leftover {
    pub dir: String,
    pub files: u64,
    pub size: u64,
    /// every one of them is queued for deletion at the next restart (PendingFileRenameOperations)
    pub at_restart: bool,
}

/// Folders a leftover note named, the only ones `reveal` opens.
static NOTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A folder worth a leftover note: the program's own, never a shared one (Program Files, Windows,
/// the profile …) or an installer's cache (an MSI product's or InstallShield's, which Windows and
/// other products use too).
fn own_dir(dir: &str) -> Option<PathBuf> {
    let d = util::expand_env(dir.trim().trim_matches('"')).replace('/', "\\");
    let d = d.trim().trim_end_matches('\\');
    let p = PathBuf::from(d);
    let low = format!("{d}\\").to_lowercase();
    let cache = ["\\package cache\\", "\\installshield installation information\\", "\\windows\\installer\\"];
    (p.is_absolute() && !apps::is_shared_dir(d) && !cache.iter().any(|c| low.contains(c))).then_some(p)
}

/// At most this many files are counted; a folder with more gets no note (its count would be wrong).
const LEFTOVER_MAX_FILES: u64 = 200_000;

/// What is left in `dir` (files and their size; links and junctions not followed). None when it
/// holds no file (empty folders are left alone silently: Copilot leaves three) or too many to count.
fn leftover(dir: &Path, pending: &HashSet<String>) -> Option<Leftover> {
    files_in(dir, pending, LEFTOVER_MAX_FILES)
}

fn files_in(dir: &Path, pending: &HashSet<String>, max: u64) -> Option<Leftover> {
    let (mut files, mut size, mut all_pending) = (0u64, 0u64, true);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(e.path());
                continue;
            }
            files += 1;
            if files > max {
                return None;
            }
            size += e.metadata().map(|m| m.len()).unwrap_or(0);
            all_pending &= pending.contains(&e.path().to_string_lossy().to_lowercase());
        }
    }
    (files > 0).then(|| Leftover { dir: dir.display().to_string(), files, size, at_restart: all_pending })
}

/// Lets `reveal` open a folder the window names.
fn note_folder(dir: &str) {
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if !noted.iter().any(|d| d == dir) {
        noted.push(dir.into());
    }
}

/// Shows a folder a leftover note named in Explorer.
pub fn reveal(path: &str) -> Result<String, String> {
    let known = NOTED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| d == path);
    if !known {
        return Err(tr!("请重新检查后再操作"));
    }
    crate::space::show_in_explorer(path)
}

/// How an uninstaller is started: the exe and the rest of the command line as written.
#[derive(Debug, PartialEq)]
pub(crate) struct Plan {
    pub exe: PathBuf,
    pub args: String,
    pub msi: bool,
}

/// What came of an uninstaller that ran: what the window shows, and the entries of the same name
/// that are still installed (empty normally).
#[derive(Serialize, Clone, Debug)]
pub struct Uninstalled {
    /// the entry is gone, or goes with the restart Windows Installer asked for
    pub ok: bool,
    pub message: String,
    pub remaining: Vec<Target>,
    /// what starts with Windows now and didn't before (startup::switched_on), whatever `ok` says
    pub startup: Vec<crate::startup::Switched>,
    /// services that were disabled before and are manual now (startup::startable), by name
    pub startable: Vec<String>,
    /// files the uninstaller left in the program's own folder
    pub leftover: Option<Leftover>,
    /// the uninstaller is gone and nothing ran: the program's folder, still there ("" = none); the window offers 显示
    pub folder: String,
}

/// Programs that must not be uninstalled from here (compared by DisplayName).
pub(crate) fn protected(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("webview2") || n.split(|c: char| !c.is_alphanumeric()).any(|w| w == "rigwise")
}

/// A product code ("{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}") in a command line, upper case.
fn product_code(s: &str) -> Option<String> {
    s.char_indices().find_map(|(i, _)| s.get(i..i + 38).filter(|c| apps::is_guid_key(c)).map(str::to_uppercase))
}

/// The uninstaller for an entry: UninstallString (environment variables expanded), or msiexec
/// for an MSI product. None when there is nothing to run.
pub(crate) fn plan(uninstall: &str, windows_installer: bool, key_name: &str) -> Option<Plan> {
    let sys32 = PathBuf::from(util::windir()).join("System32");
    let msi = msiexec_x;
    if windows_installer && apps::is_guid_key(key_name) {
        return Some(msi(key_name.to_uppercase()));
    }
    let cmd = util::expand_env(uninstall.trim());
    let (exe, args) = split_command(&cmd, &sys32)?;
    if exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("msiexec.exe")) {
        return product_code(&args).map(msi);
    }
    Some(Plan { exe, args, msi: false })
}

/// Windows Installer's own uninstall of a product: System32's msiexec, /X with the product code.
fn msiexec_x(code: String) -> Plan {
    Plan { exe: PathBuf::from(util::windir()).join("System32").join("msiexec.exe"), args: format!("/X{code}"), msi: true }
}

/// Whether Windows Installer has the product installed for the whole machine: it says so
/// (MsiQueryProductStateW) and the product has its own uninstall entry under HKLM.
fn machine_msi(code: &str) -> bool {
    use windows::Win32::System::ApplicationInstallationAndServicing::{MsiQueryProductStateW, INSTALLSTATE_DEFAULT};
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    if unsafe { MsiQueryProductStateW(&windows::core::HSTRING::from(code)) } != INSTALLSTATE_DEFAULT {
        return false;
    }
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    [apps::UNINSTALL, apps::UNINSTALL_WOW]
        .iter()
        .any(|base| hklm.open_subkey_with_flags(format!(r"{base}\{code}"), KEY_READ).is_ok_and(|k| apps::reg_u32(&k, "WindowsInstaller") == 1))
}

/// For an uninstaller RigWise won't run elevated (its folder is one normal-rights programs can
/// change): msiexec for the MSI product its command names, when that product is installed for
/// the machine. Advanced Installer keeps its wrapper in %ProgramData%\Caphyon, where Users may
/// write, and the wrapper only hands "/x {code}" to Windows Installer (ASUS GameFirst 6.2.15.0,
/// whose MSI writes that entry itself, 9700X workstation, 2026-12-19).
fn msi_instead(p: &Plan, installed: impl Fn(&str) -> bool) -> Option<Plan> {
    let code = product_code(&p.args)?;
    installed(&code).then(|| msiexec_x(code))
}

/// The other entries of the installed list with the name of the one just removed (trademark
/// signs, spaces and case aside), as the window keys them.
fn same_name(list: &[apps::InstalledApp], name: &str, removed: &Target) -> Vec<Target> {
    let want = apps::plain_name(name);
    list.iter()
        .filter(|a| apps::plain_name(&a.name) == want && !(a.key_name == removed.key_name && a.scope == removed.scope && a.x86 == removed.x86))
        .map(|a| Target { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86 })
        .collect()
}

/// The program part of a command line and the rest. A quoted one ends at its quote; an unquoted one
/// at the first ".exe" (or ".bat", ".cmd") followed by a space or the end (never at a space before
/// it: "D:\Games\My Game\unins000.exe" must not run a planted "D:\Games\My.exe", which
/// CreateProcess would try first). "MsiExec /X{code}" without its ".exe" is Windows Installer too.
fn command_parts(cmd: &str) -> Option<(String, &str)> {
    let cmd = cmd.trim();
    if let Some(r) = cmd.strip_prefix('"') {
        let end = r.find('"')?;
        return Some((r[..end].trim().to_string(), &r[end + 1..]));
    }
    let (first, rest) = cmd.split_once(' ').unwrap_or((cmd, ""));
    if first.eq_ignore_ascii_case("msiexec") {
        return Some(("msiexec.exe".into(), rest));
    }
    if first.eq_ignore_ascii_case("rundll32") {
        return Some(("rundll32.exe".into(), rest));
    }
    let low = cmd.to_ascii_lowercase();
    let end = [".exe", ".bat", ".cmd"].iter().flat_map(|x| low.match_indices(x)).map(|(i, _)| i + 4).filter(|&e| e == cmd.len() || cmd[e..].starts_with(' ')).min()?;
    Some((cmd[..end].trim().to_string(), &cmd[end..]))
}

/// What a command that a Windows program carries out really runs, when that isn't known to be out of
/// reach of normal-rights programs: the check of the exe says nothing then, because rundll32 and cmd
/// sit in System32 while the DLL or script they load may lie anywhere. rundll32 is judged by its DLL and
/// by every other path it is given (InstallShield's Ctor.dll starts the Setup.exe named after it);
/// a script host always counts, since a script may start anything, and so does a program that only
/// runs a file it is given (java -jar, python). None = nothing to object to. `at`: what is at a
/// path, as (a file rather than a folder, only administrators can change it).
fn hosted_doubt(p: &Plan, at: &dyn Fn(&Path) -> Option<(bool, bool)>) -> Option<String> {
    let host = p.exe.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let args = p.args.trim();
    match host.as_str() {
        "rundll32.exe" => {}
        "cmd.exe" | "powershell.exe" | "pwsh.exe" | "wscript.exe" | "cscript.exe" | "mshta.exe" | "regsvr32.exe" | "forfiles.exe" => return Some(args.to_string()),
        "java.exe" | "javaw.exe" | "python.exe" | "pythonw.exe" | "py.exe" | "pyw.exe" | "node.exe" | "dotnet.exe" | "control.exe" => return Some(args.to_string()),
        _ => return None,
    }
    // "C:\…\x.dll,Function …": the DLL in quotes, else up to the first space or comma, as rundll32
    // reads it; a bare name is loaded from System32
    let (dll, rest) = match args.strip_prefix('"') {
        // from behind the closing quote, or the quotes in what follows would count the wrong way round
        Some(r) => r.split_once('"').unwrap_or((r, "")),
        None => args.split_at(args.find([',', ' ']).unwrap_or(args.len())),
    };
    let dll = dll.trim();
    let file = PathBuf::from(dll);
    let file = if file.is_absolute() { file } else if !dll.is_empty() && file.components().count() == 1 { PathBuf::from(util::windir()).join("System32").join(dll) } else { return Some(dll.to_string()) };
    let file = if file.extension().is_none() { file.with_extension("dll") } else { file };
    if dll.starts_with(r"\\") || at(&file) != Some((true, true)) {
        return Some(file.display().to_string());
    }
    path_doubt(rest, at)
}

/// The first path among a command's arguments that isn't there, that others may change, or that is on a
/// share. A drive letter anywhere in a word makes it a path. One in quotes is taken as it is; without
/// quotes it may go on past a space (`132 C:\Program Files\X\x.inf`), so the longest one that is there is
/// meant, and a shorter one that is a file must be out of reach as well.
fn path_doubt(args: &str, at: &dyn Fn(&Path) -> Option<(bool, bool)>) -> Option<String> {
    let is_path = |s: &str| s.as_bytes().windows(3).any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && (w[2] == b'\\' || w[2] == b'/')) || s.contains("\\\\");
    let odd = |s: &str| s.starts_with(r"\\") || !Path::new(s).is_absolute();
    for (i, part) in args.split('"').enumerate() {
        if i % 2 == 1 {
            if is_path(part) && (odd(part) || !at(Path::new(part)).is_some_and(|(_, locked)| locked)) {
                return Some(part.to_string());
            }
            continue;
        }
        let mut from = 0;
        while from < part.len() {
            let end = part[from..].find([' ', ',']).map_or(part.len(), |j| from + j);
            let word = &part[from..end];
            if !is_path(word) {
                from = end + 1;
                continue;
            }
            if odd(word) {
                return Some(word.to_string());
            }
            let ends = part[from..].match_indices([' ', ',']).map(|(j, _)| from + j).chain([part.len()]);
            let there: Vec<(usize, bool, bool)> = ends.filter_map(|e| at(Path::new(&part[from..e])).map(|(file, locked)| (e, file, locked))).collect();
            let Some((longest, ..)) = there.last().copied() else { return Some(word.to_string()) };
            if let Some((e, ..)) = there.iter().find(|(e, file, locked)| !locked && (*file || *e == longest)) {
                return Some(part[from..*e].to_string());
            }
            from = longest + 1;
        }
    }
    None
}

/// A file, and the folder it is in, that only administrators can change.
fn locked(p: &Path) -> bool {
    util::admin_only(p) == Some(true) && p.parent().is_some_and(|d| util::admin_only(d) == Some(true))
}

/// What is at a path, for `hosted_doubt`.
fn at_path(p: &Path) -> Option<(bool, bool)> {
    p.exists().then(|| (p.is_file(), locked(p)))
}

/// Whether the command names an uninstaller by its full path and that file is gone. Anything else
/// `plan` can't run may work all the same (InstallShield's "RunDll32 C:\…\Ctor.dll,LaunchSetup …").
fn uninstaller_gone(uninstall: &str) -> bool {
    let cmd = util::expand_env(uninstall.trim());
    cmd.trim().is_empty() || command_parts(&cmd).is_some_and(|(exe, _)| Path::new(&exe).is_absolute() && !Path::new(&exe).is_file())
}

/// What to say when an entry's uninstaller is gone (`uninstaller_gone`). Never the way to the
/// 注册表 page: that lists an entry only when its named folder is gone too, and such an entry has no
/// 卸载 button (`InstalledApp::gone`). A game of 40 GB whose platform had been removed was sent there,
/// to a page that said there was nothing to clean (BD790i, 2026-12-30). `location`: the entry's own
/// InstallLocation; a folder guessed from the uninstaller's path may belong to another program.
fn without_uninstaller(name: &str, command: &str, location: &str) -> Uninstalled {
    let left = own_dir(location).and_then(|d| files_in(&d, &HashSet::new(), u64::MAX));
    let cmd = util::expand_env(command.trim());
    let drive = command_parts(&cmd).and_then(|(exe, _)| Path::new(&exe).ancestors().last().map(Path::to_path_buf)).filter(|d| d.is_absolute() && !d.exists());
    let message = if let Some(l) = &left {
        note_folder(&l.dir);
        tr!("{name} 的卸载程序已经不在了，但它的文件夹 {dir} 里还有 {n} 个文件（{size}）。重新安装一次 {name}，卸载程序就会回来，再点“卸载”就行；它是从游戏平台或启动器装的话，要重新安装的是那个平台", name, dir = l.dir.clone(), n = l.files, size = util::fmt_size(l.size))
    } else if let Some(d) = drive {
        tr!("{name} 的卸载程序在 {drive} 上，但现在读不到 {drive}。如果那是移动硬盘或网络位置，请先接上，再试一次", name, drive = d.display().to_string())
    } else {
        tr!("找不到 {name} 的卸载程序，可能已经被删掉了。重新安装一次 {name}，卸载程序就会回来，再点“卸载”就行；它是从游戏平台或启动器装的话，要重新安装的是那个平台", name)
    };
    Uninstalled { ok: false, message, remaining: vec![], startup: vec![], startable: vec![], leftover: None, folder: left.map(|l| l.dir).unwrap_or_default() }
}

/// Whether the arguments only pass an address to a game platform ("steam://uninstall/570",
/// "uplay://uninstall/720", "com.epicgames.launcher://…"), which asks and uninstalls by itself.
fn platform_command(args: &str) -> bool {
    let a = args.trim().trim_start_matches('"').to_ascii_lowercase();
    a.split_once("://").is_some_and(|(s, _)| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')) && !matches!(s, "http" | "https" | "file" | "ftp")
    })
}

/// Exe and arguments of a command line (`command_parts`), when the exe exists. A bare name
/// (MsiExec.exe) is looked up in System32 only.
fn split_command(cmd: &str, sys32: &Path) -> Option<(PathBuf, String)> {
    let (exe, rest) = command_parts(cmd)?;
    let p = PathBuf::from(exe);
    let p = if p.is_absolute() {
        p
    } else if p.components().count() == 1 {
        sys32.join(p)
    } else {
        return None;
    };
    p.is_file().then(|| (p, rest.trim().to_string()))
}

/// The registry path of an entry's key, and whether it still exists.
fn entry_key(t: &Target) -> (winreg::HKEY, String) {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let hive = if t.scope == "user" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    let base = if t.x86 { apps::UNINSTALL_WOW } else { apps::UNINSTALL };
    (hive, format!(r"{base}\{}", t.key_name))
}

pub(crate) fn entry_exists(t: &Target) -> bool {
    let (hive, path) = entry_key(t);
    winreg::RegKey::predef(hive).open_subkey_with_flags(path, winreg::enums::KEY_READ).is_ok()
}

/// The command line for `spawn_as_user_suspended`. A script is handed to cmd in the form that keeps
/// its quotes ("/s /c" takes off the outermost pair only): left to Windows, one in a folder like
/// "Program Files (x86)" loses them and cmd looks for "C:\Program". (Command does this by itself.)
fn user_command(p: &Plan, sys32: &Path) -> String {
    let line = format!("\"{}\" {}", p.exe.display(), p.args).trim().to_string();
    let script = p.exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));
    if script { format!("\"{}\" /d /s /c \"{line}\"", sys32.join("cmd.exe").display()) } else { line }
}

/// How long a game platform gets to ask the user and remove the game (`platform_command`).
const PLATFORM_WAIT: Duration = Duration::from_secs(5 * 60);

/// How long an uninstaller whose entry is gone may do nothing before RigWise stops waiting for it.
const QUIET: Duration = Duration::from_secs(2 * 60);

/// What the processes of a job have done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Work {
    /// processor time of all of them, in 100 ns
    cpu: u64,
    /// their reads, writes and other file operations (deleting is one of those)
    io: u64,
    /// so many processes were ever in the job
    processes: u32,
}

/// Since when the job has done nothing worth mentioning. A window that only waits still takes a
/// little processor time now and then, so what adds up to less than 0.5 s and 100 file operations
/// counts as nothing; a new process always counts.
struct Quiet {
    since: Instant,
    from: Work,
}

impl Quiet {
    fn new(now: Instant, work: Work) -> Quiet {
        Quiet { since: now, from: work }
    }

    /// Take in what the job has done until `now`: how long it has been quiet.
    fn look(&mut self, now: Instant, work: Work) -> Duration {
        let busy = work.cpu.saturating_sub(self.from.cpu) >= 5_000_000 || work.io.saturating_sub(self.from.io) >= 100 || work.processes != self.from.processes;
        if busy {
            *self = Quiet::new(now, work);
        }
        now.saturating_duration_since(self.since)
    }
}

/// What `run_wait` waits for.
enum Until<'a> {
    /// Everything the uninstaller started has ended, or its entry is gone (the function says so) and
    /// it has been quiet for so long since; at most 2 h.
    Ended(&'a dyn Fn() -> bool, Duration),
    /// The entry is gone, whatever the processes do (`platform_command`); at most `PLATFORM_WAIT`.
    Gone(&'a dyn Fn() -> bool),
}

/// How an uninstaller went: whether everything it started has ended, the exit code of its first
/// process, and whether Windows was asked for administrator rights for it.
#[derive(Debug, PartialEq)]
struct Ran {
    ended: bool,
    code: Option<i32>,
    asked: bool,
}

/// The RigWise.exe that asks for administrator rights (`elevation::ask_admin_helper`).
#[cfg(not(test))]
fn asking_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}
/// A test runner isn't RigWise.exe: the debug build next to it, or the one a live test names.
#[cfg(test)]
fn asking_exe() -> Result<PathBuf, String> {
    std::env::var_os("RIGWISE_ASKING_EXE").map(PathBuf::from).ok_or_else(|| "RIGWISE_ASKING_EXE".into())
}

/// Run an uninstaller in a job object and wait for it (`Until`). One that needs administrator rights
/// it wasn't given is started again through the helper that has Windows ask for them, after `asking`:
/// Windows starts what the user allowed as a child of the helper, in the same job.
fn run_wait(p: &Plan, as_user: bool, temp: Option<&Path>, until: Until, asking: &dyn Fn()) -> Result<Ran, String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAndIoAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION};
    use windows::Win32::System::Threading::{GetExitCodeProcess, ResumeThread, CREATE_SUSPENDED};

    // started in System32, never in its own folder: a process's working folder can't be deleted
    // while it runs, so Copilot 159's uninstaller (Chromium's setup.exe) deleted every file, could
    // not delete its empty Installer folder, which its own first process was waiting in, and ended
    // with 20 (UNINSTALL_FAILED), leaving Copilot\Application\159.0.4402.55\Installer behind
    let sys32 = PathBuf::from(util::windir()).join("System32");
    let dir = sys32.as_path();
    let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let job = crate::elevation::Owned(job);
    // the first process, for its exit code: started with the user's token, or by Command
    let mut first: Option<crate::elevation::Owned> = None;
    let mut child: Option<std::process::Child> = None;
    let mut asked = false;
    let ask_line = |asked: &mut bool| -> Result<(PathBuf, String), String> {
        *asked = true;
        asking();
        Ok((asking_exe()?, crate::elevation::ask_admin_args(crate::elevation::front_window(), &p.exe, &p.args)))
    };
    if as_user {
        use crate::elevation::{SpawnError, spawn_as_user_suspended};
        let started = match spawn_as_user_suspended(&user_command(p, dir), dir) {
            Err(SpawnError::NeedsAdmin) => {
                let (exe, args) = ask_line(&mut asked)?;
                spawn_as_user_suspended(&format!("\"{}\" {args}", exe.display()), dir)
            }
            r => r,
        };
        let (proc, thread) = started.map_err(|e| match e {
            SpawnError::Other(e) => e,
            SpawnError::NeedsAdmin => "740".into(),
        })?;
        if asked {
            crate::elevation::may_come_to_front(proc.0);
        }
        if unsafe { AssignProcessToJobObject(job.0, proc.0) }.is_err() || unsafe { ResumeThread(thread.0) } == u32::MAX {
            let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(proc.0, 1) };
            return Err(tr!("无法启动卸载程序：{e}", e = "job"));
        }
        first = Some(proc);
    } else {
        let start = |exe: &Path, args: &str| {
            let mut cmd = std::process::Command::new(exe);
            cmd.raw_arg(args).current_dir(dir).env_remove("WEBVIEW2_USER_DATA_FOLDER").creation_flags(CREATE_SUSPENDED.0);
            if let Some(t) = temp {
                cmd.env("TEMP", t).env("TMP", t);
            }
            cmd.spawn()
        };
        let c = match start(&p.exe, &p.args) {
            // RigWise itself runs with normal rights
            Err(e) if crate::elevation::needs_admin(&e) => {
                let (exe, args) = ask_line(&mut asked)?;
                start(&exe, &args)
            }
            r => r,
        };
        let c = c.map_err(|e| tr!("无法启动卸载程序：{e}", e))?;
        let h = HANDLE(c.as_raw_handle());
        if asked {
            crate::elevation::may_come_to_front(h);
        }
        if unsafe { AssignProcessToJobObject(job.0, h) }.is_err() || !util::resume_threads(c.id()) {
            let mut c = c;
            let _ = c.kill();
            return Err(tr!("无法启动卸载程序：{e}", e = "job"));
        }
        child = Some(c);
    }
    // what the job has done; None once nothing runs in it any more
    let work = || {
        let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
        let ok = unsafe { QueryInformationJobObject(Some(job.0), JobObjectBasicAndIoAccountingInformation, &mut info as *mut _ as *mut _, std::mem::size_of_val(&info) as u32, None) }.is_ok();
        let (b, io) = (info.BasicInfo, info.IoInfo);
        (ok && b.ActiveProcesses > 0).then(|| Work {
            cpu: (b.TotalUserTime + b.TotalKernelTime) as u64,
            io: io.ReadOperationCount.saturating_add(io.WriteOperationCount).saturating_add(io.OtherOperationCount),
            processes: b.TotalProcesses,
        })
    };
    let start = Instant::now();
    // counted from when the entry was first seen gone
    let mut quiet: Option<Quiet> = None;
    let ended = loop {
        let limit = match until {
            Until::Gone(gone) => {
                if gone() {
                    break true;
                }
                PLATFORM_WAIT
            }
            Until::Ended(gone, longest) => {
                let Some(w) = work() else { break true };
                let now = Instant::now();
                if !gone() {
                    quiet = None;
                } else if quiet.get_or_insert_with(|| Quiet::new(now, w)).look(now, w) >= longest {
                    break false;
                }
                Duration::from_secs(2 * 3600)
            }
        };
        if start.elapsed() > limit {
            break false;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let code = match (child.as_mut(), &first) {
        (Some(c), _) => c.try_wait().ok().flatten().and_then(|s| s.code()),
        (None, Some(h)) => {
            let mut code = 0u32;
            // 259 = STILL_ACTIVE
            unsafe { GetExitCodeProcess(h.0, &mut code) }.ok().map(|_| code as i32).filter(|&c| c != 259)
        }
        (None, None) => None,
    };
    if let Some(e) = code.filter(|_| asked).and_then(crate::elevation::ask_admin_failure) {
        // with the user's rights the caller words it
        return Err(if as_user { e } else { tr!("无法启动卸载程序：{e}", e) });
    }
    Ok(Ran { ended, code, asked })
}

/// Uninstall one program of the installed list with its own uninstaller (see the module comment). An
/// error when the uninstaller didn't run; one that ran and left the program there is `ok` false.
pub fn uninstall(t: &Target, rep: &Reporter) -> Result<Uninstalled, String> {
    uninstall_report(t, rep, &t.key_name, false)
}

/// `uninstall`, with its progress reported under `item` (the update row of 卸载旧版并装上新版).
pub fn uninstall_as(t: &Target, rep: &Reporter, item: &str) -> Result<String, String> {
    uninstall_report(t, rep, item, false).and_then(Uninstalled::message)
}

/// `uninstall_as` for a program the user has confirmed in RigWise's own question.
pub fn uninstall_confirmed(t: &Target, rep: &Reporter, item: &str) -> Result<String, String> {
    uninstall_report(t, rep, item, true).and_then(Uninstalled::message)
}

impl Uninstalled {
    /// Only the message, an error when the program is still there.
    fn message(self) -> Result<String, String> {
        if self.ok { Ok(self.message) } else { Err(self.message) }
    }
}

/// An MSI product without Windows Installer's own "are you sure": a progress window only. /norestart
/// belongs to it, since /passive alone restarts the PC when the product asks for it.
fn quiet(p: Plan) -> Plan {
    if p.msi { Plan { args: format!("{} /passive /norestart", p.args), ..p } } else { p }
}

fn uninstall_report(t: &Target, rep: &Reporter, item: &str, confirmed: bool) -> Result<Uninstalled, String> {
    let r = uninstall_entry(t, rep, item, confirmed);
    if let Err(e) = r.as_ref().map_err(|e| e.as_str()) && e != "NEED_ADMIN" {
        log(&format!("uninstall {}: {e}", t.key_name));
    }
    r
}

fn uninstall_entry(t: &Target, rep: &Reporter, item: &str, confirmed: bool) -> Result<Uninstalled, String> {
    use winreg::RegKey;
    let list = apps::installed_apps();
    let app = list
        .iter()
        .find(|a| a.key_name == t.key_name && a.scope == t.scope && a.x86 == t.x86)
        .ok_or_else(|| tr!("找不到这个软件了，请重新扫描"))?;
    let name = app.name.clone();
    // the program's folder, read now: the entry is gone afterwards. Not the platform's own folder,
    // which stands in for a game's when the entry names none
    let borrowed = apps::borrowed_dir(app);
    let own = if borrowed { None } else { own_dir(&app.dir) };
    // the same rule as the registry page's, except that it doesn't read the user's 32-bit view
    if app.gone && !(app.x86 && app.scope == "user") {
        return Err(tr!("找不到 {name} 的卸载程序，可能已经被删掉了。这条残留记录可以在“注册表”页清掉", name));
    }
    if !app.removable {
        return Err(tr!("{name} 不能在这里卸载", name));
    }
    let (hive, path) = entry_key(t);
    let k = RegKey::predef(hive).open_subkey_with_flags(&path, winreg::enums::KEY_READ).map_err(|_| tr!("找不到这个软件了，请重新扫描"))?;
    let command = apps::reg_str(&k, "UninstallString");
    let Some(p) = plan(&command, apps::reg_u32(&k, "WindowsInstaller") == 1, &t.key_name) else {
        log(&format!("uninstall {name}: can't run {command}"));
        if !uninstaller_gone(&command) {
            return Err(tr!("机灵运行不了 {name} 的卸载命令。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name));
        }
        let r = without_uninstaller(&name, &command, &app.location);
        log(&format!("uninstall {name}: {}", r.message));
        return Ok(r);
    };
    let admin = util::is_admin();
    let user_entry = t.scope == "user";
    if !user_entry && !admin {
        return Err("NEED_ADMIN".into());
    }
    // a machine-wide entry runs its uninstaller elevated only when no normal-rights program could
    // have swapped that exe or put a DLL beside it; one in a folder users can write (Steam's, whose
    // games all uninstall through steam.exe) runs with the user's normal rights instead
    let dir = p.exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let doubt = hosted_doubt(&p, &at_path);
    let mut exposed = admin && !user_entry && (!locked(&p.exe) || doubt.is_some());
    let dir = doubt.as_ref().map_or(dir, PathBuf::from);
    // a wrapper that only hands the uninstall to an installed MSI product: Windows Installer does
    // it from its own admin-only cache instead, elevated
    let p = match if exposed { msi_instead(&p, machine_msi) } else { None } {
        Some(m) => {
            log(&tr!("卸载 {name}：卸载程序 {exe} 所在的文件夹普通程序也能改，改用 Windows Installer 卸载它指向的安装包 {code}", name, exe = p.exe.display().to_string(), code = m.args.trim_start_matches("/X").to_string()));
            exposed = false;
            m
        }
        None => p,
    };
    let p = if confirmed { quiet(p) } else { p };
    if exposed {
        let command = format!("{} {}", p.exe.display(), p.args);
        log(&match &doubt {
            Some(what) => format!("uninstall {name}: {command} runs with normal rights only, nothing vouches for {what}"),
            None => tr!("卸载 {name}：卸载程序 {exe} 所在的文件夹普通程序也能改，只用普通权限运行它", name, exe = command),
        });
    }
    // a per-user entry runs with the user's normal rights (see the module comment)
    let as_user = (user_entry && admin) || exposed;
    let temp = if admin && !as_user {
        let base = util::private_dir().ok_or_else(|| tr!("机灵自己的数据文件夹权限没设置好"))?;
        let d = util::installer_temp(&base.join(format!("uninstall-{}", util::stamp_ms())));
        if !d.is_dir() {
            return Err(tr!("无法启动卸载程序：{e}", e = d.display().to_string()));
        }
        Some(d)
    } else {
        None
    };
    log(&tr!("卸载 {name}：{exe} {args}", name, exe = p.exe.display().to_string(), args = p.args.clone()));
    let platform = platform_command(&p.args);
    let wait_min = PLATFORM_WAIT.as_secs() / 60;
    if platform {
        rep.send(item, "install", &tr!("{name} 由它的游戏平台卸载：请在平台的窗口里确认，机灵最多等 {n} 分钟", name, n = wait_min));
    } else if confirmed && p.msi {
        rep.send(item, "install", &tr!("Windows 正在卸载 {name}", name));
    } else {
        rep.send(item, "install", &tr!("{name} 的卸载程序已经打开：请在它的窗口里按提示操作，机灵会等它结束", name));
    }
    let queued_before = pending_deletes();
    let started_before = crate::startup::snapshot_all();
    let entry_gone = || !entry_exists(t);
    let asking = || {
        log(&format!("uninstall {name}: its uninstaller needs administrator rights, so Windows asks for them (UAC)"));
        rep.send(item, "install", &tr!("{name} 的卸载程序要管理员权限：请在 Windows 的弹窗里点“是”，再在它的窗口里按提示操作，机灵会等它结束", name));
    };
    let until = if platform { Until::Gone(&entry_gone) } else { Until::Ended(&entry_gone, QUIET) };
    let r = run_wait(&p, as_user, temp.as_deref(), until, &asking);
    let queued_after = pending_deletes();
    // one still open may be running from it (`installer_temp` sweeps it later)
    if let Some(d) = temp.as_deref().filter(|_| r.as_ref().map_or(true, |r| r.ended)) {
        let _ = std::fs::remove_dir_all(d);
    }
    let Ran { ended, code, asked } = r.map_err(|e| {
        if exposed {
            tr!("{name} 的卸载程序放在普通程序也能改动的文件夹里（{dir}），为了安全机灵只用普通权限运行它，但它没能启动（它可能要管理员权限）：{e}。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name, dir = dir.display().to_string(), e)
        } else if as_user {
            tr!("{name} 是只给你这个账户装的软件，要用普通权限卸载，但没能启动：{e}。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name, e)
        } else {
            e
        }
    })?;
    let started_after = crate::startup::snapshot_after(&started_before, crate::startup::snapshot_all);
    let startup = crate::startup::switched_on(&started_before, &started_after);
    let startable = crate::startup::startable(&started_before, &started_after);
    if !startup.is_empty() || !startable.is_empty() {
        let list = startup.iter().map(|s| format!("{} ({}{})", s.name, s.id, if s.again { ", was off" } else { "" })).collect::<Vec<_>>().join(", ");
        log(&format!("uninstall {name}: starts with Windows now, not before: [{list}]; services from disabled to manual: [{}]", startable.join(", ")));
    }
    for (when, s) in [("before", &started_before), ("after", &started_after)] {
        if !s.unread.is_empty() {
            log(&format!("uninstall {name}: startup items not read {when} it: {}", s.unread.join(", ")));
        }
    }
    let gone = !entry_exists(t);
    let now = if gone { apps::installed_apps() } else { vec![] };
    let remaining = same_name(&now, &name, t);
    let done = gone || matches!(code, Some(3010) | Some(1641));
    let left = if done {
        let skip: Vec<PathBuf> = [Some(PathBuf::from(util::windir())), util::private_dir()].into_iter().flatten().collect();
        at_restart(&queued_before, &queued_after, &skip)
    } else {
        AtRestart::default()
    };
    if gone && remaining.is_empty() && !borrowed {
        // what its own uninstaller left behind is looked for on the 卸载软件 page (leftovers.rs),
        // with the queued folders that will stay; not when only a side record went and the
        // program stays (GameFirst): its folder is no leftover
        let stays: Vec<PathBuf> = left.stays.iter().map(|(d, _)| d.clone()).collect();
        crate::leftovers::remember(app, (!p.msi && !platform).then_some(p.exe.as_path()), &stays);
    }
    let msg = if !remaining.is_empty() {
        let others: Vec<String> = remaining
            .iter()
            .filter_map(|r| now.iter().find(|a| a.key_name == r.key_name && a.scope == r.scope && a.x86 == r.x86))
            .map(|a| if a.version.is_empty() { a.name.clone() } else { format!("{} {}", a.name, a.version) })
            .collect();
        tr!("{name} 的这条安装记录已经删掉了，但已安装列表里还有 {others}：刚才那条可能只是附带的记录，程序本身还在。要卸载它，请再卸载列表里剩下的那一条", name, others = others.join(&tr!("、")))
    } else if gone && !ended {
        tr!("{name} 已经卸载。它的卸载程序还没退出，但已经没有动静，机灵不再等它：窗口还开着的话可以关掉，关不掉就重启电脑", name)
    } else if gone {
        tr!("{name} 已经卸载", name)
    } else if platform {
        tr!("等了 {n} 分钟，{name} 还在已安装列表里。如果游戏平台还在卸载，等它卸完再重新扫描就行；没有确认的话，这次什么都没有卸载", n = wait_min, name)
    } else if !ended {
        tr!("等了 2 小时卸载程序还没结束，机灵不再等了。{name} 还在已安装列表里", name)
    } else if matches!(code, Some(1602) | Some(1223)) {
        tr!("卸载已取消，{name} 还在", name)
    } else if matches!(code, Some(3010) | Some(1641)) {
        tr!("{name} 要重启电脑后才能卸载干净", name)
    } else if exposed && !asked {
        tr!("{name} 还在已安装列表里。机灵没法确认它卸载时运行的文件都是普通程序改不了的，为了安全只用普通权限运行了它，可能因此没卸掉（也可能是在它的窗口里取消了）。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name)
    } else {
        tr!("卸载程序已经结束，但 {name} 还在已安装列表里：可能是在它的窗口里取消了，或者要重启电脑后才能删完", name)
    };
    let msg = if done {
        if !left.paths.is_empty() {
            let shown: Vec<String> = left.paths.iter().take(30).map(|p| p.display().to_string()).collect();
            log(&tr!("卸载 {name}：卸载程序排进了下次重启时删除的清单：{paths}", name, paths = shown.join(" | ")));
        }
        restart_note(msg, &left)
    } else {
        msg
    };
    log(&tr!("卸载 {name}：{msg}（返回 {code}）", name, msg = msg.clone(), code = code.map(|c| c.to_string()).unwrap_or_else(|| "-".into())));
    let leftover = if done {
        // a side record removed while the program stays (`remaining`), or a folder another entry
        // still uses, is no leftover of an uninstalled program
        let in_use = |d: &Path| {
            let dl = lower(d);
            now.iter().filter_map(|a| own_dir(&a.dir)).any(|o| inside(&lower(&o), &dl) || inside(&dl, &lower(&o)))
        };
        let leftover = if gone && remaining.is_empty() {
            own.as_deref().filter(|d| !in_use(d)).and_then(|d| leftover(d, &queued_after.iter().map(|s| s.to_lowercase()).collect()))
        } else {
            None
        };
        if let Some(l) = &leftover {
            let (dir, n, size) = (l.dir.clone(), l.files, util::fmt_size(l.size));
            log(&if l.at_restart {
                tr!("卸载 {name}：{dir} 里还剩 {n} 个文件（{size}），重启电脑时会删掉", name, dir, n, size)
            } else {
                tr!("卸载 {name}：{dir} 里还剩 {n} 个文件（{size}）", name, dir, n, size)
            });
            note_folder(&l.dir);
        }
        leftover
    } else {
        None
    };
    Ok(Uninstalled { ok: done, message: msg, remaining, startup, startable, leftover, folder: String::new() })
}

// ------------------------------------------------------------------ deletes left for the restart

const SESSION_MANAGER: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";

/// The paths a PendingFileRenameOperations value deletes at the next restart. The value is a
/// REG_MULTI_SZ of pairs (source, destination); an empty destination means delete (MoveFileEx
/// with MOVEFILE_DELAY_UNTIL_REBOOT and no new name), a destination means rename, which is left
/// out here. Destinations are empty strings inside the list, so it is split by hand: reading it
/// as an ordinary multi-string drops them and pairs the rest wrongly. Sources are NT paths
/// ("\??\C:\…"); on Windows 11 26300 most also start with "*1" or "*2" (seen on the 8700G,
/// meaning not documented).
fn parse_pending(data: &[u16]) -> Vec<String> {
    let text = String::from_utf16_lossy(data);
    let mut parts = text.split('\0');
    let mut out = Vec::new();
    while let (Some(src), Some(dst)) = (parts.next(), parts.next()) {
        if src.is_empty() {
            break; // the list's terminating empty string
        }
        if dst.is_empty() {
            let s = src.strip_prefix('*').map(|r| r.trim_start_matches(|c: char| c.is_ascii_digit())).unwrap_or(src);
            out.push(s.strip_prefix(r"\??\").unwrap_or(s).to_string());
        }
    }
    out
}

/// Everything Windows deletes at the next restart, from both values Session Manager reads.
/// Everyone may read that key, so this works with normal rights too.
fn pending_deletes() -> Vec<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    let Ok(k) = winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(SESSION_MANAGER, KEY_READ) else {
        return Vec::new();
    };
    ["PendingFileRenameOperations", "PendingFileRenameOperations2"]
        .iter()
        .filter_map(|v| k.get_raw_value(v).ok())
        .flat_map(|r| parse_pending(&r.bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>()))
        .collect()
}

/// What an uninstaller left for the next restart.
#[derive(Debug, Default, PartialEq)]
struct AtRestart {
    /// The new entries of the delete list, each once.
    paths: Vec<PathBuf>,
    /// Files among them that are still there now, and their size.
    files: usize,
    bytes: u64,
    /// Folders among them.
    dirs: usize,
    /// The outermost queued folders that will stay, with the size of the files in them that
    /// nothing queued: Windows deletes a folder at restart only when it is empty (MoveFileEx's
    /// documentation), and CCleaner 7's uninstaller queued C:\ProgramData\Piriform and its
    /// folders but not the 12 MB of logs in Icarus\Logs (8700G, 2026-12-19).
    stays: Vec<(PathBuf, u64)>,
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// `p` is `dir` or inside it (case-insensitive, whole components).
fn inside(p: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('\\');
    p == dir || p.strip_prefix(dir).is_some_and(|r| r.starts_with('\\'))
}

/// Entries added to the delete list while the uninstaller ran (`before` / `after`), measured now.
/// Left out: Windows' own folders and RigWise's private one (`skip`: driver store, temp files of
/// Windows itself, the uninstaller's TEMP) and Windows Installer's rollback files in X:\Config.Msi.
fn at_restart(before: &[String], after: &[String], skip: &[PathBuf]) -> AtRestart {
    let old: HashSet<String> = before.iter().map(|s| s.to_lowercase()).collect();
    let skip: Vec<String> = skip.iter().map(|p| lower(p)).collect();
    let mut seen = HashSet::new();
    let paths: Vec<PathBuf> = after
        .iter()
        .filter(|s| {
            let l = s.to_lowercase();
            let msi = l.get(1..).is_some_and(|r| inside(r, ":\\config.msi"));
            !old.contains(&l) && !msi && !skip.iter().any(|d| inside(&l, d)) && seen.insert(l)
        })
        .map(PathBuf::from)
        .collect();
    let queued: HashSet<String> = paths.iter().map(|p| lower(p)).collect();
    let mut r = AtRestart { paths, ..Default::default() };
    let mut staying: Vec<(PathBuf, u64)> = Vec::new();
    for p in &r.paths {
        let Ok(m) = std::fs::symlink_metadata(p) else { continue }; // gone already
        if m.is_dir() && system_folder(p) {
            continue; // never empty, so never deleted, and never one to delete by hand
        }
        if m.is_dir() {
            r.dirs += 1;
            if let Some(bytes) = not_queued(p, &queued) {
                staying.push((p.clone(), bytes));
            }
        } else {
            r.files += 1;
            r.bytes += m.len();
        }
    }
    r.stays = staying
        .iter()
        .filter(|(p, _)| !staying.iter().any(|(q, _)| q != p && inside(&lower(p), &lower(q))))
        .cloned()
        .collect();
    r
}

/// A folder of Windows or one that holds every program's or user's files: Program Files, Common
/// Files, ProgramData, the profile and its AppData roots, a drive's root, or a folder above one of
/// them (C:\Users). CCleaner 7's uninstaller queues every folder up the way for deletion, these
/// too (9800X3D, 2026-12-20: C:\ProgramData, C:\Program Files, C:\Program Files\Common Files),
/// and before this the result said C:\ProgramData "will still hold 10.65 GB … delete it by hand".
fn system_folder(p: &Path) -> bool {
    let s = p.to_string_lossy();
    if apps::is_shared_dir(&s) {
        return true;
    }
    let l = lower(p);
    ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "CommonProgramFiles", "CommonProgramFiles(x86)", "USERPROFILE", "PUBLIC", "LOCALAPPDATA", "APPDATA"]
        .iter()
        .map(|v| util::env(v).to_lowercase())
        .filter(|v| !v.is_empty())
        .any(|v| inside(&v, &l))
}

/// Some(size of the files nothing queued) when `dir` holds anything that isn't on the delete
/// list, so it can't be deleted at the restart; None when everything in it is queued (or it can't
/// be read: then nothing is claimed). Links are not followed; at most 50 000 entries are looked at.
fn not_queued(dir: &Path, queued: &HashSet<String>) -> Option<u64> {
    let (mut left, mut bytes, mut n) = (false, 0u64, 0usize);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            n += 1;
            if n > 50_000 {
                return left.then_some(bytes);
            }
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            let mine = queued.contains(&lower(&p));
            if !mine {
                left = true;
            }
            if ft.is_dir() && !ft.is_symlink() {
                stack.push(p);
            } else if !mine {
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    left.then_some(bytes)
}

/// The uninstall result with what waits for the restart.
fn restart_note(msg: String, r: &AtRestart) -> String {
    let mut msg = msg;
    if r.files > 0 {
        msg = tr!("{msg}。卸载程序还安排了 {n} 个文件（{size}）在下次重启电脑时删除", msg, n = r.files, size = util::fmt_size(r.bytes));
    } else if r.dirs > 0 {
        msg = tr!("{msg}。卸载程序还安排了 {n} 个文件夹在下次重启电脑时删除", msg, n = r.dirs);
    }
    if let Some((dir, _)) = r.stays.first() {
        let size = util::fmt_size(r.stays.iter().map(|(_, b)| b).sum());
        let dir = dir.display().to_string();
        msg = if r.stays.len() == 1 {
            tr!("{msg}。不过重启后 {dir} 还会留下 {size}：卸载程序没有安排删除里面的这些文件，不空的文件夹 Windows 也不会删，可以手动删掉", msg, dir, size)
        } else {
            tr!("{msg}。不过重启后 {dir} 等 {n} 个文件夹还会留下 {size}：卸载程序没有安排删除里面的这些文件，不空的文件夹 Windows 也不会删，可以手动删掉", msg, dir, n = r.stays.len(), size)
        };
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PendingFileRenameOperations as Windows 11 26340 writes it (CCleaner's uninstaller queued
    /// these, 2026-12-19): deletes have an empty target, a rename a "!\??\" one.
    #[test]
    fn pending_deletes_parse() {
        let v = "*1\\??\\C:\\Program Files\\Common Files\\Piriform\\Icarus\\piriform-ccl\\icarus.exe.to_delete.1797665569\0\0\\??\\C:\\old.dll\0!\\??\\C:\\new.dll\0*2\\??\\C:\\WINDOWS\\SystemTemp\\error_codes.json\0\0";
        let words: Vec<u16> = v.encode_utf16().collect();
        let p: HashSet<String> = parse_pending(&words).iter().map(|s| s.to_lowercase()).collect();
        assert!(p.contains(r"c:\program files\common files\piriform\icarus\piriform-ccl\icarus.exe.to_delete.1797665569"));
        assert!(p.contains(r"c:\windows\systemtemp\error_codes.json"));
        assert!(!p.contains(r"c:\old.dll"), "a rename is no delete");
        assert_eq!(p.len(), 2);
    }

    /// Callers that want only a message (updates, 系统精简) get an error when the program is still there.
    /// Where an entry whose uninstaller is gone leads: to its folder while that is there.
    #[test]
    fn a_missing_uninstaller_names_the_folder() {
        let d = std::env::temp_dir().join(format!("rw-no-uninst-{}", std::process::id()));
        let (game, platform) = (d.join("Some Game"), d.join("Platform"));
        std::fs::create_dir_all(game.join("data")).unwrap();
        // a platform's game as it registers itself: forward slashes, the platform's exe with arguments
        let command = format!("\"{}\" --uninstall-product=some_game", platform.join("Services.exe").display());
        let location = format!("{}/", game.display().to_string().replace('\\', "/"));
        assert!(uninstaller_gone(&command));
        let r = without_uninstaller("G", &command, &location);
        assert!(!r.ok && r.folder.is_empty() && r.leftover.is_none(), "an empty folder isn't named: {r:?}");
        std::fs::write(game.join("data").join("a.bin"), [0u8; 3000]).unwrap();
        let r = without_uninstaller("G", &command, &location);
        assert_eq!(r.folder, game.display().to_string());
        assert!(!r.ok && r.message.contains(&r.folder) && r.message.contains("3 KB"), "{}", r.message);
        assert!(NOTED.lock().unwrap().contains(&r.folder), "显示 may open it");
        // no folder in the entry: none is guessed from the platform's
        std::fs::create_dir_all(&platform).unwrap();
        std::fs::write(platform.join("other.dll"), "x").unwrap();
        let none = without_uninstaller("G", &command, "");
        assert!(none.folder.is_empty() && !none.message.contains("Platform"), "{}", none.message);
        // a drive that isn't there now
        let free = ('D'..='Z').rev().map(|c| format!("{c}:\\")).find(|r| !Path::new(r).exists()).unwrap();
        let away = without_uninstaller("G", &format!("{free}G\\uninst.exe /S"), &format!("{free}G"));
        assert!(away.folder.is_empty() && away.message.contains(&free), "{}", away.message);
        for r in [&none, &away] {
            assert!(!r.message.contains("注册表"), "{}", r.message);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same through a made-up entry of this user, beside what the registry page lists. Nothing is run or
    /// deleted but the test's own entry and folder.
    #[test]
    #[ignore]
    fn live_missing_uninstaller() {
        let key = format!("RigWiseTestGame{}", std::process::id());
        let path = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{key}");
        let d = std::env::temp_dir().join(&key);
        let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let (k, _) = hkcu.create_subkey(&path).unwrap();
        k.set_value("DisplayName", &key).unwrap();
        k.set_value("UninstallString", &format!("\"{}\" --uninstall", d.join("Platform").join("Services.exe").display())).unwrap();
        let t = Target { key_name: key.clone(), scope: "user".into(), x86: false };
        let try_it = |what: &str, location: &str| {
            k.set_value("InstallLocation", &location).unwrap();
            let listed = crate::registry::scan(&crate::settings::Settings::default()).iter().any(|i| i.key.ends_with(&key));
            let r = uninstall(&t, &Reporter::silent("uninstall"));
            println!("{what}\n  registry page lists it: {listed}\n  {r:?}");
            (listed, r)
        };
        let game = d.join("Some Game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("a.bin"), [0u8; 3000]).unwrap();
        let slashes = game.display().to_string().replace('\\', "/");
        let there = try_it("the folder is there", &slashes);
        let none = try_it("no folder named", "");
        std::fs::remove_dir_all(&d).unwrap();
        let gone = try_it("the folder is gone too", &game.display().to_string());
        let gone_slashes = try_it("the same, with forward slashes", &slashes);
        let _ = hkcu.delete_subkey_all(&path);
        assert!(!there.0 && there.1.is_ok_and(|r| !r.ok && r.folder == game.display().to_string()));
        assert!(!none.0 && none.1.is_ok_and(|r| !r.ok && r.folder.is_empty()));
        for g in [gone, gone_slashes] {
            assert!(g.0 && g.1.is_err_and(|e| e.contains("注册表")), "only an entry the registry page lists leads there");
        }
    }

    #[test]
    fn program_still_there_is_an_error() {
        let r = |ok| Uninstalled { ok, message: "M".into(), remaining: vec![], startup: vec![], startable: vec!["Print Service".into()], leftover: None, folder: String::new() };
        assert_eq!(r(true).message(), Ok("M".into()));
        assert_eq!(r(false).message(), Err("M".into()));
    }

    #[test]
    fn leftover_folder() {
        let pf = util::env("ProgramFiles");
        assert!(own_dir(&format!(r"{pf}\MATLAB\R2025b")).is_some());
        assert!(own_dir(r#""C:\Program Files\Tencent\Weixin""#).is_some(), "quoted, as WeChat writes it");
        assert!(own_dir(&pf).is_none(), "Program Files itself");
        assert!(own_dir(&format!(r"{pf}\")).is_none());
        assert!(own_dir(&format!(r"{}\System32", util::windir())).is_none());
        assert!(own_dir(r"C:\ProgramData\Package Cache\{45e335f3-c807-43b8-9ed1-43666cfcf939}").is_none());
        assert!(own_dir(r"C:\Program Files (x86)\InstallShield Installation Information\{e6b22324-e9fb-44d0-90db-c5448717f39f}").is_none());
        assert!(own_dir("").is_none());
        assert!(own_dir("relative\\dir").is_none());

        let d = std::env::temp_dir().join(format!("rigwise leftover {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("bin").join("win64")).unwrap();
        std::fs::create_dir_all(d.join("empty")).unwrap();
        assert_eq!(leftover(&d, &HashSet::new()), None, "only empty folders: no note");
        std::fs::write(d.join("bin").join("win64").join("a.dll"), [0u8; 1000]).unwrap();
        std::fs::write(d.join("VersionInfo.xml"), [0u8; 24]).unwrap();
        let l = leftover(&d, &HashSet::new()).unwrap();
        assert_eq!((l.files, l.size, l.at_restart), (2, 1024, false));
        // all of them queued for the restart; one of them only is not enough
        let one: HashSet<String> = [d.join("VersionInfo.xml").to_string_lossy().to_lowercase()].into();
        assert!(!leftover(&d, &one).unwrap().at_restart);
        let both: HashSet<String> = [d.join("VersionInfo.xml"), d.join("bin").join("win64").join("a.dll")].iter().map(|p| p.to_string_lossy().to_lowercase()).collect();
        assert!(leftover(&d, &both).unwrap().at_restart);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn uninstall_commands() {
        let sys32 = PathBuf::from(util::windir()).join("System32");
        let msiexec = sys32.join("msiexec.exe");
        let guid = "{5FCE6D76-F5DC-37AB-B2B8-22AB8CEDB1D4}";
        // an MSI product: /X with the product code, whatever the entry says
        assert_eq!(plan(&format!("MsiExec.exe /I{guid}"), true, guid), Some(Plan { exe: msiexec.clone(), args: format!("/X{guid}"), msi: true }));
        assert_eq!(plan(&format!("MsiExec.exe /X{}", guid.to_lowercase()), false, "Some App"), Some(Plan { exe: msiexec.clone(), args: format!("/X{guid}"), msi: true }));
        assert_eq!(plan("MsiExec.exe /X", false, "Some App"), None);
        // a quoted exe with arguments, and one with %SystemRoot%
        let cmd = sys32.join("cmd.exe");
        let quoted = format!("\"{}\" /c echo", cmd.display());
        assert_eq!(plan(&quoted, false, "x"), Some(Plan { exe: cmd.clone(), args: "/c echo".into(), msi: false }));
        // confirmed already: no second question, and never a restart by itself; others as written
        assert_eq!(quiet(plan(&format!("MsiExec.exe /I{guid}"), true, guid).unwrap()), Plan { exe: msiexec.clone(), args: format!("/X{guid} /passive /norestart"), msi: true });
        assert_eq!(quiet(plan(&quoted, false, "x").unwrap()), Plan { exe: cmd.clone(), args: "/c echo".into(), msi: false });
        assert_eq!(plan(r"%SystemRoot%\System32\cmd.exe /c echo", false, "x").map(|p| p.args), Some("/c echo".into()));
        // unquoted with spaces: up to ".exe", never a shorter planted name
        let dir = std::env::temp_dir().join(format!("rigwise uninstall {}", std::process::id()));
        std::fs::create_dir_all(dir.join("My Game")).unwrap();
        let real = dir.join("My Game").join("unins000.exe");
        std::fs::write(&real, b"x").unwrap();
        std::fs::write(dir.join("My.exe"), b"x").unwrap();
        let p = plan(&format!("{} /SILENT", real.display()), false, "x").unwrap();
        assert_eq!((p.exe, p.args.as_str()), (real.clone(), "/SILENT"));
        // missing uninstaller, relative paths, nothing at all
        assert_eq!(plan(r"C:\Nowhere\uninst.exe", false, "x"), None);
        assert_eq!(plan(r"tools\uninst.exe", false, "x"), None);
        assert_eq!(plan("", false, "x"), None);
        // without ".exe": Windows Installer, and a script; any other host is left to Windows
        assert_eq!(plan(&format!("MsiExec /X{guid}"), false, "Some App"), Some(Plan { exe: msiexec.clone(), args: format!("/X{guid}"), msi: true }));
        let script = dir.join("My Game").join("remove me.bat");
        std::fs::write(&script, b"x").unwrap();
        assert_eq!(plan(&format!("{} /all", script.display()), false, "x"), Some(Plan { exe: script.clone(), args: "/all".into(), msi: false }));
        let shield = r#"RunDll32 C:\PROGRA~2\COMMON~1\INSTAL~1\PROFES~1\RunTime\11\00\Intel32\Ctor.dll,LaunchSetup "C:\Program Files (x86)\InstallShield Installation Information\{0}\Setup.exe" -l0x9 -removeonly"#;
        // Windows' own rundll32 carries it out
        let rundll = PathBuf::from(util::windir()).join("System32").join("rundll32.exe");
        if rundll.is_file() {
            assert_eq!(plan(shield, false, "x").map(|p| p.exe), Some(rundll.clone()));
        }
        // what is there; others may change what is in C:\Open and on D:, and C:\Program Files itself
        // doesn't pass either (users may create folders in C:\)
        let files = [
            r"C:\PROGRA~2\COMMON~1\INSTAL~1\PROFES~1\RunTime\11\00\Intel32\Ctor.dll", r"C:\Program Files (x86)\InstallShield Installation Information\{0}\Setup.exe",
            r"C:\Program Files (x86)\My App\x.inf", r"C:\Program Files\Lenovo\HOTKEY\cleanup.dll", r"C:\Program Files\Lenovo\HOTKEY\tphk_tp.inf",
            r"C:\Windows\System32\advpack.dll", r"C:\Windows\System32\setupapi.dll", r"C:\Windows\System32\dfshim.dll", r"C:\Windows\INF\x.inf",
            r"C:\Open\a.dll", r"C:\Open\a b.dll", r"C:\Safe\a.dll", r"C:\Safe\b", r"C:\Safe\b c.exe", r"C:\Safe\My App\a.dll", r"D:\Setup files\Setup.exe", r"D:\x.iss", r"D:\x", r"D:\x y.iss",
        ];
        let folders = [r"C:\Program Files", r"C:\Safe\data", r"D:\Setup"];
        let at = |p: &Path| {
            let p = p.to_string_lossy().replace(&util::windir(), r"C:\Windows");
            let is = |l: &[&str]| l.iter().any(|f| f.eq_ignore_ascii_case(&p));
            (is(&files) || is(&folders)).then(|| (is(&files), !p.starts_with(r"C:\Open") && !p.starts_with(r"D:\") && p != r"C:\Program Files"))
        };
        let doubt = |host: &str, args: &str| hosted_doubt(&Plan { exe: PathBuf::from(host), args: args.into(), msi: false }, &at);
        let r32 = "C:\\Windows\\System32\\rundll32.exe";
        assert_eq!(doubt(r32, shield.split_once(' ').unwrap().1), None);
        assert_eq!(doubt(r32, "advpack.dll,LaunchINFSection C:\\Windows\\INF\\x.inf,Uninstall"), None);
        assert_eq!(doubt(r32, "C:\\Open\\a.dll,Go").as_deref(), Some("C:\\Open\\a.dll"));
        assert_eq!(doubt(r32, "\"C:\\Open\\a b.dll\",Go").as_deref(), Some("C:\\Open\\a b.dll"));
        assert_eq!(doubt(r32, "C:\\Safe\\a.dll,Go \"D:\\Setup files\\Setup.exe\" -x").as_deref(), Some("D:\\Setup files\\Setup.exe"));
        assert_eq!(doubt(r32, "C:\\Safe\\a.dll,Go -f D:\\x.iss").as_deref(), Some("D:\\x.iss"));
        assert!(doubt(r32, "C:\\Safe\\a.dll,Go -fD:\\x.iss").is_some() && doubt(r32, "sub\\a.dll,Go").is_some() && doubt(r32, "C:\\Safe\\a.dll,Go \\\\pc\\s\\x").is_some());
        assert!(doubt("C:\\Windows\\System32\\cmd.exe", "/c C:\\Safe\\x.bat").is_some());
        // the DLL's quotes don't turn those after it round, and a path without quotes may have spaces
        assert_eq!(doubt(r32, r#""C:\Safe\a.dll",Uninstall "C:\Safe\b c.exe" /S "C:\Safe\data""#), None);
        assert_eq!(doubt(r32, r#""C:\Safe\a.dll",Uninstall "D:\Setup files\Setup.exe""#).as_deref(), Some(r"D:\Setup files\Setup.exe"));
        assert_eq!(doubt(r32, r#""C:\Program Files\Lenovo\HOTKEY\cleanup.dll",InfUninstallEx DefaultUninstall 132 C:\Program Files\Lenovo\HOTKEY\tphk_tp.inf"#), None);
        assert_eq!(doubt(r32, r"setupapi.dll,InstallHinfSection DefaultUninstall 132 C:\Program Files (x86)\My App\x.inf"), None);
        assert_eq!(doubt(r32, r"setupapi.dll,InstallHinfSection DefaultUninstall 132 C:\Gone App\x.inf").as_deref(), Some(r"C:\Gone"));
        assert_eq!(doubt(r32, r"C:\Safe\a.dll,Go C:\Safe\b c.exe -x"), None);
        assert_eq!(doubt(r32, r"C:\Safe\a.dll,Go C:\Safe\b c.exe -x D:\Setup files\Setup.exe").as_deref(), Some(r"D:\Setup files\Setup.exe"));
        // the shorter file could be what is started
        assert_eq!(doubt(r32, r"C:\Safe\a.dll,Go D:\x y.iss").as_deref(), Some(r"D:\x"));
        // rundll32 itself ends a DLL without quotes at the first space
        assert_eq!(doubt(r32, r"C:\Safe\My App\a.dll,Go").as_deref(), Some(r"C:\Safe\My.dll"));
        assert_eq!(doubt(r32, "dfshim.dll,ShArpMaintain X.application, Culture=neutral, PublicKeyToken=0123"), None);
        assert!(doubt(r"C:\Program Files\Java\jre\bin\javaw.exe", r#"-jar "C:\Safe\un.jar""#).is_some());
        assert_eq!(doubt("C:\\Safe\\unins000.exe", "/x D:\\y"), None);
        // "it was deleted" is said only of a file that was named and is gone
        assert!(!uninstaller_gone("RunDll32") && !uninstaller_gone("MsiExec.exe /X"));
        assert!(uninstaller_gone(r"C:\Nowhere\uninst.exe /S") && uninstaller_gone("\"C:\\Nowhere\\uninst.exe\" /S") && uninstaller_gone(""));
        assert!(!uninstaller_gone(&format!("\"{}\"", real.display())));
        // games their platform uninstalls
        for a in ["steam://uninstall/570", " \"steam://uninstall/570\"", "uplay://uninstall/720", "com.epicgames.launcher://apps/x?action=uninstall"] {
            assert!(platform_command(a), "{a}");
        }
        for a in ["", "/S", "/url=https://example.com", "https://example.com", "-u steam://x"] {
            assert!(!platform_command(a), "{a}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        // a wrapper that names an installed MSI product is replaced by msiexec; one naming a
        // product that isn't installed, or no product at all, is not
        let gf = "{0601300D-0BF1-4698-AC22-BEEF7DE78072}";
        let wrapper = Plan { exe: PathBuf::from(r"C:\ProgramData\Caphyon\Advanced Installer\x\GameFirst Installer.exe"), args: format!("/x {} AI_UNINSTALLER_CTP=1", gf.to_lowercase()), msi: false };
        assert_eq!(msi_instead(&wrapper, |c| c == gf), Some(Plan { exe: msiexec.clone(), args: format!("/X{gf}"), msi: true }));
        assert_eq!(msi_instead(&wrapper, |_| false), None);
        assert_eq!(msi_instead(&Plan { args: "-uninstall".into(), ..wrapper }, |_| true), None);
        // what can't be uninstalled here
        assert!(protected("Microsoft Edge WebView2 Runtime") && protected("RigWise") && protected("机灵 RigWise"));
        assert!(!protected("RigWiser Tools") && !protected("Google Chrome"));
    }

    /// A folder that is a running process's working folder can't be deleted (what left Copilot's
    /// empty Installer folder behind), and an uninstaller now starts in System32 instead of its own.
    #[test]
    fn uninstaller_starts_outside_its_folder() {
        let root = std::env::temp_dir().join(format!("rigwise-uninstall-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("App").join("Installer");
        std::fs::create_dir_all(&app).unwrap();
        let sys32 = PathBuf::from(util::windir()).join("System32");
        let exe = app.join("setup.exe");
        std::fs::copy(sys32.join("cmd.exe"), &exe).unwrap();
        // the cause: an empty folder that a running process works in can't be deleted
        let held = root.join("held");
        std::fs::create_dir(&held).unwrap();
        // (cmd itself waits for input: a program it started would keep the folder after the kill; a copy
        // of cmd without its language file says "Not enough memory resources", which means nothing)
        let none = std::process::Stdio::null;
        let mut c = std::process::Command::new(&exe).args(["/d", "/q", "/k"]).stdin(std::process::Stdio::piped()).stdout(none()).stderr(none()).current_dir(&held).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let deleted = std::fs::remove_dir(&held).is_ok();
        let _ = c.kill();
        let _ = c.wait();
        assert!(!deleted, "a running process's working folder was deleted");
        // the fix: run_wait starts it in System32, so it writes System32 as its working folder
        let out = root.join("cwd.txt");
        let p = Plan { exe: exe.clone(), args: format!("/c cd > \"{}\"", out.display()), msi: false };
        let r = run_wait(&p, false, None, Until::Ended(&|| false, QUIET), &|| panic!("asked")).unwrap();
        assert_eq!(r, Ran { ended: true, code: Some(0), asked: false });
        let cwd = std::fs::read_to_string(&out).unwrap();
        assert!(cwd.trim().eq_ignore_ascii_case(&sys32.display().to_string()), "{cwd}");
        std::fs::remove_file(&exe).unwrap();
        assert!(std::fs::remove_dir(&app).is_ok(), "its own folder is free once it has ended");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Little by little is quiet, a new process or real work isn't, and the count starts again after it.
    #[test]
    fn quiet_is_counted_from_the_last_work() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let w = |cpu_ms: u64, io: u64, processes: u32| Work { cpu: cpu_ms * 10_000, io, processes };
        let mut q = Quiet::new(t, w(4500, 9000, 1));
        assert_eq!(q.look(at(60), w(4500, 9000, 1)), Duration::from_secs(60));
        assert_eq!(q.look(at(119), w(4900, 9099, 1)), Duration::from_secs(119), "a window that only waits");
        assert_eq!(q.look(at(120), w(5000, 9099, 1)), Duration::ZERO, "half a second of processor time");
        assert_eq!(q.look(at(150), w(5000, 9199, 1)), Duration::ZERO, "100 file operations");
        assert_eq!(q.look(at(160), w(5000, 9199, 2)), Duration::ZERO, "a new process");
        assert_eq!(q.look(at(280), w(5000, 9199, 2)), QUIET);
    }

    /// An uninstaller that stays open: left alone when its entry is gone and it does nothing (NVIDIA's,
    /// 7700X, 2026-12-28), waited for while its entry is there or while it still works.
    #[test]
    fn a_stuck_uninstaller_is_left_alone_once_its_entry_is_gone() {
        let sys32 = PathBuf::from(util::windir()).join("System32");
        let run = |exe: &str, args: String, gone: &dyn Fn() -> bool, quiet: u64| {
            let t = Instant::now();
            let p = Plan { exe: sys32.join(exe), args, msi: false };
            (run_wait(&p, false, None, Until::Ended(gone, Duration::from_secs(quiet)), &|| panic!("asked")).unwrap(), t.elapsed())
        };
        // waitfor does nothing but wait for a signal that never comes, and ends with 1
        let idle = |s: u32, n: u32| format!("/t {s} RigWiseTest{}{n}", std::process::id());
        std::thread::scope(|s| {
            s.spawn(|| {
                let (r, t) = run("waitfor.exe", idle(20, 1), &|| true, 2);
                assert_eq!(r, Ran { ended: false, code: None, asked: false }, "{t:?}");
                assert!(t < Duration::from_secs(15), "{t:?}");
            });
            s.spawn(|| {
                let (r, t) = run("waitfor.exe", idle(5, 2), &|| false, 1);
                assert_eq!(r, Ran { ended: true, code: Some(1), asked: false }, "{t:?}");
            });
            s.spawn(|| {
                // busy for 6 s with the entry gone, longer than it may be quiet
                let (r, t) = run("WindowsPowerShell\\v1.0\\powershell.exe", "-NoProfile -Command \"$e=(Get-Date).AddSeconds(6); while((Get-Date) -lt $e){}; exit 3\"".into(), &|| true, 3);
                assert_eq!(r, Ran { ended: true, code: Some(3), asked: false }, "{t:?}");
            });
        });
    }

    /// A script in a folder like "Program Files (x86)", whose name cmd would take apart without its
    /// quotes. It writes the arguments it got and its exit code comes back.
    fn run_script(as_user: bool) {
        let root = std::env::temp_dir().join(format!("rigwise uninstall (x86) & {} {as_user}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("remove me.bat");
        std::fs::write(&script, "@echo off\r\n>\"%~dp0got.txt\" echo [%~1][%~2]\r\nexit /b 7\r\n").unwrap();
        for cmd in [format!("\"{}\" /all \"two words\"", script.display()), format!("{} /all \"two words\"", script.display())] {
            let p = plan(&cmd, false, "x").unwrap();
            let r = run_wait(&p, as_user, None, Until::Ended(&|| false, QUIET), &|| panic!("asked")).unwrap();
            let got = std::fs::read_to_string(root.join("got.txt")).unwrap_or_default();
            assert_eq!((r, got.trim()), (Ran { ended: true, code: Some(7), asked: false }, "[/all][two words]"), "{cmd}");
            let _ = std::fs::remove_file(root.join("got.txt"));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn script_uninstaller_runs() {
        run_script(false);
    }
    /// The same with the desktop user's normal rights; needs an elevated test runner.
    #[test]
    #[ignore]
    fn live_script_uninstaller_as_user() {
        run_script(true);
    }

    /// An uninstaller that needs administrator rights, from an elevated runner (as the elevated app starts
    /// a game's) or one with normal rights: Windows shows a UAC prompt, somebody has to answer it.
    /// RIGWISE_ANSWER=no expects "否". The program is a small one built here: it writes the rights and
    /// arguments it got, starts a second process that outlives it by 4 s (NSIS uninstallers do that)
    /// and ends with 7. `RIGWISE_ASKING_EXE` = a RigWise.exe built from this code; `RIGWISE_TEST_DIR` = a
    /// folder outside AppData when the runner is started from a packaged app.
    #[test]
    #[ignore = "shows a UAC prompt"]
    fn live_uninstaller_asks_for_admin() {
        const SOURCE: &str = r#"using System; using System.IO; using System.Diagnostics; using System.Threading; using System.Security.Principal;
class P { static int Main(string[] a) {
  string dir = AppDomain.CurrentDomain.BaseDirectory;
  if (a.Length == 1 && a[0] == "second") { Thread.Sleep(4000); File.WriteAllText(dir + "second.txt", "done"); return 0; }
  bool admin = new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
  File.WriteAllText(dir + "first.txt", (admin ? "admin" : "normal") + "[" + string.Join("][", a) + "] in " + Environment.CurrentDirectory);
  Process.Start(new ProcessStartInfo(Process.GetCurrentProcess().MainModule.FileName, "second") { UseShellExecute = false, CreateNoWindow = true });
  return 7; } }"#;
        const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="requireAdministrator" uiAccess="false"/></requestedPrivileges></security></trustInfo></assembly>"#;
        let base = std::env::var_os("RIGWISE_TEST_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let root = base.join(format!("rigwise uac {}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("p.cs"), SOURCE).unwrap();
        std::fs::write(root.join("p.manifest"), MANIFEST).unwrap();
        let exe = root.join("uninst.exe");
        let csc = PathBuf::from(util::windir()).join(r"Microsoft.NET\Framework64\v4.0.30319\csc.exe");
        let built = std::process::Command::new(csc).args(["/nologo", "/target:winexe", "/win32manifest:p.manifest", "/out:uninst.exe", "p.cs"]).current_dir(&root).output().unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stdout));
        let p = plan(&format!("\"{}\" /S \"two words\" C:\\end\\", exe.display()), false, "x").unwrap();
        let asks = std::cell::Cell::new(0);
        let t = Instant::now();
        let r = run_wait(&p, util::is_admin(), None, Until::Ended(&|| false, QUIET), &|| asks.set(asks.get() + 1));
        let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap_or_default();
        let (first, second) = (read("first.txt"), read("second.txt"));
        println!("runner admin {}, {r:?} after {:?}, asked {}x\nfirst: {first}\nsecond: {second}", util::is_admin(), t.elapsed(), asks.get());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(asks.get(), 1);
        if std::env::var("RIGWISE_ANSWER").is_ok_and(|a| a == "no") {
            assert_eq!((r.unwrap(), first.as_str()), (Ran { ended: true, code: Some(1223), asked: true }, ""));
        } else {
            assert_eq!(r.unwrap(), Ran { ended: true, code: Some(7), asked: true });
            assert!(first.starts_with(r"admin[/S][two words][C:\end\] in "), "{first}");
            assert_eq!(second, "done", "RigWise didn't wait for the second process");
        }
    }

    /// The 8700G's list right after CCleaner 7's uninstaller (2026-12-19, shortened): "*1" / "*2"
    /// in front, empty destinations, a rename, and the list's two closing NULs.
    #[test]
    fn pending_list() {
        let entries = [
            r"*1\??\C:\Program Files\Google\Chrome\Temp\4972_1463304406\old_chrome.exe",
            "",
            r"*2\??\C:\WINDOWS\SystemTemp\error_codes.json",
            "",
            r"\??\C:\Tools\new.dll",
            r"!\??\C:\Tools\old.dll",
            r"*1\??\C:\ProgramData\Piriform\Icarus\settings\proxy.ini",
            "",
            r"*1\??\C:\Program Files\Piriform",
            "",
        ];
        let mut data: Vec<u16> = entries.iter().flat_map(|e| e.encode_utf16().chain([0])).collect();
        data.push(0);
        assert_eq!(
            parse_pending(&data),
            [
                r"C:\Program Files\Google\Chrome\Temp\4972_1463304406\old_chrome.exe",
                r"C:\WINDOWS\SystemTemp\error_codes.json",
                r"C:\ProgramData\Piriform\Icarus\settings\proxy.ini",
                r"C:\Program Files\Piriform",
            ]
        );
        assert!(parse_pending(&[]).is_empty() && parse_pending(&[0, 0]).is_empty());
    }

    /// CCleaner 7's leftovers rebuilt in a temp folder: the queued files count, a fully queued tree
    /// goes, and the folder whose logs nobody queued stays with their size.
    #[test]
    fn restart_leftovers() {
        let root = std::env::temp_dir().join(format!("rigwise pending {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pd = root.join("ProgramData").join("Piriform");
        let cf = root.join("Common Files").join("Piriform");
        let pf = root.join("Program Files").join("Piriform");
        for d in [pd.join(r"Icarus\settings"), pd.join(r"Icarus\Logs\.private"), cf.join(r"Icarus\piriform-ccl"), pf.clone()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(pd.join(r"Icarus\pending_trash_delete.dat"), vec![1u8; 1110]).unwrap();
        std::fs::write(pd.join(r"Icarus\settings\proxy.ini"), vec![1u8; 278]).unwrap();
        std::fs::write(pd.join(r"Icarus\Logs\icarus.log"), vec![1u8; 5000]).unwrap();
        std::fs::write(pd.join(r"Icarus\Logs\sui.log"), vec![1u8; 300]).unwrap();
        std::fs::write(cf.join(r"Icarus\piriform-ccl\icarus.exe.to_delete.1"), vec![1u8; 2000]).unwrap();
        let s = |p: PathBuf| p.display().to_string();
        let before = vec![r"C:\Program Files\Google\Chrome\Temp".to_string()];
        let mut after = before.clone();
        after.extend([
            s(cf.join(r"Icarus\piriform-ccl\icarus.exe.to_delete.1")),
            s(cf.join(r"Icarus\piriform-ccl")),
            s(pd.join(r"Icarus\pending_trash_delete.dat")),
            s(pd.join(r"Icarus\settings\proxy.ini")),
            s(pd.join(r"Icarus\settings")),
            s(pd.join("Icarus")),
            s(pd.clone()),
            s(cf.join(r"Icarus\piriform-ccl\icarus.exe.to_delete.1")).to_uppercase(), // queued twice
            s(cf.join("Icarus")),
            s(cf.clone()),
            s(pf.clone()),
            r"C:\Config.Msi\16704cb0.rbf".into(),
            s(std::env::temp_dir().join("rigwise-skipped.tmp")),
            // CCleaner 7 on the 9800X3D queued the shared folders up the way as well
            util::env("ProgramData"),
            util::env("ProgramFiles"),
            util::env("CommonProgramFiles"),
            s(PathBuf::from(util::env("USERPROFILE")).parent().unwrap().to_path_buf()),
        ]);
        let r = at_restart(&before, &after, &[std::env::temp_dir().join("rigwise-skipped.tmp")]);
        assert_eq!(r.paths.len(), 14);
        assert_eq!((r.files, r.bytes, r.dirs), (3, 1110 + 278 + 2000, 7));
        assert_eq!(r.stays, vec![(pd.clone(), 5300)]);
        let msg = restart_note("CCleaner 7 已经卸载".into(), &r);
        assert!(msg.contains("3 个文件（3 KB）") && msg.contains(&pd.display().to_string()) && msg.contains("5 KB"), "{msg}");
        // nothing new: the result stays as it was
        assert_eq!(restart_note("x".into(), &at_restart(&after, &after, &[])), "x");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What Windows will delete at the next restart on this PC, and what of it would stay:
    /// `cargo test --lib live_pending_deletes -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_pending_deletes() {
        let all = pending_deletes();
        let skip: Vec<PathBuf> = [Some(PathBuf::from(util::windir())), util::private_dir()].into_iter().flatten().collect();
        let r = at_restart(&[], &all, &skip);
        println!("{} entries, {} outside Windows: {} files ({}), {} folders", all.len(), r.paths.len(), r.files, util::fmt_size(r.bytes), r.dirs);
        for p in &r.paths {
            println!("  {}", p.display());
        }
        for (d, b) in &r.stays {
            println!("stays: {} ({})", d.display(), util::fmt_size(*b));
        }
        println!("{}", restart_note("<已经卸载>".into(), &r));
    }

    #[test]
    fn same_name_entries_left() {
        let app = |name: &str, key: &str, x86: bool| apps::InstalledApp { name: name.into(), key_name: key.into(), scope: "machine".into(), x86, ..Default::default() };
        let removed = Target { key_name: "{8f934059-8838-449d-b4d3-3938c49fa7fd}".into(), scope: "machine".into(), x86: true };
        let list = vec![app("GameFirst", "GameFirst 6.2.15.0", true), app("GameFirst VI", "gfvi", true), app("Armoury Crate", "ac", false), app("GameFirst", &removed.key_name, true)];
        assert_eq!(same_name(&list, "GameFirst", &removed), vec![Target { key_name: "GameFirst 6.2.15.0".into(), scope: "machine".into(), x86: true }]);
        // trademark signs and case don't count; a lone entry leaves nothing
        assert_eq!(same_name(&[app("intel® Wireless Bluetooth®", "a", false)], "Intel(R) Wireless Bluetooth(R)", &removed).len(), 1);
        assert!(same_name(&list, "Armoury Crate Lite", &removed).is_empty());
    }

    /// Which machine-wide uninstallers on this PC the elevated app would run (their exe and folder
    /// admin-only): `cargo test --lib live_uninstall_admin_only -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_uninstall_admin_only() {
        use winreg::RegKey;
        for a in apps::installed_apps().iter().filter(|a| a.removable && a.scope == "machine") {
            let t = Target { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86 };
            let (hive, path) = entry_key(&t);
            let Ok(k) = RegKey::predef(hive).open_subkey(&path) else { continue };
            let Some(p) = plan(&apps::reg_str(&k, "UninstallString"), apps::reg_u32(&k, "WindowsInstaller") == 1, &t.key_name) else { continue };
            let dir = p.exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            println!("{:<5} {:<5} {} · {}", format!("{:?}", util::admin_only(&p.exe)), format!("{:?}", util::admin_only(&dir)), a.name, p.exe.display());
            if let Some(d) = hosted_doubt(&p, &at_path) {
                println!("            not elevated, because of: {d}");
            }
            if !(util::admin_only(&p.exe) == Some(true) && util::admin_only(&dir) == Some(true)) {
                if let Some(m) = msi_instead(&p, machine_msi) {
                    println!("            → {} {}", m.exe.display(), m.args);
                }
            }
        }
    }
}
