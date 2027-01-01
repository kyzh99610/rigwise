//! The running programs of an installed app that keep its update out: an installer can't replace
//! files that are loaded, and Windows won't switch an MSIX package while any of its processes run
//! (AppX 0x80073D02 "the following apps need to be closed": ChatGPT 26.1212.5370.0 → 5555.0 on
//! 2026-12-17, blocked by its packaged background service CodexSandboxService, which has no window
//! and starts with Windows). On the user's click RigWise closes them, gently first: windows get
//! WM_CLOSE (the program may still ask to save), services are stopped through the service manager
//! and started again after the retry, and only what is still running after a grace period is ended.

use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_ACTIVE, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS,
    SERVICE_START, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32, StartServiceW,
};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
use windows::core::{BOOL, HSTRING, PCWSTR};

/// How long windows get to close themselves before the process is ended.
const GRACE: Duration = Duration::from_secs(10);
/// How long a service gets to stop.
const SERVICE_STOP_WAIT: Duration = Duration::from_secs(20);
/// How much longer `restart_services` waits for one that was still stopping then.
const RESTART_WAIT: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Blocker {
    pub pid: u32,
    /// Creation time in milliseconds (FILETIME / 10000): a process number Windows has since given
    /// to another program is left alone. Not in 100 ns ticks: those pass 2^53 and change on the way
    /// through the window's JavaScript (the first live test closed nothing because of that).
    pub created: u64,
    pub exe: String,
    /// The Windows service this process runs, if any: stopped through the service manager and
    /// started again after the retry.
    #[serde(default)]
    pub service: String,
    /// What the user sees: the service's display name, a window title, or the exe name.
    pub label: String,
    /// It runs from somewhere else and only loaded a file of the app (a shell extension, OBS's game
    /// capture hook), or it is the program that keeps such a one running (`keeper`): somebody else's
    /// program. `close` ends it like the others when the user agreed; `own` tells it apart, because
    /// most installers get along with it and then it is left alone (apps.rs `agreed`).
    #[serde(default)]
    pub loader: bool,
}

impl Blocker {
    /// The app's own program or service.
    pub fn own(&self) -> bool {
        !self.loader
    }
}

#[derive(Serialize, Debug, Default)]
pub struct CloseReport {
    pub closed: Vec<String>,
    pub failed: Vec<String>,
}

/// Services stopped for an update, started again when that app's update is over: (app id, service).
static STOPPED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// Other programs closed because they had one of an app's files loaded, named in that update's result
/// (`left_closed`): (app id, exe, label).
static ENDED: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());
/// The program files of the other programs (`Blocker.loader`) a question or a result last named, per
/// app id (`note_shown`).
static SHOWN: Mutex<Vec<(String, Vec<String>)>> = Mutex::new(Vec::new());
/// What `find` last offered per app id. The window sends its list back to `close`, which acts only
/// on entries found here: the elevated app never stops a service or ends a process just because a
/// page script named it.
static FOUND: Mutex<Vec<(String, Vec<Blocker>)>> = Mutex::new(Vec::new());

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// Never offered for closing: Windows itself, and Explorer (it loads shell extensions from many
/// programs' folders, and ending it takes the taskbar and desktop away).
fn untouchable(exe_lower: &str) -> bool {
    crate::procs::is_critical(exe_lower) || exe_lower == "explorer.exe"
}

/// The installed MSIX package's folders as a path prefix: `…\WindowsApps\<name>_`, every version
/// (a package name can't contain "_", so the prefix names exactly one package).
pub fn msix_prefix(family: &str) -> Option<String> {
    let name = family.split('_').next().filter(|n| !n.is_empty() && family.contains('_'))?;
    let pf = util::env("ProgramFiles");
    let pf = if pf.is_empty() { "C:\\Program Files".to_string() } else { pf };
    Some(format!("{}\\WindowsApps\\{}_", pf.trim_end_matches('\\'), name).to_lowercase())
}

fn dir_prefix(d: &PathBuf) -> Option<String> {
    if d.as_os_str().is_empty() {
        return None;
    }
    let mut s = d.to_string_lossy().replace('/', "\\").to_lowercase();
    if !s.ends_with('\\') {
        s.push('\\');
    }
    Some(s)
}

/// The running programs of `app` that keep its update out, remembered for `close`:
/// - `machine_dirs` (from a machine-wide uninstall entry, which only administrators can write, or
///   folders this code names) and `prefixes` (see `msix_prefix`): processes whose program file is
///   there, services included, and processes with a DLL loaded from there;
/// - `user_dirs` (a per-user entry, which any program of the user can write): only inside the
///   user's own profile, and never a service.
/// Left out: RigWise and every process it started (its WebView2 browser), the untouchable ones,
/// other users' sessions, and a service whose program file isn't in a machine folder (a service
/// that only loaded one of the app's DLLs, such as the print spooler with a printer driver).
pub fn find(app: &str, machine_dirs: &[PathBuf], user_dirs: &[PathBuf], prefixes: &[String]) -> Vec<Blocker> {
    let found = search(machine_dirs, user_dirs, prefixes);
    let mut f = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    f.retain(|(a, _)| a != app);
    f.push((app.to_string(), found.clone()));
    found
}

/// The process that started `pid` from its own folder and still runs: a tray program such as
/// "ollama app.exe", which starts its ollama.exe again within a second or so of its end. Closing
/// only the one that loaded the file would have it loaded again before the installer looks.
/// `path`: a process's program file, `made`: when it was created. A parent made after its child is
/// another program that was given the number since. Windows' own folders hold programs that have
/// nothing to do with each other (cmd.exe and what a script runs).
fn keeper(pid: u32, procs: &[(u32, u32, String)], path: impl Fn(u32) -> String, made: impl Fn(u32) -> Option<u64>) -> Option<(u32, String)> {
    let folder = |p: u32| path(p).to_lowercase().rsplit_once('\\').map(|(d, _)| d.to_string());
    let parent = procs.iter().find(|(p, ..)| *p == pid)?.1;
    let (_, _, exe) = procs.iter().find(|(p, ..)| *p == parent && *p != pid && *p > 4)?;
    let own = folder(pid)?;
    let windows = util::env("SystemRoot").to_lowercase();
    let shared = windows.is_empty() || own == windows || own.starts_with(&format!("{windows}\\"));
    (!shared && Some(own) == folder(parent) && made(parent)? <= made(pid)?).then(|| (parent, exe.clone()))
}

