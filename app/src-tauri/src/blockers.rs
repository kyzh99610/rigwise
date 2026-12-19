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
    SERVICE_START, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_WIN32, StartServiceW,
};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
use windows::core::{BOOL, HSTRING, PCWSTR};

/// How long windows get to close themselves before the process is ended.
const GRACE: Duration = Duration::from_secs(10);
/// How long a service gets to stop.
const SERVICE_STOP_WAIT: Duration = Duration::from_secs(20);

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
}

#[derive(Serialize, Debug, Default)]
pub struct CloseReport {
    pub closed: Vec<String>,
    pub failed: Vec<String>,
}

/// Services stopped for an update, started again when that app's update is over: (app id, service).
static STOPPED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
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

/// `find` without remembering the list for `close`: what is running now, to name before an update.
pub fn search(machine_dirs: &[PathBuf], user_dirs: &[PathBuf], prefixes: &[String]) -> Vec<Blocker> {
    let profile = dir_prefix(&PathBuf::from(util::env("USERPROFILE"))).filter(|p| p.len() > 4);
    let mut machine: Vec<String> = machine_dirs.iter().filter_map(dir_prefix).collect();
    machine.extend(prefixes.iter().map(|p| p.to_lowercase()));
    let user: Vec<String> = user_dirs.iter().filter_map(dir_prefix).filter(|d| profile.as_ref().is_some_and(|p| d.starts_with(p) && d.len() > p.len())).collect();
    let all: Vec<String> = machine.iter().chain(&user).cloned().collect();
    let mut found = vec![];
    if !all.is_empty() {
        let procs = processes();
        let me = std::process::id();
        let mine = descendants(me, &procs);
        let session = session_of(me);
        let services = service_pids();
        let wins = top_windows();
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
                None => {
                    let title = wins.iter().find(|(p, _, t)| *p == pid && !t.trim().is_empty()).map(|(_, _, t)| t.trim().to_string());
                    (String::new(), title.unwrap_or_else(|| exe.clone()))
                }
            };
            found.push(Blocker { pid, created, exe: exe.clone(), service, label });
        }
    }
    found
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
    let mut alive: Vec<(&Blocker, Owned)> = vec![];
    let mut gone: Vec<&Blocker> = vec![];
    for b in list {
        match state(b) {
            State::Running(h) => alive.push((b, h)),
            State::Gone => gone.push(b),
            State::Unknown => {
                util::log(&tr!("{app}：查不到 {name}（进程 {pid}）现在的状态，没有动它", app, name = b.label, pid = b.pid));
                rep.failed.push(tr!("{name}：查不到它现在的状态，请重新扫描", name = b.label));
            }
        }
    }
    let services = service_pids();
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
            Err(e) => {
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
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        if unsafe { WaitForSingleObject(h.0, left) } == WAIT_OBJECT_0 {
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
    rep
}

/// A blocker as the result text names it.
pub fn shown(b: &Blocker) -> String {
    if b.service.is_empty() { b.label.clone() } else { tr!("{name}（后台服务）", name = b.label) }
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
    /// still the process `find` saw, with a handle that keeps its id from being reused
    Running(Owned),
    Gone,
    /// couldn't be opened or read: not "closed", not to be touched
    Unknown,
}

fn state(b: &Blocker) -> State {
    let h = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, b.pid) } {
        Ok(h) => Owned(h),
        // no process with this id any more
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return State::Gone,
        Err(_) => return State::Unknown,
    };
    if unsafe { WaitForSingleObject(h.0, 0) } == WAIT_OBJECT_0 {
        return State::Gone;
    }
    match times(h.0) {
        Some(t) if t == b.created => State::Running(h),
        // the id belongs to a newer process: the one `find` saw has exited
        Some(_) => State::Gone,
        None => State::Unknown,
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

fn stop_service(name: &str) -> Result<(), String> {
    let (_scm, h) = open_service(name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    let mut st = SERVICE_STATUS::default();
    unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut st) }.map_err(|e| e.message())?;
    let t = Instant::now();
    while t.elapsed() < SERVICE_STOP_WAIT {
        if unsafe { QueryServiceStatus(h.0, &mut st) }.is_ok() && st.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(tr!("{s} 秒内没有停下来", s = SERVICE_STOP_WAIT.as_secs()))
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
        let fake = super::Blocker { pid: std::process::id(), created: super::created(std::process::id()).unwrap(), exe: "x.exe".into(), service: "Spooler".into(), label: "x".into() };
        let rep = super::close("test.not-found", &[fake]);
        assert!(rep.closed.is_empty());
        assert_eq!(rep.failed.len(), 1);
    }

    #[test]
    fn creation_time_survives_javascript() {
        // the window sends the list back through JavaScript numbers: exact only below 2^53
        let c = super::created(std::process::id()).unwrap();
        assert!(c > 13_000_000_000_000 && c < (1u64 << 53), "{c}");
    }

    #[test]
    #[ignore]
    /// Read-only: what would block an update of the package family in RIGWISE_MSIX_FAMILY
    /// (e.g. OpenAI.Codex_2p2nqsd0c76g0), with services and window titles. Closes nothing.
    fn live_blockers() {
        let fam = std::env::var("RIGWISE_MSIX_FAMILY").expect("RIGWISE_MSIX_FAMILY");
        let found = super::find("live", &[], &[], &[super::msix_prefix(&fam).unwrap()]);
        for b in &found {
            println!("{b:?}");
        }
        assert!(!found.is_empty());
    }
}
