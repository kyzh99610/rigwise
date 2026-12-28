//! Process list like Task Manager's "Details" tab / Resource Monitor: CPU split into kernel and user
//! time, memory, I/O rate, threads, handles. One NtQuerySystemInformation call returns all of it for
//! every process, system ones included, without administrator rights (Task Manager uses the same call).

use serde::Serialize;
use std::collections::HashMap;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
};
use windows::core::PWSTR;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
    fn NtQueryInformationProcess(process: HANDLE, class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// PROCESSINFOCLASS ProcessCommandLineInformation (Windows 8.1+): a UNICODE_STRING followed by the text.
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

/// A process's command line ("" when it can't be opened: protected, or elevated while we aren't).
pub(crate) fn command_line(pid: u32) -> String {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
    let h = Owned(h);
    let mut buf = vec![0u64; 512]; // 4 KB, u64 for the pointer's alignment
    let mut ret = 0u32;
    let mut st = unsafe { NtQueryInformationProcess(h.0, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr() as *mut _, (buf.len() * 8) as u32, &mut ret) };
    if st == STATUS_INFO_LENGTH_MISMATCH && ret as usize <= 1 << 20 {
        buf = vec![0u64; (ret as usize).div_ceil(8)];
        st = unsafe { NtQueryInformationProcess(h.0, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr() as *mut _, (buf.len() * 8) as u32, &mut ret) };
    }
    if st < 0 {
        return String::new();
    }
    // UNICODE_STRING { Length: u16 (bytes), MaximumLength: u16, Buffer: *const u16 }
    let len = (buf[0] & 0xFFFF) as usize / 2;
    let ptr = buf[1] as *const u16;
    let start = buf.as_ptr() as usize;
    let end = start + buf.len() * 8;
    // the text sits in our own buffer, right after the header; refuse anything else
    if len == 0 || (ptr as usize) < start || ptr as usize + len * 2 > end {
        return String::new();
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// (process id, exe name) of every running process.
pub(crate) fn list() -> Vec<(u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = vec![];
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return out };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        let w = &pe.szExeFile;
        out.push((pe.th32ProcessID, String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])));
        more = unsafe { Process32NextW(snap.0, &mut pe) }.is_ok();
    }
    out
}

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const SYSTEM_CODEINTEGRITY_INFORMATION: u32 = 103;

/// Windows' code integrity options (winternl.h SYSTEM_CODEINTEGRITY_INFORMATION: Length, then the
/// CODEINTEGRITY_OPTION_* flags); readable without admin rights.
pub(crate) fn code_integrity_options() -> Option<u32> {
    let mut v = [8u32, 0];
    let mut ret = 0u32;
    let st = unsafe { NtQuerySystemInformation(SYSTEM_CODEINTEGRITY_INFORMATION, v.as_mut_ptr() as *mut _, 8, &mut ret) };
    (st >= 0).then_some(v[1])
}
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;

#[derive(Serialize, Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub path: String,
    /// share of the whole CPU, 0–100
    pub cpu: f64,
    pub kernel: f64,
    /// private working set (what Task Manager's "Memory" column shows)
    pub memory: u64,
    /// committed private memory
    pub commit: u64,
    pub working_set: u64,
    /// bytes per second (file, network and device I/O together)
    pub io_read: f64,
    pub io_write: f64,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    /// creation time (FILETIME, 100 ns since 1601); with pid it names one process for sure
    #[serde(skip)]
    pub created: u64,
}

#[derive(Clone, Copy)]
struct Prev {
    kernel: u64,
    user: u64,
    read: u64,
    write: u64,
    created: u64,
}