/// Remember which other programs the user is shown for `app`'s update, by program file: only these
/// may be closed for it later (`was_shown`), also when they have a new process number by then.
pub fn note_shown(app: &str, list: &[Blocker]) {
    let paths = list.iter().filter(|b| b.loader).map(|b| crate::procs::image_path(b.pid).to_lowercase()).filter(|p| !p.is_empty()).collect();
    let mut s = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    s.retain(|(a, _)| a != app);
    s.push((app.to_string(), paths));
}

/// Whether the user was shown this program file for `app`'s update. An exe name alone wouldn't do:
/// another python.exe may have loaded the file since. What can't be read wasn't shown.
pub fn was_shown(app: &str, b: &Blocker) -> bool {
    let path = crate::procs::image_path(b.pid).to_lowercase();
    !path.is_empty() && SHOWN.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(a, l)| a == app && l.contains(&path))
}

/// `find` without remembering the list for `close`: what is running now, to name before an update.
pub fn search(machine_dirs: &[PathBuf], user_dirs: &[PathBuf], prefixes: &[String]) -> Vec<Blocker> {
    let (mut machine, user) = folder_prefixes(machine_dirs, user_dirs);
    machine.extend(prefixes.iter().map(|p| p.to_lowercase()));
    let all: Vec<String> = machine.iter().chain(&user).cloned().collect();
    let mut found = vec![];
    if !all.is_empty() {
        let procs = processes();
        let me = std::process::id();
        let mine = descendants(me, &procs);
        let session = session_of(me);
        let services = service_pids();
        let wins = top_windows();
        let title = |pid: u32, exe: &str| wins.iter().find(|(p, _, t)| *p == pid && !t.trim().is_empty()).map_or_else(|| exe.to_string(), |(_, _, t)| t.trim().to_string());
        for (pid, _, exe) in &procs {
            let pid = *pid;
            if pid <= 4 || pid == me || mine.contains(&pid) || untouchable(&exe.to_lowercase()) {
                continue;
            }
            let path = crate::procs::image_path(pid).to_lowercase();
            let in_machine = !path.is_empty() && machine.iter().any(|p| path.starts_with(p));
            let in_user = !path.is_empty() && user.iter().any(|p| path.starts_with(p));
            let service = services.get(&pid);
            let ok = match service {
                Some(_) => in_machine,
                None => session.is_some() && session_of(pid) == session && (in_machine || in_user || loads_from(pid, &all)),
            };
            if !ok {
                continue;
            }
            let Some(created) = created(pid) else { continue };
            let (service, label) = match service {
                Some((name, display)) => (name.clone(), if display.is_empty() { name.clone() } else { display.clone() }),
                None => (String::new(), title(pid, exe)),
            };
            found.push(Blocker { pid, created, exe: exe.clone(), service, label, loader: !(in_machine || in_user) });
        }
        // what would start a program that only loaded a file again goes first, so it is ended first
        for pid in found.iter().filter(|b| b.loader && b.service.is_empty()).map(|b| b.pid).collect::<Vec<_>>() {
            let Some((k, exe)) = keeper(pid, &procs, crate::procs::image_path, created) else { continue };
            let skip = k == me || mine.contains(&k) || untouchable(&exe.to_lowercase()) || services.contains_key(&k) || session_of(k) != session;
            if skip || found.iter().any(|b| b.pid == k) {
                continue;
            }
            let Some(created) = created(k) else { continue };
            // by its window's title: it may be the program somebody works in
            found.insert(0, Blocker { pid: k, created, label: title(k, &exe), exe, service: String::new(), loader: true });
        }
    }
    found
}

/// Lower-case path prefixes of (machine-wide, per-user) folders; per-user ones only inside the
/// user's own profile.
fn folder_prefixes(machine_dirs: &[PathBuf], user_dirs: &[PathBuf]) -> (Vec<String>, Vec<String>) {
    let profile = dir_prefix(&PathBuf::from(util::env("USERPROFILE"))).filter(|p| p.len() > 4);
    let machine = machine_dirs.iter().filter_map(dir_prefix).collect();
    let user = user_dirs.iter().filter_map(dir_prefix).filter(|d| profile.as_ref().is_some_and(|p| d.starts_with(p) && d.len() > p.len())).collect();
    (machine, user)
}

/// How long a program that has just started gets to show its window.
const WINDOW_WAIT: Duration = Duration::from_secs(3);

/// A running program of an app: its program file is in the app's folders (unlike `search`, one that
/// only loaded a DLL from there doesn't count: that is somebody else's program), no service.
#[derive(Clone, Debug)]
pub struct Own {
    program: Blocker,
    window: bool,
}

/// The programs of an app (folders as in `find`) that run in this session, with or without a window.
/// Unlike `search` it keeps what RigWise started: RigWise starts the installer, so a program that
/// opens while an installer process is still there is RigWise's descendant. RigWise's own WebView2
/// processes run before an update too, so `newly_opened` never names them.
pub fn own_programs(machine_dirs: &[PathBuf], user_dirs: &[PathBuf]) -> Vec<Own> {
    let (machine, user) = folder_prefixes(machine_dirs, user_dirs);
    if machine.is_empty() && user.is_empty() {
        return vec![];
    }
    let procs = processes();
    let me = std::process::id();
    let session = session_of(me);
    let services = service_pids();
    let wins = top_windows();
    let mut out = vec![];
    for (pid, _, exe) in &procs {
        let pid = *pid;
        if pid <= 4 || pid == me || untouchable(&exe.to_lowercase()) || services.contains_key(&pid) || session.is_none() || session_of(pid) != session {
            continue;
        }
        let path = crate::procs::image_path(pid).to_lowercase();
        if path.is_empty() || !machine.iter().chain(&user).any(|p| path.starts_with(p)) {
            continue;
        }
        let Some(created) = created(pid) else { continue };
        let title = wins.iter().find(|(p, _, t)| *p == pid && !t.trim().is_empty()).map(|(_, _, t)| t.trim().to_string());
        out.push(Own { window: title.is_some(), program: Blocker { pid, created, exe: exe.clone(), service: String::new(), label: title.unwrap_or_else(|| exe.clone()), loader: false } });
    }
    out
}

