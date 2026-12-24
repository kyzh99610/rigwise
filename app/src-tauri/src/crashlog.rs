//! Native crash log. When the process dies of an unhandled exception (an access violation and the
//! like, which Rust's panic hook never sees), this writes `crash-<time>-<pid>.txt` into the logs
//! folder: the exception, the module holding the faulting address, the possible return addresses
//! on the stack, and the modules unloaded during this run.
//!
//! Windows Error Reporting names only modules that are still loaded, so a call into a DLL that was
//! already unloaded shows there as an "unknown" module at offset 0; ntdll's unload trace
//! (RtlGetUnloadEventTraceEx, the last 64 unloads) names such a module. Written after rigwise.exe
//! on the Ryzen 9 9950X / ASUS ROG CROSSHAIR X870E APEX (2026-12-19, debug build) ended with an
//! execute fault outside every module one second after a driver batch (NVIDIA 616.56 → 621.47
//! among it). That one turned out to be a jump to address 0 through a null pointer in the old
//! driver's nvml.dll (see `nvml::DriverSwap`); WER reports it the same way, and so does this file:
//! RIP 0, with the return address into the module that made the call first on the stack.
//!
//! Read-only and best effort. Windows Error Reporting still gets the crash afterwards.
//!
//! Panics (Rust's own errors) leave a line in the day's log, with the place in the code: a release
//! has no console, so one in a background thread used to leave nothing at all, and one in a job only
//! "internal error" in the window. When it keeps the window from opening, a box says so.

use std::ffi::c_void;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
use windows::core::PCWSTR;

static DIR: OnceLock<PathBuf> = OnceLock::new();
/// One crash file per process: a second fault while writing (or the unhandled filter after the
/// vectored handler wrote) adds nothing.
static WRITTEN: AtomicBool = AtomicBool::new(false);

/// EXCEPTION_RECORD (x64)
#[repr(C)]
struct ExceptionRecord {
    code: u32,
    flags: u32,
    next: *const ExceptionRecord,
    address: usize,
    params: u32,
    info: [usize; 15],
}

/// EXCEPTION_POINTERS; the CONTEXT is read by offset (winnt.h, x64): Rsp at 0x98, Rip at 0xF8.
#[repr(C)]
struct ExceptionPointers {
    record: *const ExceptionRecord,
    context: *const u8,
}

const CONTEXT_RSP: usize = 0x98;
const CONTEXT_RIP: usize = 0xF8;

type Handler = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetUnhandledExceptionFilter(filter: Option<Handler>) -> Option<Handler>;
    fn AddVectoredExceptionHandler(first: u32, handler: Handler) -> *mut c_void;
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// Documented in Microsoft Learn (RtlGetUnloadEventTraceEx): pointers to ntdll's element size,
    /// element count, and the variable that holds the trace array's address.
    fn RtlGetUnloadEventTraceEx(size: *mut *const u32, count: *mut *const u32, trace: *mut *const c_void);
}

const ACCESS_VIOLATION: u32 = 0xC000_0005;
/// EXCEPTION_RECORD.ExceptionInformation[0] of an access violation: 8 = execute (DEP)
const EXECUTE: usize = 8;
const CONTINUE_SEARCH: i32 = 0;

/// Installs the handlers; the file goes into the logs folder.
pub fn install() {
    install_to(crate::util::sub_dir("logs"));
    log_panics(|line, text| {
        crate::util::log(line);
        // the window thread, before there is a window: WebView2 missing, damaged or its folder unusable
        if !WINDOW_UP.load(Ordering::SeqCst) && std::thread::current().name() == Some("main") {
            cannot_start(text);
        }
    });
}

/// The main window exists: from now on an error on its thread shows no box of its own.
static WINDOW_UP: AtomicBool = AtomicBool::new(false);

pub fn window_is_up() {
    WINDOW_UP.store(true, Ordering::SeqCst);
}

/// Hands every panic to `tell`: the line for the log, and the bare message. At most 50 per run, so
/// that something failing over and over can't fill the log.
fn log_panics(tell: impl Fn(&str, &str) + Send + Sync + 'static) {
    static TOLD: AtomicU32 = AtomicU32::new(0);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if TOLD.fetch_add(1, Ordering::SeqCst) < 50 {
            let text = info.payload_as_str().unwrap_or("no message");
            let place = info.location().map(|l| l.to_string()).unwrap_or_default();
            let thread = std::thread::current();
            tell(&format!("panic in thread \"{}\" at {place}: {text} (RigWise {})", thread.name().unwrap_or("unnamed"), env!("CARGO_PKG_VERSION")), text);
        }
        before(info);
    }));
}