pub struct Tracker {
    prev: HashMap<u32, Prev>,
    at: Option<Instant>,
    lps: f64,
    paths: HashMap<(u32, u64), String>,
    buf: Vec<u64>,
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn rd<T: Copy>(b: &[u8], off: usize) -> T {
    unsafe { std::ptr::read_unaligned(b.as_ptr().add(off) as *const T) }
}

pub(crate) fn image_path(pid: u32) -> String {
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
    let h = Owned(h);
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok() {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Tracker {
            prev: HashMap::new(),
            at: None,
            lps: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64,
            paths: HashMap::new(),
            buf: vec![0u64; 256 * 1024],
        }
    }

    fn query(&mut self) -> Option<&[u8]> {
        for _ in 0..4 {
            let mut need = 0u32;
            let bytes = (self.buf.len() * 8) as u32;
            let st = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, self.buf.as_mut_ptr() as *mut _, bytes, &mut need) };
            if st == STATUS_INFO_LENGTH_MISMATCH {
                self.buf = vec![0u64; (need as usize + 65536) / 8];
                continue;
            }
            if st < 0 {
                return None;
            }
            let b = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const u8, bytes as usize) };
            return Some(b);
        }
        None
    }

    pub fn sample(&mut self) -> Vec<Proc> {
        let now = Instant::now();
        let dt = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.at = Some(now);
        let lps = self.lps;
        let mut raw: Vec<(Proc, Prev)> = vec![];
        {
            let Some(b) = self.query() else { return vec![] };
            let mut off = 0usize;
            loop {
                if off + 0x100 > b.len() {
                    break;
                }
                let e = &b[off..];
                let next: u32 = rd(e, 0x00);
                let pid = rd::<usize>(e, 0x50) as u32;
                let name = {
                    let len = rd::<u16>(e, 0x38) as usize / 2;
                    let ptr = rd::<usize>(e, 0x40) as *const u16;
                    if ptr.is_null() || len == 0 {
                        if pid == 0 { String::new() } else { "System".into() }
                    } else {
                        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
                    }
                };
                if pid != 0 {
                    let p = Proc {
                        pid,
                        parent: rd::<usize>(e, 0x58) as u32,
                        name,
                        threads: rd(e, 0x04),
                        handles: rd(e, 0x60),
                        session: rd(e, 0x64),
                        memory: rd::<i64>(e, 0x08).max(0) as u64,
                        working_set: rd::<usize>(e, 0x90) as u64,
                        commit: rd::<usize>(e, 0xB8) as u64,
                        ..Default::default()
                    };
                    let cur = Prev {
                        user: rd::<i64>(e, 0x28) as u64,
                        kernel: rd::<i64>(e, 0x30) as u64,
                        read: rd::<i64>(e, 0xE8) as u64,
                        write: rd::<i64>(e, 0xF0) as u64,
                        created: rd::<i64>(e, 0x20) as u64,
                    };
                    raw.push((p, cur));
                }
                if next == 0 {
                    break;
                }
                off += next as usize;
            }
        }
        let mut next: HashMap<u32, Prev> = HashMap::new();
        let mut out = Vec::with_capacity(raw.len());
        for (mut p, cur) in raw {
            if let Some(pr) = self.prev.get(&p.pid).filter(|pr| pr.created == cur.created && dt > 0.0) {
                let scale = 100.0 / (dt * 1e7 * lps);
                p.kernel = cur.kernel.saturating_sub(pr.kernel) as f64 * scale;
                p.cpu = p.kernel + cur.user.saturating_sub(pr.user) as f64 * scale;
                p.io_read = cur.read.saturating_sub(pr.read) as f64 / dt;
                p.io_write = cur.write.saturating_sub(pr.write) as f64 / dt;
            }
            let key = (p.pid, cur.created);
            if !self.paths.contains_key(&key) {
                self.paths.insert(key, image_path(p.pid));
            }
            p.path = self.paths.get(&key).cloned().unwrap_or_default();
            p.created = cur.created;
            next.insert(p.pid, cur);
            out.push(p);
        }
        self.paths.retain(|(pid, created), _| next.get(pid).is_some_and(|x| x.created == *created));
        self.prev = next;
        out
    }
}

/// Processes Windows can't run without; ending one crashes or logs out the whole system.
const CRITICAL: &[&str] = &[
    "system", "registry", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe",
    "svchost.exe", "fontdrvhost.exe", "dwm.exe", "memory compression", "secure system", "lsm.exe", "sihost.exe",
];

/// `name` in lower case, with ".exe" where it has one.
pub fn is_critical(name: &str) -> bool {
    CRITICAL.contains(&name)
}

pub fn kill(pid: u32, name: &str) -> Result<(), String> {
    let n = name.to_lowercase();
    if CRITICAL.contains(&n.as_str()) || pid <= 4 {
        return Err(tr!("{name} 是 Windows 运行必需的系统进程，结束它会导致蓝屏或注销，已拦下", name));
    }
    if pid == std::process::id() {
        return Err(tr!("不能结束机灵自己"));
    }
    let h = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(|_| tr!("没有权限结束这个进程（可能需要以管理员身份运行）"))?;
    let h = Owned(h);
    // The list can be a few seconds old: make sure this number still belongs to the same program
    // (Windows reuses process numbers), and check the deny-list against the real name.
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // a name that can't be read can't be checked against the deny-list: end nothing
    unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }
        .map_err(|_| tr!("读不到这个进程的程序名，为了安全没有结束它"))?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    let real = path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    if CRITICAL.contains(&real.as_str()) {
        return Err(tr!("{name} 是 Windows 运行必需的系统进程，结束它会导致蓝屏或注销，已拦下", name = real));
    }
    if real != n {
        return Err(tr!("{name} 已经退出了，这个进程编号现在属于 {real}。没有结束任何程序，请等列表刷新后再试", name, real));
    }
    unsafe { TerminateProcess(h.0, 1) }.map_err(|e| tr!("结束失败：{e}", e))
}

/// The exe names of all running processes, lower case, without ".exe" (names only, so elevated and
/// protected processes are listed too).
pub fn exe_names() -> Vec<String> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut names = vec![];
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return names };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        let w = &pe.szExeFile;
        let exe = String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]).to_lowercase();
        names.push(exe.strip_suffix(".exe").unwrap_or(&exe).to_string());
        more = unsafe { Process32NextW(snap.0, &mut pe) }.is_ok();
    }
    names
}