/// Programs in `now` that weren't running in `before`, by exe name (the installer may have closed
/// and reopened one: a new process, but nothing new to the user).
fn not_before<'a>(before: &[Own], now: &'a [Own]) -> Vec<&'a Own> {
    now.iter().filter(|n| !before.iter().any(|b| b.program.exe.eq_ignore_ascii_case(&n.program.exe))).collect()
}

/// What an update opened: programs with a window that weren't running before it, none when the app
/// already had a window open (then the installer only brought it back). Programs without a window
/// don't count: an editor runs git.exe or node.exe any time. Named by the exe: the title of a program
/// that has just started is often its splash screen's (HWiNFO's said "Analyzing...").
fn newly_opened(before: &[Own], now: &[Own]) -> Vec<Blocker> {
    if before.iter().any(|b| b.window) {
        return vec![];
    }
    not_before(before, now).into_iter().filter(|o| o.window).map(|o| Blocker { label: o.program.exe.clone(), ..o.program.clone() }).collect()
}

/// The programs of `app` its installer opened by itself after a silent install, remembered for
/// `close` (HWiNFO 8.54 → 8.60 did on the 7700X PC, 2026-12-21: the installer started
/// HWiNFO64.EXE at its end, and the result didn't say so). `before`: `own_programs` right before
/// the installer started. The user may have opened it in the meantime, so it is only offered for
/// closing, never closed unasked.
pub fn opened_since(app: &str, before: &[Own], machine_dirs: &[PathBuf], user_dirs: &[PathBuf]) -> Vec<Blocker> {
    let t = Instant::now();
    let opened = loop {
        let now = own_programs(machine_dirs, user_dirs);
        let opened = newly_opened(before, &now);
        // started, but its window isn't up yet
        if !opened.is_empty() || not_before(before, &now).is_empty() || t.elapsed() >= WINDOW_WAIT {
            break opened;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    if !opened.is_empty() {
        let mut f = FOUND.lock().unwrap_or_else(|e| e.into_inner());
        f.retain(|(a, _)| a != app);
        f.push((app.to_string(), opened.clone()));
    }
    opened
}

/// Apps whose programs the user had RigWise close for a retry (关闭这些程序并重试): they were open
/// before the update, although not when the retry's installer starts.
static CLOSED_FOR_RETRY: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn mark_closed_for_retry(app: &str) {
    CLOSED_FOR_RETRY.lock().unwrap_or_else(|e| e.into_inner()).push(app.to_string());
}

/// True once per `mark_closed_for_retry`.
pub fn take_closed_for_retry(app: &str) -> bool {
    let mut c = CLOSED_FOR_RETRY.lock().unwrap_or_else(|e| e.into_inner());
    let n = c.len();
    c.retain(|a| a != app);
    c.len() != n
}

/// Every process `root` started, and theirs (by parent process id; the chain stops at a loop).
fn descendants(root: u32, procs: &[(u32, u32, String)]) -> std::collections::HashSet<u32> {
    let mut set = std::collections::HashSet::new();
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, parent, _) in procs {
            if *pid != root && (*parent == root || set.contains(parent)) && set.insert(*pid) {
                grew = true;
            }
        }
    }
    set
}

fn session_of(pid: u32) -> Option<u32> {
    let mut s = 0u32;
    unsafe { windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(pid, &mut s) }.ok().map(|_| s)
}