fn cannot_start(error: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::HSTRING;
    let dir = crate::util::sub_dir("logs");
    let text = tr!("机灵打不开窗口：{e}\n\n窗口要靠微软的 WebView2 组件显示，多半是它缺失或损坏了。先重启电脑再试；还不行，到微软官网下载安装“WebView2 Runtime”，再打开机灵。\n\n日志在：{dir}", e = error, dir = dir.display());
    // a hidden test run of a debug build shows nothing on the screen
    if cfg!(debug_assertions) && std::env::var_os("RIGWISE_DEBUG_HIDDEN").is_some() {
        return crate::util::log(&text);
    }
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(tr!("机灵 RigWise")), MB_OK | MB_ICONERROR);
    }
}

fn install_to(dir: PathBuf) {
    if DIR.set(dir).is_err() {
        return;
    }
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled));
        // last in the chain of vectored handlers, see `vectored`
        AddVectoredExceptionHandler(0, vectored);
    }
}

unsafe extern "system" fn unhandled(p: *const ExceptionPointers) -> i32 {
    unsafe { write(p, "unhandled exception") };
    CONTINUE_SEARCH
}

/// Acts only on an execute fault (DEP), which no code handles: by the time it would reach the
/// unhandled filter, a library may have put its own filter in place of this module's.
unsafe extern "system" fn vectored(p: *const ExceptionPointers) -> i32 {
    let r = unsafe { &*(*p).record };
    if r.code == ACCESS_VIOLATION && r.params >= 2 && r.info[0] == EXECUTE {
        unsafe { write(p, "execute fault, first chance") };
    }
    CONTINUE_SEARCH
}

unsafe fn write(p: *const ExceptionPointers, how: &str) {
    if WRITTEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(dir) = DIR.get() else { return };
    let (r, ctx) = unsafe { (&*(*p).record, (*p).context) };
    let rip = unsafe { (ctx.add(CONTEXT_RIP) as *const usize).read_unaligned() };
    let rsp = unsafe { (ctx.add(CONTEXT_RSP) as *const usize).read_unaligned() };
    let text = report(r, rip, rsp, how);
    let name = format!("crash-{}-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S"), std::process::id());
    let _ = std::fs::write(dir.join(name), text);
}