/// Does some process run `exe` (a full path)? A process of that file name whose path can't be read
/// counts as running it.
pub fn runs(exe: &std::path::Path) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let Some(name) = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { return false };
    let want = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return true };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        let w = &pe.szExeFile;
        if String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]).to_lowercase() == name {
            let p = image_path(pe.th32ProcessID).to_lowercase();
            if p.is_empty() || p == want {
                return true;
            }
        }
        more = unsafe { Process32NextW(snap.0, &mut pe) }.is_ok();
    }
    false
}

/// Running programs (exe name without ".exe") that run an exe or have a DLL loaded from one of
/// `dirs`: an installer that has to replace those files fails while they are loaded. Processes we
/// may not open (protected ones, or elevated ones when we are not) are not seen. Our own process
/// is skipped.
pub fn using_files_in(dirs: &[std::path::PathBuf]) -> Vec<String> {
    let prefixes: Vec<String> = dirs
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
    if prefixes.is_empty() {
        return vec![];
    }
    loading(|path| prefixes.iter().any(|p| path.starts_with(p)))
}

/// The same for every file `wanted` says yes to (it gets the full path in lower case).
pub(crate) fn loading(wanted: impl Fn(&str) -> bool) -> Vec<String> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW, MODULEENTRY32W, PROCESSENTRY32W,
        TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
    };
    let mut names: Vec<String> = vec![];
    let wide = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
    let me = std::process::id();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return names };
    let snap = Owned(snap);
    let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snap.0, &mut pe) }.is_ok();
    while more {
        let pid = pe.th32ProcessID;
        if pid > 4 && pid != me {
            if let Ok(ms) = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) } {
                let ms = Owned(ms);
                let mut m = MODULEENTRY32W { dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
                let mut ok = unsafe { Module32FirstW(ms.0, &mut m) }.is_ok();
                while ok {
                    let path = wide(&m.szExePath).to_lowercase();
                    if wanted(&path) {
                        let exe = wide(&pe.szExeFile);
                        names.push(exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(&exe).to_string());
                        break;
                    }
                    ok = unsafe { Module32NextW(ms.0, &mut m) }.is_ok();
                }
            }
        }
        more = unsafe { Process32NextW(snap.0, &mut pe) }.is_ok();
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

#[cfg(test)]
mod tests {
    #[test]
    fn runs_exe_by_path() {
        let me = std::env::current_exe().unwrap();
        assert!(super::runs(&me));
        // same file name in another folder: not this process
        assert!(!super::runs(&std::env::temp_dir().join("rigwise-no-such-dir").join(me.file_name().unwrap())));
    }

    #[test]
    fn running_exe_names() {
        let me = std::env::current_exe().unwrap();
        let stem = me.file_stem().unwrap().to_string_lossy().to_lowercase();
        assert!(super::exe_names().contains(&stem));
    }

    #[test]
    fn runs_by_full_path() {
        let me = std::env::current_exe().unwrap();
        assert!(super::runs(&me));
        // the same file name in another folder: a Chrome Beta beside a running Chrome
        let other = std::env::temp_dir().join("rigwise-not-here").join(me.file_name().unwrap());
        assert!(!super::runs(&other));
        assert!(!super::runs(std::path::Path::new(r"C:\nothing-runs-this-rigwise-test.exe")));
    }

    #[test]
    fn command_lines() {
        // a child with a known command line
        let mut c = std::process::Command::new(r"C:\Windows\System32\PING.EXE").args(["-n", "5", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let line = super::command_line(c.id());
        let _ = c.kill();
        assert!(line.to_lowercase().contains("ping.exe") && line.ends_with("-n 5 127.0.0.1"), "{line:?}");
        assert!(super::list().iter().any(|(pid, _)| *pid == std::process::id()));
        assert_eq!(super::command_line(u32::MAX - 3), "");
    }

    #[test]
    fn programs_using_a_folder() {
        assert!(super::using_files_in(&[]).is_empty());
        // a child that runs from System32 until it is stopped below: with 5 pings (4 seconds) it was gone
        // before a busy PC got to it (13900KS, beside six page tests, 2026-12-28)
        let mut c = std::process::Command::new(r"C:\Windows\System32\PING.EXE").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let users = super::using_files_in(&[std::path::PathBuf::from(r"C:\Windows\System32")]);
        let _ = c.kill();
        assert!(users.iter().any(|n| n.eq_ignore_ascii_case("ping")), "{users:?}");
        assert!(super::using_files_in(&[std::path::PathBuf::from(r"C:\No\Such\Folder")]).is_empty());
    }

    #[test]
    fn layout_matches_own_process() {
        let mut t = super::Tracker::new();
        let list = t.sample();
        let me = list.iter().find(|p| p.pid == std::process::id()).expect("own process listed");
        assert!(me.name.to_lowercase().contains("rigwise"), "{}", me.name);
        assert!(me.threads >= 1 && me.handles > 10 && me.working_set > 1 << 20 && me.commit > 1 << 20, "{me:?}");
        assert!(list.iter().any(|p| p.pid == 4 && p.name == "System"));
        assert!(list.len() > 20);
    }
}