/// Close what blocks `app`'s update: stop its services, ask its windows to close, then end what
/// is still running after the grace period. Every step is logged.
pub fn close(app: &str, list: &[Blocker]) -> CloseReport {
    let mut rep = CloseReport::default();
    let offered: Vec<Blocker> = FOUND.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(a, _)| a == app).map(|(_, l)| l.clone()).unwrap_or_default();
    let (list, foreign): (Vec<&Blocker>, Vec<&Blocker>) = list.iter().partition(|b| offered.contains(b));
    for b in foreign {
        util::log(&tr!("{app}：{name}（进程 {pid}）不在机灵为这个软件找到的名单里，没有动它", app, name = b.label, pid = b.pid));
        rep.failed.push(tr!("{name}：不在机灵找到的名单里，请重新扫描", name = b.label));
    }
    let mut alive: Vec<(&Blocker, Option<Owned>)> = vec![];
    let mut gone: Vec<&Blocker> = vec![];
    let services = service_pids();
    for b in list {
        // a service is known by the service manager, which also stops it: its process needn't let
        // anybody look at it (ChatGPT's sandbox service on the 7950X3D, 2026-12-23: "state unknown",
        // so it was left running and kept the new version out, while Stop-Service worked)
        let st = match state(b) {
            State::Unknown if !b.service.is_empty() => service_state(b, &services),
            st => st,
        };
        match st {
            State::Running(h) => alive.push((b, h)),
            State::Gone => gone.push(b),
            State::Unknown => {
                util::log(&tr!("{app}：查不到 {name}（进程 {pid}）现在的状态，没有动它", app, name = b.label, pid = b.pid));
                rep.failed.push(tr!("{name}：查不到它现在的状态，请重新扫描", name = b.label));
            }
        }
    }
    // a service that didn't stop is never ended by force: the service manager refused (other
    // services depend on it) or it is still shutting down (a database flushing to disk), and a
    // service ended by force wouldn't be started again after the update
    let mut kept: Vec<u32> = vec![];
    for (b, _) in alive.iter().filter(|(b, _)| !b.service.is_empty()) {
        // the process must still be the one that runs this service
        if services.get(&b.pid).map(|(n, _)| n.as_str()) != Some(b.service.as_str()) {
            util::log(&tr!("{app}：服务 {name} 已经不在原来的进程里运行，没有动它", app, name = b.label));
            rep.failed.push(tr!("{name}：已经不在原来的进程里运行，请重新扫描", name = b.label));
            kept.push(b.pid);
            continue;
        }
        match stop_service(&b.service) {
            Ok(()) => {
                util::log(&tr!("{app}：已停止服务 {name}（{svc}），更新完后重新启动它", app, name = b.label, svc = b.service));
                STOPPED.lock().unwrap_or_else(|e| e.into_inner()).push((app.to_string(), b.service.clone()));
            }
            Err((asked, e)) => {
                // the request can't be taken back: it stops a little later, and must start again too
                if asked {
                    STOPPED.lock().unwrap_or_else(|e| e.into_inner()).push((app.to_string(), b.service.clone()));
                }
                util::log(&tr!("{app}：服务 {name} 没能停下：{e}", app, name = b.label, e));
                rep.failed.push(tr!("{name}：后台服务没能停下，没有强行结束它（{e}）", name = b.label, e));
                kept.push(b.pid);
            }
        }
    }
    alive.retain(|(b, _)| !kept.contains(&b.pid));
    let wins = top_windows();
    for (b, _) in alive.iter().filter(|(b, _)| b.service.is_empty()) {
        let mine: Vec<_> = wins.iter().filter(|(p, ..)| *p == b.pid).collect();
        for (_, h, _) in &mine {
            let _ = unsafe { PostMessageW(Some(HWND(*h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        if !mine.is_empty() {
            util::log(&tr!("{app}：请 {name} 关闭窗口", app, name = b.label));
        }
    }
    let deadline = Instant::now() + GRACE;
    let mut hosts: Option<HashMap<u32, (String, String)>> = None;
    for (b, h) in &alive {
        if ended(b, h.as_ref(), deadline) {
            util::log(&tr!("{app}：{name} 已退出", app, name = b.label));
            rep.closed.push(b.label.clone());
            continue;
        }
        // a process that still runs a service (one host can run several, and only the one we
        // stopped would be started again) is never ended by force
        if hosts.get_or_insert_with(service_pids).contains_key(&b.pid) {
            util::log(&tr!("{app}：{name} 里还有后台服务在运行，没有强行结束它", app, name = b.label));
            rep.failed.push(tr!("{name}：里面还有别的后台服务在运行，没有强行结束它", name = b.label));
            continue;
        }
        match crate::procs::kill(b.pid, &b.exe.to_lowercase()) {
            Ok(()) => {
                util::log(&tr!("{app}：{name} 没有自己退出，已强行结束", app, name = b.label));
                rep.closed.push(b.label.clone());
            }
            Err(e) => {
                util::log(&tr!("{app}：没能结束 {name}：{e}", app, name = b.label, e));
                rep.failed.push(tr!("{name}：{e}", name = b.label, e));
            }
        }
    }
    // already gone before we got to it
    for b in gone {
        util::log(&tr!("{app}：{name} 已经不在运行了", app, name = b.label));
        rep.closed.push(b.label.clone());
    }
    let mut ended = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    for (b, _) in alive.iter().filter(|(b, _)| b.loader && rep.closed.contains(&b.label)) {
        ended.push((app.to_string(), b.exe.clone(), b.label.clone()));
    }
    rep
}

/// The other programs `close` ended for `app`'s update that don't run now: RigWise doesn't start
/// them again, so the result says so. Forgotten once named.
pub fn left_closed(app: &str) -> Vec<String> {
    let mine: Vec<(String, String, String)> = {
        let mut e = ENDED.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, rest): (Vec<_>, Vec<_>) = e.drain(..).partition(|(a, ..)| a == app);
        *e = rest;
        mine
    };
    if mine.is_empty() {
        return vec![];
    }
    let now = processes();
    let mut out: Vec<String> = vec![];
    for (_, exe, label) in mine {
        if !out.contains(&label) && !now.iter().any(|(_, _, n)| n.eq_ignore_ascii_case(&exe)) {
            out.push(label);
        }
    }
    out
}

/// A blocker as the result text names it.
pub fn shown(b: &Blocker) -> String {
    if b.service.is_empty() { b.label.clone() } else { tr!("{name}（后台服务）", name = b.label) }
}

/// Texts with the repeated ones folded, in the order they came: a browser-based app runs a dozen
/// processes of one name ("ChatGPT（后台服务）、ChatGPT.exe ×11、codex.exe ×2").
pub fn folded(texts: impl IntoIterator<Item = String>) -> String {
    let mut out: Vec<(String, usize)> = vec![];
    for t in texts {
        match out.iter_mut().find(|(x, _)| *x == t) {
            Some((_, n)) => *n += 1,
            None => out.push((t, 1)),
        }
    }
    out.into_iter().map(|(t, n)| if n > 1 { format!("{t} ×{n}") } else { t }).collect::<Vec<_>>().join(&tr!("、"))
}

/// Start the services `close` stopped for `app` again. One check line per service, for the
/// update's result.
pub fn restart_services(app: &str) -> Vec<String> {
    let names: Vec<String> = {
        let mut s = STOPPED.lock().unwrap_or_else(|e| e.into_inner());
        let (mine, rest): (Vec<_>, Vec<_>) = s.drain(..).partition(|(a, _)| a == app);
        *s = rest;
        mine.into_iter().map(|(_, n)| n).collect()
    };
    names
        .iter()
        .map(|n| match start_service(n) {
            Ok(true) => {
                util::log(&tr!("{app}：已重新启动服务 {name}", app, name = n));
                tr!("✔ 已重新启动之前停下的服务 {name}", name = n)
            }
            // the installer removed it (a new version without it, or one that failed half-way)
            Ok(false) => {
                util::log(&tr!("{app}：服务 {name} 已经不在了，没有重新启动", app, name = n));
                tr!("⚠ 之前停下的服务 {name} 已经不在了（安装程序删掉了它），没法再启动", name = n)
            }
            Err(e) => {
                util::log(&tr!("{app}：服务 {name} 没能重新启动：{e}", app, name = n, e));
                tr!("⚠ 服务 {name} 没能重新启动（{e}）。重启电脑，或在 Windows 的“服务”里启动它", name = n, e)
            }
        })
        .collect()
}

/// (process id, parent process id, exe name)
fn processes() -> Vec<(u32, u32, String)> {
    let mut out = vec![];
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return out };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        out.push((pe.th32ProcessID, pe.th32ParentProcessID, wide(&pe.szExeFile)));
        more = unsafe { Process32NextW(snap.0, &mut pe) }.is_ok();
    }
    out
}

fn wide(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

fn loads_from(pid: u32, pre: &[String]) -> bool {
    let Ok(ms) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) }) else { return false };
    let ms = Owned(ms);
    let mut m = MODULEENTRY32W { dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
    let mut ok = unsafe { Module32FirstW(ms.0, &mut m) }.is_ok();
    while ok {
        let path = wide(&m.szExePath).to_lowercase();
        if pre.iter().any(|p| path.starts_with(p)) {
            return true;
        }
        ok = unsafe { Module32NextW(ms.0, &mut m) }.is_ok();
    }
    false
}

