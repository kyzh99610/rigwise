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
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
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

/// Processes that run an exe or have a DLL loaded from one of `dirs`, or whose program file starts
/// with one of `prefixes` (see `msix_prefix`). RigWise itself and the untouchable ones are left out.
pub fn find(dirs: &[PathBuf], prefixes: &[String]) -> Vec<Blocker> {
    let mut pre: Vec<String> = dirs
        .iter()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| {
            let mut s = d.to_string_lossy().replace('/', "\\").to_lowercase();
            if !s.ends_with('\\') {
                s.push('\\');
            }
            s
        })
        .collect();
    pre.extend(prefixes.iter().map(|p| p.to_lowercase()));
    if pre.is_empty() {
        return vec![];
    }
    let me = std::process::id();
    let mut hits = vec![];
    for (pid, exe) in processes() {
        if pid <= 4 || pid == me || untouchable(&exe.to_lowercase()) {
            continue;
        }
        let path = crate::procs::image_path(pid).to_lowercase();
        let hit = (!path.is_empty() && pre.iter().any(|p| path.starts_with(p))) || loads_from(pid, &pre);
        if !hit {
            continue;
        }
        if let Some(created) = created(pid) {
            hits.push((pid, created, exe));
        }
    }
    if hits.is_empty() {
        return vec![];
    }
    let services = service_pids();
    let wins = top_windows();
    hits.into_iter()
        .map(|(pid, created, exe)| {
            let (service, label) = match services.get(&pid) {
                Some((name, display)) => (name.clone(), if display.is_empty() { name.clone() } else { display.clone() }),
                None => {
                    let title = wins.iter().find(|(p, _, t)| *p == pid && !t.trim().is_empty()).map(|(_, _, t)| t.trim().to_string());
                    (String::new(), title.unwrap_or_else(|| exe.clone()))
                }
            };
            Blocker { pid, created, exe, service, label }
        })
        .collect()
}

/// Close what blocks `app`'s update: stop its services, ask its windows to close, then end what
/// is still running after the grace period. Every step is logged.
pub fn close(app: &str, list: &[Blocker]) -> CloseReport {
    let mut rep = CloseReport::default();
    let alive: Vec<(&Blocker, Owned)> = list.iter().filter_map(|b| still_running(b).map(|h| (b, h))).collect();
    for (b, _) in alive.iter().filter(|(b, _)| !b.service.is_empty()) {
        match stop_service(&b.service) {
            Ok(()) => {
                util::log(&tr!("{app}：已停止服务 {name}（{svc}），更新完后重新启动它", app, name = b.label, svc = b.service));
                STOPPED.lock().unwrap_or_else(|e| e.into_inner()).push((app.to_string(), b.service.clone()));
            }
            Err(e) => util::log(&tr!("{app}：服务 {name} 没能停下：{e}", app, name = b.label, e)),
        }
    }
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
    for (b, h) in &alive {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
        if unsafe { WaitForSingleObject(h.0, left) } == WAIT_OBJECT_0 {
            util::log(&tr!("{app}：{name} 已退出", app, name = b.label));
            rep.closed.push(b.label.clone());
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
    for b in list.iter().filter(|b| !alive.iter().any(|(a, _)| a.pid == b.pid)) {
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
            Ok(()) => {
                util::log(&tr!("{app}：已重新启动服务 {name}", app, name = n));
                tr!("✔ 已重新启动之前停下的服务 {name}", name = n)
            }
            Err(e) => {
                util::log(&tr!("{app}：服务 {name} 没能重新启动：{e}", app, name = n, e));
                tr!("⚠ 服务 {name} 没能重新启动（{e}）。重启电脑，或在 Windows 的“服务”里启动它", name = n, e)
            }
        })
        .collect()
}

fn processes() -> Vec<(u32, String)> {
    let mut out = vec![];
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return out };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        out.push((pe.th32ProcessID, wide(&pe.szExeFile)));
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
fn still_running(b: &Blocker) -> Option<Owned> {
    let h = Owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, b.pid) }.ok()?);
    if times(h.0)? != b.created || unsafe { WaitForSingleObject(h.0, 0) } == WAIT_OBJECT_0 {
        return None;
    }
    Some(h)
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

fn start_service(name: &str) -> Result<(), String> {
    let (_scm, h) = open_service(name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    match unsafe { StartServiceW(h.0, None) } {
        Ok(()) => Ok(()),
        // ERROR_SERVICE_ALREADY_RUNNING: the update's own installer started it
        Err(e) if e.code().0 as u32 == 0x8007_0420 => Ok(()),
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
        let found = super::find(&[], &[super::msix_prefix(&fam).unwrap()]);
        for b in &found {
            println!("{b:?}");
        }
        assert!(!found.is_empty());
    }
}