fn report(r: &ExceptionRecord, rip: usize, rsp: usize, how: &str) -> String {
    let unloaded = unloaded_modules();
    let mut s = String::new();
    let _ = writeln!(s, "RigWise {} crashed ({how})", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(s, "process {}, thread {}, {}", std::process::id(), unsafe { GetCurrentThreadId() }, chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    let _ = write!(s, "exception 0x{:08X} at 0x{:X}", r.code, r.address);
    if r.code == ACCESS_VIOLATION && r.params >= 2 {
        let kind = match r.info[0] {
            0 => "read",
            1 => "write",
            EXECUTE => "execute",
            _ => "access",
        };
        let _ = write!(s, " ({kind} of 0x{:X})", r.info[1]);
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "rip 0x{rip:X} = {}", describe(rip, &unloaded).unwrap_or_else(|| "in no module, loaded or unloaded".into()));
    let _ = writeln!(s, "rsp 0x{rsp:X}");
    let _ = writeln!(s, "\npossible return addresses on the stack:");
    for (off, v, d) in stack_hits(rsp, &unloaded) {
        let _ = writeln!(s, "  rsp+0x{off:04X}  0x{v:X}  {d}");
    }
    let _ = writeln!(s, "\nmodules unloaded during this run (oldest first):");
    if unloaded.is_empty() {
        let _ = writeln!(s, "  none");
    }
    for u in &unloaded {
        let _ = writeln!(s, "  #{:<4} 0x{:X}-0x{:X}  {}", u.seq, u.base, u.base + u.size, u.name);
    }
    s
}

/// The module that holds `a`, loaded first (another DLL may sit where an unloaded one was), else
/// the newest unloaded one that held it.
fn describe(a: usize, unloaded: &[Unloaded]) -> Option<String> {
    if let Some((path, base)) = loaded_module(a) {
        return Some(format!("{path}+0x{:X}", a - base));
    }
    unloaded.iter().rev().find(|u| a >= u.base && a < u.base + u.size).map(|u| format!("{} (UNLOADED, #{})+0x{:X}", u.name, u.seq, a - u.base))
}

fn loaded_module(a: usize) -> Option<(String, usize)> {
    let mut h = HMODULE::default();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    unsafe { GetModuleHandleExW(flags, PCWSTR(a as *const u16), &mut h) }.ok()?;
    let mut buf = [0u16; 520];
    let n = unsafe { GetModuleFileNameW(Some(h), &mut buf) } as usize;
    Some((String::from_utf16_lossy(&buf[..n]), h.0 as usize))
}

/// Values on the stack above `rsp` that point into a module: return addresses, among others.
fn stack_hits(rsp: usize, unloaded: &[Unloaded]) -> Vec<(usize, usize, String)> {
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    if rsp == 0 || unsafe { VirtualQuery(Some(rsp as *const c_void), &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return vec![];
    }
    let end = (mbi.BaseAddress as usize + mbi.RegionSize).min(rsp + 0x4000);
    let mut out = Vec::new();
    let mut a = rsp & !7;
    while a + 8 <= end && out.len() < 40 {
        let v = unsafe { (a as *const usize).read() };
        if v > 0x10000
            && let Some(d) = describe(v, unloaded)
        {
            out.push((a - rsp, v, d));
        }
        a += 8;
    }
    out
}

struct Unloaded {
    name: String,
    base: usize,
    size: usize,
    seq: u32,
}

/// ntdll's unload trace, oldest first. RTL_UNLOAD_EVENT_TRACE: BaseAddress, SizeOfImage,
/// Sequence, TimeDateStamp, CheckSum, ImageName[32], Version[2].
fn unloaded_modules() -> Vec<Unloaded> {
    let (mut size, mut count, mut trace) = (std::ptr::null(), std::ptr::null(), std::ptr::null());
    unsafe { RtlGetUnloadEventTraceEx(&mut size, &mut count, &mut trace) };
    if size.is_null() || count.is_null() || trace.is_null() {
        return vec![];
    }
    let (size, count) = unsafe { (*size as usize, *count as usize) };
    let array = unsafe { *(trace as *const *const u8) };
    if array.is_null() || size < 92 || count > 1024 {
        return vec![];
    }
    let mut v: Vec<Unloaded> = (0..count)
        .filter_map(|i| unsafe {
            let e = array.add(i * size);
            let base = (e as *const usize).read_unaligned();
            if base == 0 {
                return None;
            }
            let name: [u16; 32] = (e.add(28) as *const [u16; 32]).read_unaligned();
            let len = name.iter().position(|&c| c == 0).unwrap_or(32);
            Some(Unloaded {
                name: String::from_utf16_lossy(&name[..len]),
                base,
                size: (e.add(8) as *const usize).read_unaligned(),
                seq: (e.add(16) as *const u32).read_unaligned(),
            })
        })
        .collect();
    v.sort_by_key(|u| u.seq);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{s, w};

    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
    }

    /// A panic in a background thread leaves one line with the thread, the place and the message.
    #[test]
    fn a_panic_leaves_a_line() {
        static LINES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);
        log_panics(|line, _| LINES.lock().unwrap_or_else(|e| e.into_inner()).push(line.to_string()));
        let r = std::thread::Builder::new().name("sampler".into()).spawn(|| panic!("test panic {}", 41 + 1)).unwrap().join();
        let _ = std::panic::take_hook();
        assert!(r.is_err());
        let lines = LINES.lock().unwrap_or_else(|e| e.into_inner());
        let l = lines.iter().find(|l| l.contains("test panic 42")).expect("a line for the panic");
        assert!(l.starts_with("panic in thread \"sampler\" at ") && l.contains("crashlog.rs:"), "{l}");
    }

    /// The unload trace names a DLL that was loaded and freed in this process.
    #[test]
    fn unload_trace_names_a_freed_dll() {
        unsafe {
            assert!(GetModuleHandleW(w!("mscms.dll")).is_err(), "mscms.dll is loaded already");
            let lib = LoadLibraryExW(w!("mscms.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).unwrap();
            let base = lib.0 as usize;
            FreeLibrary(lib).unwrap();
            let u = unloaded_modules();
            let hit = u.iter().rev().find(|u| u.base == base).expect("mscms.dll not in the unload trace");
            assert!(hit.name.eq_ignore_ascii_case("mscms.dll"), "{}", hit.name);
            assert!(hit.size > 0x1000);
            assert!(describe(base + 0x1234, &u).unwrap().contains("mscms.dll (UNLOADED"));
        }
    }

    /// A child process calls into a DLL it has just freed, as the crash above was first taken for; it must end with
    /// an access violation and leave a crash file that names that DLL. Ignored: Windows Error
    /// Reporting files a report for the child each run.
    #[test]
    #[ignore]
    fn live_crash_log_names_unloaded_dll() {
        if let Ok(dir) = std::env::var("RIGWISE_CRASH_CHILD") {
            unsafe {
                SetErrorMode(0x0002); // SEM_NOGPFAULTERRORBOX: no WER window
                install_to(PathBuf::from(dir));
                let lib = LoadLibraryExW(w!("mscms.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).unwrap();
                let f = GetProcAddress(lib, s!("GetColorDirectoryW")).unwrap();
                FreeLibrary(lib).unwrap();
                f();
            }
            unreachable!("the call into the freed DLL returned");
        }
        let dir = std::env::temp_dir().join(format!("rigwise-crashlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["crashlog::tests::live_crash_log_names_unloaded_dll", "--exact", "--ignored", "--nocapture"])
            .env("RIGWISE_CRASH_CHILD", &dir)
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(ACCESS_VIOLATION as i32));
        let file = std::fs::read_dir(&dir).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("crash-")).expect("no crash file");
        let text = std::fs::read_to_string(file.path()).unwrap();
        println!("{text}");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(text.contains("execute of 0x"), "{text}");
        assert!(text.lines().any(|l| l.starts_with("rip ") && l.contains("mscms.dll (UNLOADED")), "{text}");
    }
}