fn times(h: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) }.ok()?;
    Some((((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64) / 10_000)
}

fn created(pid: u32) -> Option<u64> {
    let h = Owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    times(h.0)
}

/// A handle to wait on, if the process is still the one that was found.
enum State {
    /// still the process `find` saw, with a handle that keeps its id from being reused; None when
    /// Windows lets RigWise see the process but not wait for it
    Running(Option<Owned>),
    Gone,
    /// couldn't be opened or read: not "closed", not to be touched
    Unknown,
}

fn state(b: &Blocker) -> State {
    let h = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, b.pid) } {
        Ok(h) => Owned(h),
        // no process with this id any more
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return State::Gone,
        Err(_) => {
            return match created(b.pid) {
                Some(t) if t == b.created => State::Running(None),
                Some(_) => State::Gone,
                None => State::Unknown,
            };
        }
    };
    if unsafe { WaitForSingleObject(h.0, 0) } == WAIT_OBJECT_0 {
        return State::Gone;
    }
    match times(h.0) {
        Some(t) if t == b.created => State::Running(Some(h)),
        // the id belongs to a newer process: the one `find` saw has exited
        Some(_) => State::Gone,
        None => State::Unknown,
    }
}

/// What the service manager says about a service whose process can't be looked at. `services`:
/// `service_pids`, empty when the service manager didn't answer.
fn service_state(b: &Blocker, services: &HashMap<u32, (String, String)>) -> State {
    match services.values().any(|(n, _)| *n == b.service) {
        _ if services.is_empty() => State::Unknown,
        // in the process `find` saw or in another one: `close` checks which before it stops it
        true => State::Running(None),
        false => State::Gone,
    }
}

/// Wait until `b` has ended: on its handle, or, without one, by looking for it in Windows' process
/// list, which needs no right to the process itself.
fn ended(b: &Blocker, h: Option<&Owned>, deadline: Instant) -> bool {
    if let Some(h) = h {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        return unsafe { WaitForSingleObject(h.0, left) } == WAIT_OBJECT_0;
    }
    loop {
        if !processes().iter().any(|(pid, _, exe)| *pid == b.pid && exe.eq_ignore_ascii_case(&b.exe)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Running services by process id: pid → (service name, display name).
fn service_pids() -> HashMap<u32, (String, String)> {
    let mut map = HashMap::new();
    let Ok(scm) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) }) else { return map };
    let scm = Sc(scm);
    let mut resume = 0u32;
    let mut buf = vec![0u64; 64 * 1024 / 8];
    loop {
        let (mut need, mut count) = (0u32, 0u32);
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8) };
        let r = unsafe {
            EnumServicesStatusExW(scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, Some(bytes), &mut need, &mut count, Some(&mut resume), PCWSTR::null())
        };
        let items = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize) };
        for it in items {
            let pid = it.ServiceStatusProcess.dwProcessId;
            if pid != 0 {
                let name = unsafe { it.lpServiceName.to_string() }.unwrap_or_default();
                let display = unsafe { it.lpDisplayName.to_string() }.unwrap_or_default();
                map.entry(pid).or_insert((name, display));
            }
        }
        if r.is_ok() || count == 0 {
            break;
        }
    }
    map
}

/// Visible top-level windows that no other window owns: (pid, window, title).
fn top_windows() -> Vec<(u32, isize, String)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let v = unsafe { &mut *(l.0 as *mut Vec<(u32, isize, String)>) };
        if unsafe { IsWindowVisible(h) }.as_bool() && unsafe { GetWindow(h, GW_OWNER) }.map_or(true, |o| o.is_invalid()) {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(h, &mut buf) }.max(0) as usize;
            v.push((pid, h.0 as isize, String::from_utf16_lossy(&buf[..n])));
        }
        true.into()
    }
    let mut v: Vec<(u32, isize, String)> = vec![];
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize)) };
    v
}

fn open_service(name: &str, access: u32) -> Result<(Sc, Sc), String> {
    let scm = Sc(unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.map_err(|e| e.message())?);
    let h = Sc(unsafe { OpenServiceW(scm.0, &HSTRING::from(name), access) }.map_err(|e| e.message())?);
    Ok((scm, h))
}

/// Stop a service and wait for it. The error says whether the service took the request: then it
/// still stops, only later than `SERVICE_STOP_WAIT`.
fn stop_service(name: &str) -> Result<(), (bool, String)> {
    let (_scm, h) = open_service(name, SERVICE_STOP | SERVICE_QUERY_STATUS).map_err(|e| (false, e))?;
    let mut st = SERVICE_STATUS::default();
    unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut st) }.map_err(|e| (false, e.message()))?;
    let t = Instant::now();
    while t.elapsed() < SERVICE_STOP_WAIT {
        if unsafe { QueryServiceStatus(h.0, &mut st) }.is_ok() && st.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err((true, tr!("{s} 秒内没有停下来", s = SERVICE_STOP_WAIT.as_secs())))
}

/// Stop a running service and start it again.
pub(crate) fn restart_service(name: &str) -> Result<(), String> {
    if let Err((stopping, e)) = stop_service(name) {
        if !stopping {
            return Err(e);
        }
    }
    match start_service(name)? {
        true => Ok(()),
        false => Err(tr!("服务 {name} 已经不在了", name)),
    }
}

/// Start a service: Ok(false) when it doesn't exist any more.
fn start_service(name: &str) -> Result<bool, String> {
    let scm = Sc(unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.map_err(|e| e.message())?);
    let h = match unsafe { OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_START | SERVICE_QUERY_STATUS) } {
        Ok(h) => Sc(h),
        // ERROR_SERVICE_DOES_NOT_EXIST
        Err(e) if e.code().0 as u32 == 0x8007_0424 => return Ok(false),
        Err(e) => return Err(e.message()),
    };
    // still shutting down since `stop_service` gave up waiting: it can't be started before that ends
    let mut st = SERVICE_STATUS::default();
    let t = Instant::now();
    while unsafe { QueryServiceStatus(h.0, &mut st) }.is_ok() && st.dwCurrentState == SERVICE_STOP_PENDING && t.elapsed() < RESTART_WAIT {
        std::thread::sleep(Duration::from_millis(250));
    }
    match unsafe { StartServiceW(h.0, None) } {
        Ok(()) => Ok(true),
        // ERROR_SERVICE_ALREADY_RUNNING: the update's own installer started it
        Err(e) if e.code().0 as u32 == 0x8007_0420 => Ok(true),
        Err(e) => Err(e.message()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn msix_prefix_names_one_package() {
        let p = super::msix_prefix("OpenAI.Codex_2p2nqsd0c76g0").unwrap();
        assert!(p.ends_with("\\windowsapps\\openai.codex_"), "{p}");
        assert!(!p.contains("2p2nqsd0c76g0"), "{p}");
        assert_eq!(super::msix_prefix(""), None);
        assert_eq!(super::msix_prefix("NoUnderscore"), None);
    }

    #[test]
    fn descendants_follow_the_parent_chain() {
        let procs = vec![(10, 1, "rigwise.exe".into()), (11, 10, "msedgewebview2.exe".into()), (12, 11, "msedgewebview2.exe".into()), (13, 2, "other.exe".into()), (14, 14, "loop.exe".into())];
        let d = super::descendants(10, &procs);
        assert!(d.contains(&11) && d.contains(&12));
        assert!(!d.contains(&13) && !d.contains(&14) && !d.contains(&10));
    }

    #[test]
    fn close_acts_only_on_what_find_offered() {
        // a list the window made up: nothing found for this app, so nothing is touched
        let fake = super::Blocker { pid: std::process::id(), created: super::created(std::process::id()).unwrap(), exe: "x.exe".into(), service: "Spooler".into(), label: "x".into(), loader: false };
        let rep = super::close("test.not-found", &[fake]);
        assert!(rep.closed.is_empty());
        assert_eq!(rep.failed.len(), 1);
    }

    fn own(exe: &str, pid: u32, window: bool) -> super::Own {
        super::Own { program: super::Blocker { pid, created: pid as u64, exe: exe.into(), service: String::new(), label: exe.into(), loader: false }, window }
    }

    /// A service whose process can't be opened: the service manager says whether it still runs.
    #[test]
    fn a_service_is_known_by_the_service_manager() {
        use super::{State, service_state};
        let b = super::Blocker { pid: 43020, created: 1, exe: "codex-windows-sandbox-service.exe".into(), service: "CodexSandboxService.OpenAI.Codex".into(), label: "ChatGPT".into(), loader: false };
        let row = |pid: u32, name: &str| (pid, (name.to_string(), String::new()));
        assert!(matches!(service_state(&b, &[row(43020, &b.service), row(7, "Spooler")].into()), State::Running(None)));
        assert!(matches!(service_state(&b, &[row(7, "Spooler")].into()), State::Gone));
        // no answer is not "it doesn't run"
        assert!(matches!(service_state(&b, &Default::default()), State::Unknown));
    }

    /// Without a handle the process list says whether a program has ended.
    #[test]
    fn waiting_without_a_handle() {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("ping.exe").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap();
        let b = super::Blocker { pid: c.id(), created: super::created(c.id()).unwrap(), exe: "PING.EXE".into(), service: String::new(), label: "ping".into(), loader: false };
        assert!(!super::ended(&b, None, super::Instant::now()));
        c.kill().unwrap();
        c.wait().unwrap();
        assert!(super::ended(&b, None, super::Instant::now() + super::Duration::from_secs(5)));
    }

    /// The two programs of `live_keeper`, run from hard links to this test program: "keeper" starts
    /// its server again 200 ms after each end, "server" loads the DLL. They end by themselves.
    #[test]
    #[ignore]
    fn stand_in() {
        let Some(dll) = std::env::var_os("RIGWISE_STAND_IN") else { return };
        let me = std::env::current_exe().unwrap();
        let until = super::Instant::now() + super::Duration::from_secs(60);
        if me.ends_with("server.exe") {
            unsafe { windows::Win32::System::LibraryLoader::LoadLibraryW(&super::HSTRING::from(dll.as_os_str())) }.unwrap();
            std::thread::sleep(super::Duration::from_secs(60));
            return;
        }
        while super::Instant::now() < until {
            let _ = std::process::Command::new(me.with_file_name("server.exe")).args(["blockers::tests::stand_in", "--exact", "--ignored"]).stdout(std::process::Stdio::null()).status();
            std::thread::sleep(super::Duration::from_millis(200));
        }
    }

    /// Ollama and OBS Studio with stand-ins: a program that starts its server again, which has a file
    /// of the app loaded. Both are found, the one that restarts it first, and neither comes back.
    #[test]
    #[ignore]
    fn live_keeper() {
        use std::os::windows::process::CommandExt;
        let root = std::env::temp_dir().join(format!("rigwise-keeper-{}", std::process::id()));
        let (app, other) = (root.join("app"), root.join("other"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let dll = app.join("hook.dll");
        std::fs::copy(format!("{}\\System32\\version.dll", crate::util::env("SystemRoot")), &dll).unwrap();
        for n in ["keeper.exe", "server.exe"] {
            let (me, to) = (std::env::current_exe().unwrap(), other.join(n));
            std::fs::hard_link(&me, &to).or_else(|_| std::fs::copy(&me, &to).map(|_| ())).unwrap();
        }
        // through a shell that ends: what this process started itself is never offered
        let mut c = std::process::Command::new("cmd.exe");
        c.raw_arg("/c start \"\" /b keeper.exe blockers::tests::stand_in --exact --ignored").current_dir(&other).env("RIGWISE_STAND_IN", &dll).stdout(std::process::Stdio::null()).creation_flags(0x0800_0000);
        c.status().unwrap();
        let names = |l: &[super::Blocker]| l.iter().map(|b| (b.exe.to_lowercase(), b.loader)).collect::<Vec<_>>();
        let dirs = [app.clone()];
        let both = [("keeper.exe".to_string(), true), ("server.exe".to_string(), true)];
        let wait = |want: bool| (0..100).any(|_| (names(&super::search(&dirs, &[], &[])) == both) == want || { std::thread::sleep(super::Duration::from_millis(100)); false });
        assert!(wait(true), "{:?}", super::search(&dirs, &[], &[]));
        // the server alone comes back, as Ollama's did
        let server = super::search(&dirs, &[], &[]).into_iter().find(|b| b.exe == "server.exe").unwrap();
        super::note_shown("test.keeper", &[server.clone()]);
        crate::procs::kill(server.pid, "server.exe").unwrap();
        std::thread::sleep(super::Duration::from_secs(2));
        let found = super::find("test.keeper", &dirs, &[], &[]);
        assert_eq!(names(&found), both);
        assert_ne!(found[1].pid, server.pid);
        // the new process is the same program; the one that started it wasn't shown yet
        assert_eq!(found.iter().map(|b| super::was_shown("test.keeper", b)).collect::<Vec<_>>(), [false, true]);
        let t = super::Instant::now();
        let rep = super::close("test.keeper", &found);
        println!("closed {:?}, failed {:?} in {:.1} s", rep.closed, rep.failed, t.elapsed().as_secs_f64());
        assert!(rep.failed.is_empty());
        std::thread::sleep(super::Duration::from_secs(3));
        assert!(super::search(&dirs, &[], &[]).is_empty());
        assert_eq!(super::left_closed("test.keeper"), ["keeper.exe", "server.exe"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What keeps an OBS Studio update out right now (reads only).
    #[test]
    #[ignore]
    fn live_obs_hook() {
        for b in super::search(&[crate::util::env("ProgramData").into(), crate::util::env("APPDATA").into()].map(|d: std::path::PathBuf| d.join("obs-studio-hook")), &[], &[]) {
            println!("{} {} loader={} started {}", b.pid, b.exe, b.loader, b.created);
        }
    }

    /// Another program closed for an update is named once, unless it runs again by then.
    #[test]
    fn a_closed_program_of_somebody_else_is_named() {
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        let row = |exe: &str, label: &str| ("test.left".to_string(), exe.to_string(), label.to_string());
        super::ENDED.lock().unwrap().extend([row("not-running-here.exe", "Ollama"), row("not-running-here.exe", "Ollama"), row(&me, "back again")]);
        assert!(super::left_closed("test.other").is_empty());
        assert_eq!(super::left_closed("test.left"), ["Ollama"]);
        assert!(super::left_closed("test.left").is_empty());
    }

    #[test]
    fn repeated_names_are_folded() {
        let list = ["ChatGPT.exe", "codex.exe", "ChatGPT.exe", "ChatGPT.exe"].map(String::from);
        assert_eq!(super::folded(list).replace(['、', ',', ' '], ""), "ChatGPT.exe×3codex.exe");
        assert_eq!(super::folded(vec![]), "");
    }

    /// Ollama's tray program starts its server again; a shell or a script elsewhere doesn't count.
    #[test]
    fn a_tray_program_that_restarts_its_server_is_found() {
        let procs: Vec<(u32, u32, String)> = [(5, 1, "explorer.exe"), (10, 5, "ollama app.exe"), (11, 10, "ollama.exe"), (20, 5, "python.exe"), (21, 20, "ollama.exe"), (31, 30, "ollama.exe"), (41, 10, "ollama.exe")]
            .map(|(p, q, n)| (p, q, n.to_string()))
            .to_vec();
        let path = |p: u32| match p {
            5 => "C:\\Windows\\explorer.exe".to_string(),
            20 => "D:\\dev\\python.exe".to_string(),
            10 => "C:\\Apps\\Ollama\\ollama app.exe".to_string(),
            _ => "C:\\apps\\ollama\\ollama.exe".to_string(),
        };
        // 41 is older than 10: its real parent has ended and the number was given away since
        let made = |p: u32| Some(if p == 41 { 3 } else { p as u64 });
        let k = |pid: u32| super::keeper(pid, &procs, path, made);
        assert_eq!(k(11), Some((10, "ollama app.exe".to_string())));
        for other in [5, 10, 21, 31, 41, 99] {
            assert_eq!(k(other), None, "{other}");
        }
        assert_eq!(super::keeper(11, &procs, |_| String::new(), made), None);
        // a shell and what it runs are both in System32
        let windows = crate::util::env("SystemRoot");
        assert_eq!(super::keeper(11, &procs, |p| format!("{windows}\\System32\\{p}.exe"), made), None);
    }

    /// Another program is closed only when this very program file was shown for this app.
    #[test]
    fn only_a_shown_program_file_counts() {
        let b = |pid: u32, loader: bool| super::Blocker { pid, created: 1, exe: "python.exe".into(), service: String::new(), label: "python.exe".into(), loader };
        let me = std::process::id();
        assert!(!super::was_shown("test.shown", &b(me, true)));
        super::note_shown("test.shown", &[b(me, true)]);
        assert!(super::was_shown("test.shown", &b(me, true)) && !super::was_shown("test.other", &b(me, true)));
        // a process that can't be read or has ended
        assert!(!super::was_shown("test.shown", &b(u32::MAX - 3, true)));
        // the next list replaces it
        super::note_shown("test.shown", &[b(me, false)]);
        assert!(!super::was_shown("test.shown", &b(me, true)));
    }

    /// What the window sends back for a list made before `loader` existed still fits.
    #[test]
    fn blockers_without_the_new_field() {
        let b: super::Blocker = serde_json::from_str(r#"{"pid":1,"created":2,"exe":"a.exe","label":"a"}"#).unwrap();
        assert!(b.own() && b.service.is_empty());
    }

    #[test]
    fn a_program_the_installer_opened_is_told_from_one_that_was_open() {
        let pids = |v: Vec<super::Blocker>| v.iter().map(|b| b.pid).collect::<Vec<_>>();
        // HWiNFO: not running before, open afterwards
        assert_eq!(pids(super::newly_opened(&[], &[own("HWiNFO64.EXE", 9, true)])), [9]);
        // its splash screen's title isn't its name
        let mut splash = own("HWiNFO64.EXE", 9, true);
        splash.program.label = "Analyzing...".into();
        assert_eq!(super::newly_opened(&[], &[splash])[0].label, "HWiNFO64.EXE");
        // was open, closed and brought back by the installer
        assert!(super::newly_opened(&[own("HWiNFO64.EXE", 5, true)], &[own("hwinfo64.exe", 9, true)]).is_empty());
        // was in the tray without a window, came back with one
        assert!(super::newly_opened(&[own("app.exe", 5, false)], &[own("app.exe", 9, true)]).is_empty());
        // only its background helper ran before, now its main window is open
        assert_eq!(pids(super::newly_opened(&[own("helper.exe", 5, false)], &[own("helper.exe", 5, false), own("app.exe", 9, true)])), [9]);
        // git.exe run by an editor
        assert!(super::newly_opened(&[], &[own("git.exe", 9, false)]).is_empty());
    }

    #[test]
    fn closed_for_retry_counts_once() {
        super::mark_closed_for_retry("test.retry");
        assert!(super::take_closed_for_retry("test.retry"));
        assert!(!super::take_closed_for_retry("test.retry"));
    }

    #[test]
    fn creation_time_survives_javascript() {
        // the window sends the list back through JavaScript numbers: exact only below 2^53
        let c = super::created(std::process::id()).unwrap();
        assert!(c > 13_000_000_000_000 && c < (1u64 << 53), "{c}");
    }

    #[test]
    #[ignore]
    /// Opens a copy of Windows' charmap.exe from a folder in the user's profile, the way an
    /// installer opens the program it installed, then finds it and closes it.
    fn live_opened_since() {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        // not under AppData: a test started from the Claude desktop app writes there into the
        // package's private copy, and the process then runs from another path
        let dir = std::path::PathBuf::from(crate::util::env("USERPROFILE")).join(format!("rigwise-opened-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("charmap.exe");
        std::fs::copy(r"C:\Windows\System32\charmap.exe", &exe).unwrap();
        // it exits at once without its language file (System32\<language>\charmap.exe.mui)
        for lang in std::fs::read_dir(r"C:\Windows\System32").unwrap().flatten() {
            let mui = lang.path().join("charmap.exe.mui");
            if mui.is_file() {
                std::fs::create_dir_all(dir.join(lang.file_name())).unwrap();
                std::fs::copy(&mui, dir.join(lang.file_name()).join("charmap.exe.mui")).unwrap();
            }
        }
        let dirs = [dir.clone()];
        let before = super::own_programs(&[], &dirs);
        assert!(before.is_empty(), "{before:?}");
        assert!(super::opened_since("test.opened", &before, &[], &dirs).is_empty());
        // through cmd, which exits, as an installer does
        std::process::Command::new("cmd.exe").raw_arg(format!("/c start \"\" \"{}\"", exe.display())).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x0800_0000).status().unwrap();
        let opened = super::opened_since("test.opened", &before, &[], &dirs);
        println!("{opened:?}");
        let rep = super::close("test.opened", &opened);
        println!("{rep:?}");
        for left in super::own_programs(&[], &dirs) {
            let _ = crate::procs::kill(left.program.pid, "charmap.exe");
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(opened.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["charmap.exe"]);
        assert_eq!(rep.closed, ["charmap.exe"]);
        assert!(rep.failed.is_empty() && !dir.exists());
    }

    #[test]
    #[ignore]
    /// Read-only: what would block an update of the package family in RIGWISE_MSIX_FAMILY
    /// (e.g. OpenAI.Codex_2p2nqsd0c76g0), with services and window titles. Closes nothing.
    fn live_blockers() {
        let fam = std::env::var("RIGWISE_MSIX_FAMILY").expect("RIGWISE_MSIX_FAMILY");
        let found = super::find("live", &[], &[], &[super::msix_prefix(&fam).unwrap()]);
        for b in &found {
            let st = match super::state(b) {
                super::State::Running(h) => format!("running, {}", if h.is_some() { "can be waited for" } else { "no handle" }),
                super::State::Gone => "gone".into(),
                super::State::Unknown => "unknown".into(),
            };
            println!("{b:?}: {st}");
        }
        assert!(!found.is_empty());
    }
}
