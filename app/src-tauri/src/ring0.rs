//! Ring-0 hardware access through PawnIO (https://pawnio.eu), a signed, open-source driver that only
//! runs signed "modules" (small sandboxed programs, each allowed a narrow set of registers).
//!
//! RigWise talks to the driver only through DeviceIoControl (no PawnIOLib), which the driver's
//! licence explicitly allows. The official signed modules (LGPL-2.1) are embedded unchanged; see
//! `pawnio/SOURCE.md`. The driver itself is never bundled: it is downloaded from its official GitHub
//! release after the user confirms, checked (SHA-256 + Authenticode signer) and installed by its own
//! installer, which raises the Windows UAC prompt itself.
//!
//! The device only opens for administrators, so all of this works in the elevated (installed) app.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::progress::Reporter;
use crate::util;

const IOCTL_LOAD: u32 = 0xA1B2_2084; // CTL_CODE(41394, 0x821, METHOD_BUFFERED, FILE_ANY_ACCESS)
const IOCTL_EXEC: u32 = 0xA1B2_2104; // 0x841
const IOCTL_VERSION: u32 = 0xA1B2_2184; // 0x861
const FN_NAME_LEN: usize = 32;

/// The release this build was tested with (used when GitHub doesn't publish a digest).
const KNOWN_SETUP: (&str, &str) = ("2.2.0", "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032");
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO";

// ------------------------------------------------------------------ modules

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mod {
    IntelMsr,
    AmdFam17,
    SmbusI801,
    SmbusPiix4,
    IntelMchbar,
    LpcIo,
    RyzenSmu,
    IntelPchThermal,
}

impl Mod {
    pub fn name(self) -> &'static str {
        match self {
            Mod::IntelMsr => "IntelMSR",
            Mod::AmdFam17 => "AMDFamily17",
            Mod::SmbusI801 => "SmbusI801",
            Mod::SmbusPiix4 => "SmbusPIIX4",
            Mod::IntelMchbar => "IntelMCHBAR",
            Mod::LpcIo => "LpcIO",
            Mod::RyzenSmu => "RyzenSMU",
            Mod::IntelPchThermal => "IntelPCHThermal",
        }
    }
    fn blob(self) -> &'static [u8] {
        match self {
            Mod::IntelMsr => include_bytes!("../pawnio/IntelMSR.bin"),
            Mod::AmdFam17 => include_bytes!("../pawnio/AMDFamily17.bin"),
            Mod::SmbusI801 => include_bytes!("../pawnio/SmbusI801.bin"),
            Mod::SmbusPiix4 => include_bytes!("../pawnio/SmbusPIIX4.bin"),
            Mod::IntelMchbar => include_bytes!("../pawnio/IntelMCHBAR.bin"),
            Mod::LpcIo => include_bytes!("../pawnio/LpcIO.bin"),
            Mod::RyzenSmu => include_bytes!("../pawnio/RyzenSMU.bin"),
            Mod::IntelPchThermal => include_bytes!("../pawnio/IntelPCHThermal.bin"),
        }
    }
}

/// Windows error code from a failed DeviceIoControl (the driver's NTSTATUS mapped by Windows).
fn last_code(e: &windows::core::Error) -> u32 {
    let h = e.code().0 as u32;
    if h & 0xFFFF_0000 == 0x8007_0000 { h & 0xFFFF } else { h }
}

/// Plain-language meaning of the error codes PawnIO calls return.
pub fn err_text(code: u32) -> String {
    let what = match code {
        5 => tr!("被拒绝（寄存器不在模块允许的范围内，或需要管理员权限）"),
        2 | 3 => tr!("找不到 PawnIO 设备（驱动没装或没启动）"),
        50 => tr!("这台电脑的硬件不支持"),
        20 | 433 | 1167 => tr!("设备没有响应（这个地址上没有芯片）"),
        1117 => tr!("硬件读写出错"),
        87 => tr!("参数不对"),
        170 => tr!("总线正忙（别的程序在用）"),
        121 | 1460 => tr!("等待超时"),
        577 => tr!("模块签名校验失败"),
        1168 => tr!("没找到"),
        _ => return tr!("错误代码 {code}", code),
    };
    tr!("{what}（{code}）", what, code)
}

// Hold the crash marker until CloseHandle has returned, including failed loads,
// short status queries, and private modules outside the shared cache.
struct Handle {
    raw: isize,
    _active: ActiveRead,
}

impl Handle {
    fn h(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.raw as *mut _)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.h());
        }
    }
}

fn open_device() -> Result<Handle, u32> {
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    // One gate for version, readiness, setup, cached and private module opens.
    if !enabled() || !util::is_admin() {
        return Err(5);
    }
    let active = ActiveRead::begin()?;
    let mut last = 2;
    for p in [r"\\?\GLOBALROOT\Device\PawnIO", r"\\.\PawnIO"] {
        let path = windows::core::HSTRING::from(p);
        match unsafe {
            CreateFileW(
                &path,
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            Ok(h) => return Ok(Handle { raw: h.0 as isize, _active: active }),
            Err(e) => last = last_code(&e),
        }
    }
    Err(last)
}

fn ioctl(h: &Handle, code: u32, input: &[u8], out: &mut [u8]) -> Result<usize, u32> {
    use windows::Win32::System::IO::DeviceIoControl;
    let mut got = 0u32;
    let r = unsafe {
        DeviceIoControl(
            h.h(),
            code,
            if input.is_empty() { None } else { Some(input.as_ptr() as *const _) },
            input.len() as u32,
            if out.is_empty() { None } else { Some(out.as_mut_ptr() as *mut _) },
            out.len() as u32,
            Some(&mut got),
            None,
        )
    };
    match r {
        Ok(()) => Ok(got as usize),
        Err(e) => Err(last_code(&e)),
    }
}

/// One loaded module (one device handle each).
pub struct Module {
    h: Handle,
    lock: Mutex<()>,
}

// The handle is only used through DeviceIoControl, which is thread-safe; calls are serialised anyway.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Module {
    /// Run one of the module's `ioctl_*` functions. `out_cells` must match what the function expects.
    pub fn call(&self, func: &str, input: &[u64], out_cells: usize) -> Result<Vec<u64>, u32> {
        let mut buf = vec![0u8; FN_NAME_LEN + input.len() * 8];
        let name = func.as_bytes();
        if name.len() >= FN_NAME_LEN {
            return Err(87);
        }
        buf[..name.len()].copy_from_slice(name);
        for (i, v) in input.iter().enumerate() {
            buf[FN_NAME_LEN + i * 8..FN_NAME_LEN + i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        let mut out = vec![0u8; out_cells * 8];
        touch_active();
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let got = ioctl(&self.h, IOCTL_EXEC, &buf, &mut out)?;
        if got != out.len() {
            // PawnIO always reports the whole output buffer on success; anything else is not a result
            return Err(13); // ERROR_INVALID_DATA
        }
        Ok(out.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect())
    }

    /// Shorthand for functions that return a single value.
    pub fn call1(&self, func: &str, input: &[u64]) -> Result<u64, u32> {
        self.call(func, input, 1).map(|v| v[0])
    }
}

/// Loaded modules, kept for the life of the app (loading takes a few ms). A failure is remembered
/// with its time: "driver missing / no admin" is retried every 10 s (it may get installed meanwhile),
/// anything else (the module refused this hardware) is final until close_all().
static MODS: Mutex<Option<HashMap<Mod, (Result<Arc<Module>, u32>, std::time::Instant)>>> = Mutex::new(None);

/// The "use the ring-0 driver" setting, cached (0 = not read yet, 1 = off, 2 = on).
static ENABLED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn enabled() -> bool {
    use std::sync::atomic::Ordering;
    if suspended().is_some() || crate::startup_guard::holding() {
        return false;
    }
    match ENABLED.load(Ordering::Relaxed) {
        0 => {
            let on = crate::settings::load().ring0;
            ENABLED.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        v => v == 2,
    }
}

/// Called when the setting changes in the GUI.
pub fn set_enabled(on: bool) {
    let was = enabled();
    ENABLED.store(if on { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    if was != on {
        close_all();
        crate::sensors::release_ring0();
    }
}

pub fn module(kind: Mod) -> Result<Arc<Module>, String> {
    if suspended().is_some() {
        return Err(tr!("上次电脑没有正常关机，底层读取暂时关着（可以在设置页重新开启）"));
    }
    if !enabled() {
        return Err(tr!("已在设置里关闭底层驱动功能"));
    }
    let mut g = MODS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let mut last_err = None;
    if let Some((r, at)) = map.get(&kind) {
        match r {
            Ok(m) => return Ok(m.clone()),
            Err(c @ (2 | 3 | 5 | MARK_FAILED)) if at.elapsed().as_secs() >= 10 => last_err = Some(*c),
            Err(c) => return Err(tr!("{m} 模块：{e}", m = kind.name(), e = err_text(*c))),
        }
    }
    let r = (|| {
        let h = open_device()?;
        ioctl(&h, IOCTL_LOAD, kind.blob(), &mut [])?;
        Ok(Arc::new(Module { h, lock: Mutex::new(()) }))
    })();
    match &r {
        Ok(_) => {
            util::log(&tr!("PawnIO：已加载 {m} 模块", m = kind.name()));
        }
        Err(c) if last_err != Some(*c) => util::log(&tr!("PawnIO 加载 {m} 失败：{e}", m = kind.name(), e = err_text(*c))),
        Err(_) => {}
    }
    map.insert(kind, (r.clone(), std::time::Instant::now()));
    r.map_err(|c| tr!("{m} 模块：{e}", m = kind.name(), e = err_text(c)))
}

/// A module instance of its own, neither shared nor cached, for state a module keeps per instance:
/// LpcIO allows port I/O only to the ranges `ioctl_find_bars` found for the selected config port, and
/// `ioctl_select_slot` drops them (ASRock X870E Taichi OCF, 2026-12-20: after probing slot 1 the
/// slot-0 EC answered ERROR_ACCESS_DENIED, also after selecting slot 0 again), so a board's second chip
/// gets an instance that stays on its port (`superio::open_second`). The holder drops it; the sampler
/// drops its holder when the setting is turned off (`sensors::release_ring0`).
pub fn module_own(kind: Mod) -> Result<Module, String> {
    module(kind)?; // the same checks, and the driver takes this module on this PC at all
    let err = |c| tr!("{m} 模块：{e}", m = kind.name(), e = err_text(c));
    let h = open_device().map_err(err)?;
    ioctl(&h, IOCTL_LOAD, kind.blob(), &mut []).map_err(err)?;
    Ok(Module { h, lock: Mutex::new(()) })
}

/// Forget all loaded modules (before uninstalling the driver, or after the setting is turned off).
pub fn close_all() {
    if let Ok(mut g) = MODS.lock() {
        *g = None;
    }
}

// ------------------------------------------------------------------ crash guard
//
// Before the first device open and while this process holds any PawnIO handles, `ring0-active-<pid>.txt` sits in the data folder
// (written through to disk, so it survives a hard reset). It is removed on a clean exit and whenever
// the modules are closed. A leftover file at the next start means the app never got to clean up. If
// Windows also restarted without a clean shutdown after the file was written (Kernel-Power 41 or
// EventLog 6008 in the System log), or that cannot be checked, all ring-0 reads stay off
// ("suspended") until the user turns them back on in 设置. `ring0-suspended.txt` keeps the
// suspension across restarts of the app.
//
// The file also says when this process last called the driver (`last`, refreshed at most once a
// minute by every call). Windows writes a "still alive" stamp once a minute (TimeStampInterval) and
// reports the last one that reached the disk in EventLog 6008 at the next start (5 to 38 minutes
// before the crash on the 9700X), so a crash that came long after the last call is not blamed on
// PawnIO; an old stamp can only keep the reads off, never clear them. On the 7950X3D test PC (2026-12-17) two elevated test runs had left
// their files at 00:59 and 01:07 without cleaning up; the PC hung at 10:04 with RigWise idle and
// ring 0 off, and the next start blamed "PawnIO in use since 00:59".

static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When the marker was first written and last refreshed (Unix seconds).
static SINCE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static LAST_TOUCH: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
/// How often a call refreshes `last` in the marker.
const HEARTBEAT_SECS: i64 = 60;
/// A crash this long after the last call is not blamed on PawnIO: one heartbeat, plus Windows'
/// one-minute alive stamp, plus margin.
const BLAME_WINDOW_SECS: i64 = 5 * 60;
static SUSPENDED: Mutex<Option<String>> = Mutex::new(None);

fn active_file(pid: u32) -> PathBuf {
    util::data_dir().join(format!("ring0-active-{pid}.txt"))
}

fn suspend_file() -> PathBuf {
    util::data_dir().join("ring0-suspended.txt")
}

pub(crate) fn boot_time() -> i64 {
    chrono::Utc::now().timestamp() - (unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000) as i64
}

fn write_marker(since: i64, last: i64) -> std::io::Result<()> {
    let pid = std::process::id();
    let text = format!("boot={}\nsince={since}\nlast={last}\npid={pid}\n", boot_time());
    util::write_atomic(&active_file(pid), text)
}

const MARK_FAILED: u32 = 29; // ERROR_WRITE_FAULT
static READERS: Mutex<usize> = Mutex::new(0);
struct ActiveRead;

impl ActiveRead {
    fn begin() -> Result<Self, u32> {
        // An atomic "started" flag alone lets a second thread reach the driver
        // before the first thread has finished flushing the marker.
        let mut readers = READERS.lock().unwrap_or_else(|e| e.into_inner());
        if *readers == 0 {
            mark_active().map_err(|e| {
                util::log(&tr!("PawnIO：写安全标记失败：{e}", e));
                MARK_FAILED
            })?;
        } else {
            touch_active();
        }
        *readers += 1;
        Ok(Self)
    }
}

impl Drop for ActiveRead {
    fn drop(&mut self) {
        let mut readers = READERS.lock().unwrap_or_else(|e| e.into_inner());
        *readers -= 1;
        if *readers == 0 {
            clear_active();
        }
    }
}

fn mark_active() -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    // Test binaries can leave modules cached until process exit. Register only once
    // even if a process makes many short status queries.
    #[cfg(test)]
    {
        static REGISTER: std::sync::Once = std::sync::Once::new();
        unsafe extern "C" {
            fn atexit(at_exit: extern "C" fn()) -> i32;
        }
        extern "C" fn at_exit() {
            clear_active();
        }
        REGISTER.call_once(|| { unsafe { atexit(at_exit) }; });
    }
    let now = chrono::Utc::now().timestamp();
    write_marker(now, now)?;
    SINCE.store(now, Ordering::SeqCst);
    LAST_TOUCH.store(now, Ordering::SeqCst);
    ACTIVE.store(true, Ordering::SeqCst);
    Ok(())
}

/// A driver call is about to run: refresh `last` in the marker if it is a minute old.
fn touch_active() {
    use std::sync::atomic::Ordering;
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let now = chrono::Utc::now().timestamp();
    let prev = LAST_TOUCH.load(Ordering::SeqCst);
    if now - prev < HEARTBEAT_SECS || LAST_TOUCH.compare_exchange(prev, now, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let _ = write_marker(SINCE.load(Ordering::SeqCst), now);
}

fn clear_active() {
    if ACTIVE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let _ = std::fs::remove_file(active_file(std::process::id()));
    }
}

/// Clean exit of the app: drop the modules and the marker.
pub fn clean_exit() {
    close_all();
    // The process is exiting. The sampler can still own references to cached handles.
    clear_active();
}

fn set_suspended(reason: Option<String>) {
    *SUSPENDED.lock().unwrap_or_else(|e| e.into_inner()) = reason;
}

/// Why ring-0 reads are suspended after an unclean shutdown (None = not suspended).
pub fn suspended() -> Option<String> {
    // a test run does no `startup_check`: what the app's own check decided counts for it as well
    #[cfg(test)]
    if let Ok(t) = std::fs::read_to_string(suspend_file()) {
        return Some(t.trim().to_string());
    }
    SUSPENDED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The user turned ring-0 reads back on in 设置.
pub fn resume() {
    let _ = std::fs::remove_file(suspend_file());
    set_suspended(None);
    crate::sensors::release_ring0();
    util::log(&tr!("用户在设置里重新开启了底层读取（PawnIO）"));
}

pub(crate) fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        ok && code == STILL_ACTIVE.0 as u32
    }
}

fn local_text(t: chrono::DateTime<chrono::Utc>) -> String {
    let l = t.with_timezone(&chrono::Local);
    tr!("{month} 月 {day} 日 {time}", month = l.format("%m"), day = l.format("%d"), time = l.format("%H:%M"))
}

/// Did Windows record an unclean shutdown after `since`? Some(None) = no, Some(Some(when)) = yes
/// (when the restart was logged), None = could not check.
fn unexpected_shutdown_since(since: chrono::DateTime<chrono::Utc>) -> Option<Option<String>> {
    let q = format!(
        "/q:*[System[((Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or (Provider[@Name='EventLog'] and EventID=6008)) and TimeCreated[@SystemTime>='{}']]]",
        since.format("%Y-%m-%dT%H:%M:%S%.3fZ")
    );
    let out = util::run("wevtutil", &["qe", "System", &q, "/c:1", "/f:xml"], Duration::from_secs(20)).ok()?;
    if !out.ok() {
        return None;
    }
    Some(parse_event_time(&out.stdout))
}

/// When Windows last stamped itself alive before the first unexpected shutdown after `since`
/// (EventLog 6008), None if there is no such event or it can't be read.
pub(crate) fn last_alive_after(since: chrono::DateTime<chrono::Utc>) -> Option<chrono::DateTime<chrono::Utc>> {
    let q = format!(
        "/q:*[System[Provider[@Name='EventLog'] and EventID=6008 and TimeCreated[@SystemTime>='{}']]]",
        since.format("%Y-%m-%dT%H:%M:%S%.3fZ")
    );
    let out = util::run("wevtutil", &["qe", "System", &q, "/c:1", "/f:xml"], Duration::from_secs(20)).ok()?;
    if !out.ok() {
        return None;
    }
    parse_last_alive(&out.stdout)
}

/// EventLog 6008's binary data: the last alive stamp as two SYSTEMTIMEs, local time first, then UTC
/// (on this PC, UTC−7: 0A00 0400 0800 = 10:04:08 local, 1100 0400 0800 = 17:04:08 UTC).
fn parse_last_alive(xml: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let hex = xml.split("<Binary>").nth(1)?.split("</Binary>").next()?.trim();
    let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()).collect::<Option<_>>()?;
    let w = |i: usize| -> Option<u32> { Some(u16::from_le_bytes([*bytes.get(16 + 2 * i)?, *bytes.get(17 + 2 * i)?]) as u32) };
    chrono::NaiveDate::from_ymd_opt(w(0)? as i32, w(1)?, w(3)?)?.and_hms_milli_opt(w(4)?, w(5)?, w(6)?, w(7)?).map(|t| t.and_utc())
}

/// Did the PC stay up well after the last driver call? Then a later crash is not PawnIO's.
fn ran_on_after(last: chrono::DateTime<chrono::Utc>, alive: chrono::DateTime<chrono::Utc>) -> bool {
    (alive - last).num_seconds() > BLAME_WINDOW_SECS
}

/// "" → None; an event's XML → Some(local time of the event, or "" if it has none).
fn parse_event_time(xml: &str) -> Option<String> {
    let xml = xml.trim();
    if xml.is_empty() {
        return None;
    }
    let t = xml
        .split("SystemTime=")
        .nth(1)
        .and_then(|r| r.get(1..20))
        .and_then(|x| chrono::NaiveDateTime::parse_from_str(x, "%Y-%m-%dT%H:%M:%S").ok())
        .map(|n| local_text(n.and_utc()));
    Some(t.unwrap_or_default())
}

/// Is Windows still running since a marker was written? A PC that crashes right after signing in and
/// restarts quickly has two boots within the clock's tolerance, so a marker older than this boot is stale.
pub(crate) fn same_session(previous: Option<i64>, since: Option<i64>, boot: i64) -> bool {
    previous.is_some_and(|b| b.abs_diff(boot) <= 120) && since.is_some_and(|s| s >= boot)
}

/// Run once at start, before anything touches PawnIO.
pub fn startup_check() {
    if let Ok(t) = std::fs::read_to_string(suspend_file()) {
        set_suspended(Some(t.trim().to_string()));
        util::log(&tr!("PawnIO：上次没有正常关机后关闭的底层读取仍然关着（可以在设置页重新开启）"));
    }
    let Ok(dir) = std::fs::read_dir(util::data_dir()) else { return };
    let boot = boot_time();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_prefix("ring0-active-").and_then(|s| s.strip_suffix(".txt")).and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == std::process::id() && ACTIVE.load(std::sync::atomic::Ordering::SeqCst) {
            continue; // ours, written in this run (startup_check normally runs before that)
        }
        let text = std::fs::read_to_string(e.path()).unwrap_or_default();
        let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')?.trim().parse::<i64>().ok());
        let same_boot = same_session(field("boot"), field("since"), boot);
        if same_boot && process_alive(pid) {
            continue; // another copy of the app is using the driver right now
        }
        let _ = std::fs::remove_file(e.path());
        if same_boot {
            util::log(&tr!("PawnIO：上次程序没有正常退出，但 Windows 一直在运行，继续使用底层驱动"));
            continue;
        }
        let since = field("since").and_then(|s| chrono::DateTime::from_timestamp(s, 0));
        let check = since.and_then(unexpected_shutdown_since);
        if check == Some(None) {
            util::log(&tr!("PawnIO：上次关机/重启时本软件还开着，Windows 是正常关机的，继续使用底层驱动"));
            continue;
        }
        // files from before `last` existed say nothing about when the driver was last called
        let last = field("last").and_then(|s| chrono::DateTime::from_timestamp(s, 0));
        if let Some((last, alive)) = last.zip(since.and_then(last_alive_after)).filter(|(l, a)| ran_on_after(*l, *a)) {
            let (last, alive) = (local_text(last), local_text(alive));
            util::log(&tr!("PawnIO：本软件最后一次读取底层硬件是 {last}，电脑到 {alive} 还在正常运行，之后才没有正常关机，和底层读取无关，继续使用底层驱动", last, alive));
            continue;
        }
        let from = since.map(local_text).unwrap_or_else(|| "?".into());
        // saved as text: shown in the language in use when it happened
        let reason = match check {
            Some(Some(t)) if !t.is_empty() => tr!("从 {from} 起本软件在用 PawnIO 读取硬件，之后电脑没有正常关机（死机、断电或强制重启），Windows 在 {t} 重新启动时记录了这件事。为安全起见，这次启动先关闭了所有底层读取（CPU 温度和功耗、内存 SPD 和时序、风扇）。", from, t),
            Some(Some(_)) => tr!("从 {from} 起本软件在用 PawnIO 读取硬件，之后电脑没有正常关机（死机、断电或强制重启）。为安全起见，这次启动先关闭了所有底层读取（CPU 温度和功耗、内存 SPD 和时序、风扇）。", from),
            _ => tr!("从 {from} 起本软件在用 PawnIO 读取硬件，之后电脑重启过，但查不到当时是不是正常关机。为安全起见，这次启动先关闭了所有底层读取（CPU 温度和功耗、内存 SPD 和时序、风扇）。", from),
        };
        let _ = util::write_atomic(&suspend_file(), &reason);
        util::log(&tr!("PawnIO 安全保护：{reason}", reason));
        set_suspended(Some(reason));
    }
}

// ------------------------------------------------------------------ global bus locks

/// A machine-wide named mutex that monitoring tools share (HWiNFO, AIDA64, LibreHardwareMonitor …)
/// so two programs never talk on the same bus at once.
pub struct BusLock(isize);

impl BusLock {
    pub fn take(name: &str, wait_ms: u32) -> Option<BusLock> {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject};
        let bit = lock_bit(name);
        // in a sample that already found this lock taken: one look, no second wait
        let wait_ms = if MISSED.with(|m| m.get().is_some_and(|b| b & bit != 0)) { 0 } else { wait_ms };
        let n = windows::core::HSTRING::from(name);
        // made by a service with default rights, the mutex gives administrators less than the full
        // access CreateMutexW asks for: then open it with what waiting needs (Microsoft's advice for
        // CreateMutexW; LibreHardwareMonitor does the same)
        let h = match unsafe { CreateMutexW(None, false, &n) } {
            Ok(h) => h,
            Err(e) => match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &n) } {
                Ok(h) => h,
                Err(e2) => {
                    static LOGGED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
                    if LOGGED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
                        util::log(&format!("bus lock {name}: create {:#010x}, open {:#010x}", e.code().0, e2.code().0));
                    }
                    return None;
                }
            },
        };
        let r = unsafe { WaitForSingleObject(h, wait_ms) };
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            Some(BusLock(h.0 as isize))
        } else {
            MISSED.with(|m| {
                if let Some(b) = m.get() {
                    m.set(Some(b | bit));
                }
            });
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
            None
        }
    }
}

thread_local! {
    /// Inside a `MissScope`: the locks a `BusLock::take` on this thread found taken by another
    /// program. Outside one: None, and nothing is remembered (the hardware page's reads wait as before).
    static MISSED: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

pub const MISSED_PCI: u8 = 1;
pub const MISSED_ISA: u8 = 2;
pub const MISSED_SMBUS: u8 = 4;

pub(crate) fn lock_bit(name: &str) -> u8 {
    match name {
        LOCK_PCI => MISSED_PCI,
        LOCK_ISA => MISSED_ISA,
        LOCK_SMBUS => MISSED_SMBUS,
        _ => 8,
    }
}

/// One live-monitor sample. Once a lock was found taken in it, later reads that need the same lock
/// take one look instead of waiting again, and `missed` says which buses another program held.
/// All three were taken at once for about 21 s every 50 s on the 9800X3D / X670E Taichi Carrara
/// (2026-12-20; HWiNFO and L-Connect 3 waiting for each other, docs/notes/pcs/9800x3d-carrara.md),
/// and the sampler's waits (PCI for Tctl, the CCDs and the SMU table) added up there.
pub struct MissScope(());

impl MissScope {
    pub fn begin() -> MissScope {
        MISSED.with(|m| m.set(Some(0)));
        MissScope(())
    }

    /// `MISSED_*` bits of the locks found taken since `begin`
    pub fn missed(&self) -> u8 {
        MISSED.with(|m| m.get().unwrap_or(0))
    }
}

impl Drop for MissScope {
    fn drop(&mut self) {
        MISSED.with(|m| m.set(None));
    }
}

impl Drop for BusLock {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::ReleaseMutex;
        let h = windows::Win32::Foundation::HANDLE(self.0 as *mut _);
        unsafe {
            let _ = ReleaseMutex(h);
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
    }
}

pub const LOCK_SMBUS: &str = r"Global\Access_SMBUS.HTP.Method";
pub const LOCK_ISA: &str = r"Global\Access_ISABUS.HTP.Method";
pub const LOCK_PCI: &str = r"Global\Access_PCI";

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    /// Not in Microsoft's documentation; the names below are Windows' own (System Informer's phnt headers).
    fn NtQueryMutant(mutant: windows::Win32::Foundation::HANDLE, class: u32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// The id of the process that has the lock `name` at this moment. Windows is asked; the lock isn't
/// taken for it. None when it is free, and when Windows doesn't say.
pub fn lock_holder(name: &str) -> Option<u32> {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};
    // SYNCHRONIZE and MUTANT_QUERY_STATE: administrators have both on a mutex that a service made
    // with default rights
    const LOOK: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0001);
    // MutantOwnerInformation: a CLIENT_ID, i.e. process id and thread id as handles, 0 when nobody has it
    const OWNER: u32 = 1;
    let h = unsafe { OpenMutexW(LOOK, false, &windows::core::HSTRING::from(name)) }.ok()?;
    let mut id = [0usize; 2];
    let st = unsafe { NtQueryMutant(h, OWNER, id.as_mut_ptr() as *mut _, size_of_val(&id) as u32, std::ptr::null_mut()) };
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
    (st == 0 && id[0] != 0).then_some(id[0] as u32)
}

// ------------------------------------------------------------------ status

#[derive(Serialize, Clone, Debug, Default)]
pub struct Status {
    /// "ready" | "not_installed" | "need_admin" | "old_version" | "stopped" | "disabled" | "suspended" | "error"
    pub state: String,
    pub installed: bool,
    /// installed version from the uninstall entry, e.g. "2.2.0"
    pub version: String,
    /// version the running driver reports
    pub driver_version: String,
    pub admin: bool,
    pub enabled: bool,
    pub message: String,
    pub modules: Vec<(String, String)>,
    pub install_dir: String,
}

fn reg_uninstall() -> Option<winreg::RegKey> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(UNINSTALL_KEY, KEY_READ | KEY_WOW64_64KEY).ok()
}

fn driver_service_exists() -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services\PawnIO").is_ok()
}

fn ver_num(v: &str) -> u32 {
    let p: Vec<u32> = v.split('.').map(|x| x.trim().parse().unwrap_or(0)).collect();
    (p.first().copied().unwrap_or(0) << 16) | (p.get(1).copied().unwrap_or(0) << 8) | p.get(2).copied().unwrap_or(0)
}

/// Only the registry may be queried while the driver is off. In particular,
/// IOCTL_VERSION during the hardware scan is itself a driver operation.
fn probe_status(s: &mut Status, paused: bool, probe: impl FnOnce() -> Result<u32, u32>) {
    let state = if paused {
        "suspended"
    } else if !s.installed {
        "not_installed"
    } else if !s.enabled {
        "disabled"
    } else if !s.admin {
        "need_admin"
    } else {
        match probe() {
            Ok(v) => {
                s.driver_version = format!("{}.{}.{}", v >> 16, (v >> 8) & 0xFF, v & 0xFF);
                if v < ver_num("2.1.0") { "old_version" } else { "ready" }
            }
            Err(5) => "need_admin",
            Err(MARK_FAILED) => "error",
            Err(_) => "stopped",
        }
    };
    s.state = state.into();
}

pub fn status() -> Status {
    let mut s = Status { admin: util::is_admin(), enabled: enabled(), ..Default::default() };
    if let Some(k) = reg_uninstall() {
        s.installed = true;
        s.version = k.get_value::<String, _>("DisplayVersion").unwrap_or_default();
        s.install_dir = k.get_value::<String, _>("InstallLocation").unwrap_or_default();
    } else if driver_service_exists() {
        s.installed = true;
    }
    probe_status(&mut s, suspended().is_some() || crate::startup_guard::holding(), || {
        let h = open_device()?;
        let mut out = [0u8; 4];
        if ioctl(&h, IOCTL_VERSION, &[], &mut out)? != out.len() {
            return Err(13); // ERROR_INVALID_DATA
        }
        Ok(u32::from_le_bytes(out))
    });
    if s.state == "ready" {
        if let Ok(g) = MODS.lock() {
            if let Some(m) = g.as_ref() {
                let mut v: Vec<(String, String)> = m
                    .iter()
                    .map(|(k, (r, _))| (k.name().to_string(), match r {
                        Ok(_) => tr!("已加载"),
                        Err(c) => err_text(*c),
                    }))
                    .collect();
                v.sort();
                s.modules = v;
            }
        }
    }
    s.message = match s.state.as_str() {
        "ready" => tr!("PawnIO {v} 正在运行，可以读取 CPU 温度、功耗、内存 SPD / 实时时序和风扇转速。", v = if s.driver_version.is_empty() { &s.version } else { &s.driver_version }),
        "not_installed" => tr!("没有安装 PawnIO 驱动。CPU 温度和功耗、内存 SPD 和实时时序、主板风扇转速都需要它。"),
        "need_admin" => tr!("PawnIO 已安装，但只有以管理员身份运行时才能使用（Windows 规定）。"),
        "stopped" => tr!("PawnIO 已安装但没有运行，通常重启一次电脑就好；仍不行的话重新安装。"),
        "old_version" => tr!("PawnIO {v} 版本太旧，内置的模块需要 2.1 或更新的版本。请先在 Windows 设置 → 应用里卸载旧版，再点“下载并安装 PawnIO”。", v = s.version),
        "disabled" => tr!("PawnIO 已安装，但你在设置里关闭了底层驱动功能。"),
        "error" => tr!("PawnIO：写安全标记失败：{e}", e = std::io::Error::from_raw_os_error(MARK_FAILED as i32)),
        "suspended" => format!(
            "{}\n{}",
            suspended().unwrap_or_default(),
            tr!("如果确认那次关机和本软件无关（比如停电、自己断了电源，或者已经处理好 BIOS 设置或硬件问题），可以点“重新开启底层读取”。再次出现同样情况时，下次启动会自动再关掉。")
        ),
        _ => String::new(),
    };
    s
}

/// True when modules can be used right now (cheap: just opens the device).
pub fn ready() -> bool {
    enabled() && open_device().is_ok()
}

// ------------------------------------------------------------------ install / uninstall

struct Setup {
    version: String,
    url: String,
    sha256: String,
}

fn latest_setup() -> Result<Setup, String> {
    let client = crate::drivers::http()?;
    let v: serde_json::Value = client
        .get("https://api.github.com/repos/namazso/PawnIO.Setup/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| tr!("连接 GitHub 失败：{e}", e = crate::drivers::web_error(e)))?
        .json()
        .map_err(|e| tr!("GitHub 返回的数据看不懂：{e}", e))?;
    let version = v["tag_name"].as_str().unwrap_or("").trim_start_matches('v').to_string();
    let asset = v["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str() == Some("PawnIO_setup.exe")))
        .ok_or_else(|| tr!("官方发布页里没有找到 PawnIO_setup.exe"))?;
    let url = asset["browser_download_url"].as_str().unwrap_or("").to_string();
    if !url.starts_with("https://github.com/namazso/PawnIO.Setup/releases/download/") {
        return Err(tr!("下载地址不是 PawnIO 官方地址：{url}", url));
    }
    let mut sha256 = asset["digest"].as_str().unwrap_or("").trim_start_matches("sha256:").to_lowercase();
    if sha256.is_empty() && version == KNOWN_SETUP.0 {
        sha256 = KNOWN_SETUP.1.into();
    }
    if sha256.len() != 64 {
        return Err(tr!("官方发布页没有提供安装包的 SHA-256 校验值，为安全起见不安装"));
    }
    Ok(Setup { version, url, sha256 })
}

fn wait_ready(secs: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if open_device().is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

/// PawnIO's installer and uninstaller are signed with exactly this certificate (checked on this PC:
/// subject "E=admin@namazso.eu, CN=namazso.eu, O=namazso, L=Debrecen, C=HU", issuer
/// "CN=GLOBALTRUST 2015 CODESIGNING 1, OU=GLOBALTRUST Certification Service, O=e-commerce monitoring GmbH, …").
const SIGNER_CN: &str = "namazso.eu";
const ISSUER_CN: &str = "GLOBALTRUST 2015 CODESIGNING 1";
const ISSUER_O: &str = "e-commerce monitoring GmbH";

/// One attribute of a certificate name ("CN=a, O=b" → b for "O").
fn rdn<'a>(dn: &'a str, key: &str) -> Option<&'a str> {
    dn.split(", ").find_map(|p| p.trim().strip_prefix(key)?.strip_prefix('=')).map(|v| v.trim_matches('"'))
}

fn signer_ok(status: &str, subject: &str, issuer: &str) -> Result<(), String> {
    if status != "Valid" {
        let status = if status.is_empty() { tr!("查不到") } else { status.to_string() };
        return Err(tr!("数字签名无效（{status}）", status));
    }
    if rdn(subject, "CN") != Some(SIGNER_CN) {
        return Err(tr!("签名者不是 {expected}，而是“{actual}”", expected = SIGNER_CN, actual = rdn(subject, "CN").unwrap_or(subject)));
    }
    if rdn(issuer, "CN") != Some(ISSUER_CN) || rdn(issuer, "O") != Some(ISSUER_O) {
        return Err(tr!("签名证书不是由 {ca} 颁发的（{issuer}）", ca = ISSUER_CN, issuer));
    }
    Ok(())
}

/// Authenticode check of a PawnIO program against the exact certificate above.
fn check_pawnio_signature(p: &Path) -> Result<(), String> {
    let script = r#"
try {
  $s = Get-AuthenticodeSignature -LiteralPath $env:KU_ARG0 -ErrorAction Stop
  $c = $s.SignerCertificate
  [pscustomobject]@{ status = $s.Status.ToString(); subject = $(if ($c) { $c.Subject } else { '' }); issuer = $(if ($c) { $c.Issuer } else { '' }) } | ConvertTo-Json -Compress
} catch { [pscustomobject]@{ status = 'Error'; subject = ''; issuer = '' } | ConvertTo-Json -Compress }
"#;
    let path = p.to_string_lossy().to_string();
    let o = util::powershell(script, &[&path], Duration::from_secs(120))?;
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap_or_default();
    let f = |k: &str| v[k].as_str().unwrap_or("").to_string();
    signer_ok(&f("status"), &f("subject"), &f("issuer"))
}

/// Open a file so that nobody can change, rename or delete it while the handle lives (share mode
/// read only). Checks and the launch then all see the same bytes.
fn pin_file(p: &Path) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(p).map_err(|e| tr!("打不开 {path}：{e}", path = p.display(), e))
}

fn sha256_handle(f: &mut std::fs::File) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek};
    f.seek(std::io::SeekFrom::Start(0)).map_err(|e| tr!("读取安装包失败：{e}", e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| tr!("读取安装包失败：{e}", e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Run an installer (elevated). Returns its exit code.
fn run_elevated(exe: &Path, args: &[&str]) -> Result<i32, String> {
    if util::is_admin() {
        let o = util::run(&exe.to_string_lossy(), args, Duration::from_secs(600))?;
        return o.code.ok_or_else(|| tr!("安装程序没有正常结束"));
    }
    // not elevated: let Windows ask the user (UAC) for this one program
    let list = args.iter().map(|a| format!("'{a}'")).collect::<Vec<_>>().join(",");
    let script = format!(
        "try {{ $p = Start-Process -FilePath $env:KU_ARG0 -ArgumentList {list} -Verb RunAs -Wait -PassThru -ErrorAction Stop; Write-Output (\"EXIT=\" + $p.ExitCode) }} catch {{ Write-Output 'CANCELLED' }}"
    );
    let o = util::powershell(&script, &[&exe.to_string_lossy()], Duration::from_secs(600))?;
    if o.stdout.contains("CANCELLED") {
        return Err(tr!("你在 Windows 的确认窗口里选了“否”，没有安装"));
    }
    o.stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("EXIT=").and_then(|x| x.trim().parse::<i32>().ok()))
        .ok_or_else(|| tr!("安装程序没有正常结束"))
}

/// Download PawnIO from its official GitHub release, check it, and install it.
pub fn install(rep: &Reporter) -> Result<String, String> {
    let item = "pawnio";
    let st = status();
    if matches!(st.state.as_str(), "suspended" | "error") {
        return Err(st.message);
    }
    if !st.enabled {
        return Err(tr!("已在设置里关闭底层驱动功能"));
    }
    if st.state == "ready" {
        return Ok(tr!("PawnIO {v} 已经装好了", v = st.driver_version));
    }
    if st.installed && st.state != "old_version" {
        return Err(tr!("PawnIO 已经安装，不需要重复安装。如果用不了，先重启电脑试试。"));
    }
    // the elevated app runs the setup file: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        let msg = tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序");
        rep.send(item, "error", &msg);
        return Err(msg);
    }
    rep.send(item, "check", &tr!("正在从 PawnIO 官方发布页（github.com/namazso/PawnIO.Setup）查询最新版本…"));
    // No fallback to winget: its package would skip the namazso.eu signer check below.
    let setup = latest_setup().map_err(|e| {
        let msg = tr!("{e}。没有安装，请稍后再试（需要能访问 github.com）", e);
        rep.send(item, "error", &msg);
        msg
    })?;
    let dest = util::sub_dir("downloads").join(format!("PawnIO_setup_{}.exe", util::safe_name(&setup.version)));
    rep.send(item, "download", &tr!("正在下载 PawnIO {v}…", v = setup.version));
    crate::drivers::download(&setup.url, &dest, item, rep)?;
    rep.send(item, "verify", &tr!("正在校验安装包（SHA-256 和数字签名）…"));
    // Held from the hash until the installer has run: the file can't be swapped in between.
    let mut pinned = pin_file(&dest)?;
    let hash = sha256_handle(&mut pinned)?;
    if hash != setup.sha256 {
        drop(pinned);
        let _ = std::fs::remove_file(&dest);
        return Err(tr!("安装包校验失败：SHA-256 和官方发布页不一致（{hash}），已删除，没有安装", hash));
    }
    if let Err(e) = check_pawnio_signature(&dest) {
        drop(pinned);
        let _ = std::fs::remove_file(&dest);
        return Err(tr!("安装包的{e}，已删除，没有安装", e));
    }
    rep.send(item, "verify", &tr!("校验通过：SHA-256 与官方一致，签名者 {signer}（{ca} 颁发）", signer = SIGNER_CN, ca = ISSUER_CN));
    rep.send(item, "install", &tr!("正在安装 PawnIO 驱动（Windows 可能会弹出确认窗口，请点“是”）…"));
    let code = run_elevated(&dest, &["-install", "-silent"]);
    drop(pinned);
    let code = code?;
    if crate::settings::load().delete_installers {
        let _ = std::fs::remove_file(&dest);
    }
    finish_install(rep, code, &setup.version)
}

fn finish_install(rep: &Reporter, code: i32, version: &str) -> Result<String, String> {
    let item = "pawnio";
    close_all();
    match code {
        0 | 3010 => {
            if code == 3010 || !wait_ready(15) {
                crate::system::mark_reboot_needed(&tr!("PawnIO 驱动安装后需要重启"));
                let msg = tr!("PawnIO {version} 已安装，重启电脑后生效", version);
                rep.send(item, "done", &msg);
                Ok(msg)
            } else {
                let msg = tr!("PawnIO {version} 已安装并启动，现在可以读取 CPU 温度、内存时序和风扇了", version);
                rep.send(item, "done", &msg);
                util::log(&msg);
                Ok(msg)
            }
        }
        1223 => Err(tr!("你取消了安装")),
        _ => {
            let msg = tr!("PawnIO 安装程序返回错误 {code}（{hex}）", code, hex = format!("0x{:08X}", code as u32));
            rep.send(item, "error", &msg);
            Err(msg)
        }
    }
}

/// Run PawnIO's own uninstaller (the "QuietUninstallString" it registered), after checking it.
pub fn uninstall(rep: &Reporter) -> Result<String, String> {
    let item = "pawnio";
    let k = reg_uninstall().ok_or_else(|| tr!("没有找到 PawnIO 的卸载信息（可能没有安装）"))?;
    let dir: String = k.get_value("InstallLocation").unwrap_or_default();
    let exe = PathBuf::from(&dir).join("uninstall.exe");
    if dir.is_empty() || !exe.exists() {
        return Err(tr!("没有找到 PawnIO 的卸载程序，请到 Windows 设置 → 应用 里卸载"));
    }
    let pinned = pin_file(&exe)?;
    if let Err(e) = check_pawnio_signature(&exe) {
        return Err(tr!("卸载程序的{e}，没有运行。请到 Windows 设置 → 应用 里卸载", e));
    }
    close_all();
    crate::sensors::release_ring0();
    rep.send(item, "uninstall", &tr!("正在卸载 PawnIO 驱动…"));
    let code = run_elevated(&exe, &["-uninstall", "-silent"]);
    drop(pinned);
    let code = code?;
    match code {
        0 => {
            let msg = tr!("PawnIO 已卸载");
            rep.send(item, "done", &msg);
            Ok(msg)
        }
        3010 => {
            crate::system::mark_reboot_needed(&tr!("PawnIO 卸载后需要重启"));
            Ok(tr!("PawnIO 已卸载，重启电脑后完全移除"))
        }
        _ => Err(tr!("卸载程序返回错误 {code}", code)),
    }
}

// ------------------------------------------------------------------ diagnostics

/// Raw register dump for checking the decoders (no decoding, no writes beyond the read protocols).
/// Developer output: plain English.
pub fn diagnostics() -> String {
    let mut r = String::new();
    let st = status();
    r.push_str(&format!(
        "RigWise {} ring-0 diagnostics {}\nPawnIO: state={} installed={} version={} driver={} admin={}\n",
        env!("CARGO_PKG_VERSION"),
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        st.state,
        st.installed,
        st.version,
        st.driver_version,
        st.admin
    ));
    if st.state != "ready" {
        r.push_str(&format!("{}\n", st.message));
        return r;
    }
    r.push_str("\n== CPU ==\n");
    r.push_str(&crate::msr::dump());
    r.push_str("\n== Memory SPD ==\n");
    r.push_str(&crate::spd::dump());
    r.push_str("\n== Memory controller ==\n");
    r.push_str(&crate::memtiming::dump());
    r.push_str("\n== AMD SMU PM table ==\n");
    r.push_str(&crate::smu::dump());
    r.push_str("\n== Super I/O ==\n");
    r.push_str(&crate::superio::dump());
    r.push_str("\n== Modules ==\n");
    for (m, s) in status().modules {
        r.push_str(&format!("{m}: {s}\n"));
    }
    r
}

/// Write the diagnostics to the log folder; returns the file path.
pub fn save_diagnostics() -> Result<PathBuf, String> {
    let text = diagnostics();
    let p = util::sub_dir("logs").join(format!("ring0-diag-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S")));
    std::fs::write(&p, text).map_err(|e| tr!("保存失败：{e}", e))?;
    Ok(p)
}

/// Once per run of the elevated app: keep a diagnostics file (helps fix decoders for new hardware).
pub fn auto_diagnostics() {
    static DONE: std::sync::Once = std::sync::Once::new();
    if !ready() {
        return;
    }
    DONE.call_once(|| {
        std::thread::spawn(|| match save_diagnostics() {
            Ok(p) => util::log(&tr!("已保存底层诊断：{path}", path = p.display())),
            Err(e) => util::log(&tr!("底层诊断保存失败：{e}", e)),
        });
    });
}

#[cfg(test)]
mod tests {
    /// A lock another program holds: inside a sample the first take waits and the next ones only
    /// look; outside a sample every take waits as before.
    #[test]
    fn miss_scope_waits_once() {
        use super::{BusLock, MissScope};
        use std::time::{Duration, Instant};
        let name = format!(r"Local\RigWiseTest.MissScope.{}", std::process::id());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let n = name.clone();
        let holder = std::thread::spawn(move || {
            let l = BusLock::take(&n, 0).expect("free lock");
            held_tx.send(()).unwrap();
            let _ = done_rx.recv();
            drop(l);
        });
        held_rx.recv().unwrap();
        let scope = MissScope::begin();
        let t = Instant::now();
        assert!(BusLock::take(&name, 300).is_none());
        assert!(t.elapsed() >= Duration::from_millis(250), "the first take waits");
        let t = Instant::now();
        assert!(BusLock::take(&name, 300).is_none());
        assert!(t.elapsed() < Duration::from_millis(150), "the second take only looks");
        assert_eq!(scope.missed(), 8);
        drop(scope);
        let t = Instant::now();
        assert!(BusLock::take(&name, 300).is_none());
        assert!(t.elapsed() >= Duration::from_millis(250), "outside a sample it waits again");
        done_tx.send(()).unwrap();
        holder.join().unwrap();
        // once freed, a sample that missed it earlier still gets it
        let scope = MissScope::begin();
        assert!(BusLock::take(&name, 300).is_some());
        assert_eq!(scope.missed(), 0);
    }

    /// Windows names the process that has a lock, and only while it has it.
    #[test]
    fn lock_holder_by_process() {
        use super::{BusLock, lock_holder};
        let name = format!(r"Local\RigWiseTest.Holder.{}", std::process::id());
        assert_eq!(lock_holder(&name), None, "nobody made it yet");
        let l = BusLock::take(&name, 0).expect("free lock");
        assert_eq!(lock_holder(&name), Some(std::process::id()));
        // asked from another thread, as the monitor asks about other programs
        let n = name.clone();
        assert_eq!(std::thread::spawn(move || lock_holder(&n)).join().unwrap(), Some(std::process::id()));
        // a second handle keeps the mutex alive once it is given back
        let other = unsafe { windows::Win32::System::Threading::CreateMutexW(None, false, &windows::core::HSTRING::from(name.as_str())) }.unwrap();
        drop(l);
        assert_eq!(lock_holder(&name), None, "free again");
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(other);
        }
    }

    #[test]
    fn signer() {
        let subj = "E=admin@namazso.eu, CN=namazso.eu, O=namazso, L=Debrecen, C=HU";
        let iss = "CN=GLOBALTRUST 2015 CODESIGNING 1, OU=GLOBALTRUST Certification Service, O=e-commerce monitoring GmbH, L=Wien, S=Wien, C=AT";
        assert!(super::signer_ok("Valid", subj, iss).is_ok());
        assert!(super::signer_ok("NotTrusted", subj, iss).is_err());
        assert!(super::signer_ok("Valid", "CN=namazso.eu.evil.example, O=x", iss).is_err());
        assert!(super::signer_ok("Valid", "CN=Not namazso Ltd", iss).is_err());
        assert!(super::signer_ok("Valid", subj, "CN=Some Other CA, O=e-commerce monitoring GmbH").is_err());
        assert!(super::signer_ok("Valid", subj, "CN=GLOBALTRUST 2015 CODESIGNING 1, O=Someone Else").is_err());
    }

    #[test]
    fn pinned_file_cannot_change() {
        let p = std::env::temp_dir().join(format!("ku-pin-{}.bin", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        let mut f = super::pin_file(&p).unwrap();
        assert_eq!(super::sha256_handle(&mut f).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(std::fs::OpenOptions::new().write(true).open(&p).is_err(), "write while pinned");
        assert!(std::fs::remove_file(&p).is_err(), "delete while pinned");
        assert!(std::fs::read(&p).is_ok(), "others can still read it");
        drop(f);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn event_time() {
        assert_eq!(super::parse_event_time("  \r\n"), None);
        let x = "<Event><System><Provider Name='Microsoft-Windows-Kernel-Power'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-12T11:22:05.4630000Z'/></System></Event>";
        let t = super::parse_event_time(x).unwrap();
        assert!(t.contains("12 月 12 日"), "{t}");
        assert_eq!(super::parse_event_time("<Event/>"), Some(String::new()));
    }

    #[test]
    fn last_alive_stamp() {
        // EventLog 6008 on the 7950X3D test PC after the 2026-12-17 hang ("10:04:08 AM", UTC−7)
        let x = "<Event><System><Provider Name='EventLog'/><EventID Qualifiers='32768'>6008</EventID><TimeCreated SystemTime='2026-12-18T01:02:50.4813618Z'/></System><EventData><Data>10:04:08 AM</Data><Data>12/17/2026</Data><Data></Data><Data></Data><Data>57614</Data><Data></Data><Data></Data><Binary>EA070C00040011000A00040008004402EA070C00040011001100040008004402600900003C000000010000006009000001000000B00400000000000000000000</Binary></EventData></Event>";
        let alive = super::parse_last_alive(x).unwrap();
        assert_eq!(alive.to_rfc3339(), "2026-12-17T17:04:08.580+00:00");
        assert_eq!(super::parse_last_alive("<Event/>"), None);
        assert_eq!(super::parse_last_alive("<Binary>EA070C00</Binary>"), None);
        assert_eq!(super::parse_last_alive("<Binary>zz070C00040011000A00040008004402EA070C00040011001100040008004402</Binary>"), None);
        // a test run's last call at 01:07 local: the hang 9 hours later is not PawnIO's
        let last = chrono::DateTime::parse_from_rfc3339("2026-12-17T01:07:11-07:00").unwrap().to_utc();
        assert!(super::ran_on_after(last, alive));
        // a call a minute or two before the last stamp: the driver may have been involved
        assert!(!super::ran_on_after(alive - chrono::Duration::seconds(110), alive));
        assert!(!super::ran_on_after(alive + chrono::Duration::seconds(30), alive));
    }

    #[test]
    fn status_does_not_touch_a_blocked_driver() {
        for (installed, enabled, paused, admin, want) in [
            (true, false, true, true, "suspended"),
            (true, true, true, true, "suspended"),
            (true, false, false, true, "disabled"),
            (false, true, false, true, "not_installed"),
            (true, true, false, false, "need_admin"),
        ] {
            let mut s = super::Status { installed, enabled, admin, ..Default::default() };
            super::probe_status(&mut s, paused, || panic!("unexpected PawnIO open"));
            assert_eq!(s.state, want);
            assert!(s.driver_version.is_empty());
        }
    }

    #[test]
    fn a_failed_probe_is_never_ready() {
        let mut s = super::Status { installed: true, enabled: true, admin: true, ..Default::default() };
        for (result, want) in [
            (Err(super::MARK_FAILED), "error"), (Err(5), "need_admin"), (Err(2), "stopped"),
            (Ok(0x020000), "old_version"), (Ok(0x020200), "ready"),
        ] {
            super::probe_status(&mut s, false, || result);
            assert_eq!(s.state, want);
        }
        assert_eq!(s.driver_version, "2.2.0");
    }

    #[test]
    fn fast_reboot_is_not_the_same_session() {
        assert!(!super::same_session(Some(1000), Some(1020), 1060));
        assert!(!super::same_session(Some(i64::MIN), Some(1200), 1060));
        assert!(!super::same_session(Some(1000), None, 1060));
        assert!(super::same_session(Some(1000), Some(1200), 1001));
    }

    #[test]
    fn codes() {
        // CTL_CODE(41394, fn, METHOD_BUFFERED, FILE_ANY_ACCESS)
        let ctl = |f: u32| (41394u32 << 16) | (f << 2);
        assert_eq!(super::IOCTL_LOAD, ctl(0x821));
        assert_eq!(super::IOCTL_EXEC, ctl(0x841));
        assert_eq!(super::IOCTL_VERSION, ctl(0x861));
        assert_eq!(super::ver_num("2.2.0"), 0x020200);
        assert!(super::ver_num("2.0.1") < super::ver_num("2.1.0"));
    }

    #[test]
    fn modules_embedded() {
        for m in [super::Mod::IntelMsr, super::Mod::AmdFam17, super::Mod::SmbusI801, super::Mod::SmbusPiix4, super::Mod::IntelMchbar, super::Mod::LpcIo, super::Mod::RyzenSmu, super::Mod::IntelPchThermal] {
            assert!(m.blob().len() > 1000, "{}", m.name());
        }
    }

    /// The crash guard against this PC's own System log: a leftover marker from an earlier boot with
    /// its first and last driver call at RIGWISE_GUARD_SINCE / RIGWISE_GUARD_LAST (Unix seconds),
    /// then the start-up check. Writes into the data folder: point LOCALAPPDATA at a scratch folder.
    #[test]
    #[ignore]
    fn live_crash_guard() {
        let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<i64>().ok()).expect(k);
        let (since, last) = (env("RIGWISE_GUARD_SINCE"), env("RIGWISE_GUARD_LAST"));
        let pid = 4_000_000_000u32;
        std::fs::create_dir_all(crate::util::data_dir()).unwrap();
        let text = format!("boot={}\nsince={since}\nlast={last}\npid={pid}\n", super::boot_time() - 86_400);
        std::fs::write(super::active_file(pid), text).unwrap();
        let _ = std::fs::remove_file(super::suspend_file());
        super::set_suspended(None);
        super::startup_check();
        println!("suspended: {:?}", super::suspended());
        let _ = std::fs::remove_file(super::suspend_file());
    }

    /// A test run that used PawnIO leaves no marker behind: this one marks itself as `module` does …
    #[test]
    #[ignore]
    fn marks_itself_active() {
        // No real device. Failure to persist a marker must fail the first read.
        let path = super::active_file(std::process::id());
        std::fs::create_dir(&path).unwrap();
        assert_eq!(super::ActiveRead::begin().err(), Some(super::MARK_FAILED));
        std::fs::remove_dir(&path).unwrap();
        let first = super::ActiveRead::begin().unwrap();
        let second = super::ActiveRead::begin().unwrap();
        assert!(path.is_file());
        drop(first);
        assert!(path.is_file());
        drop(second);
        assert!(!path.exists());
        std::mem::forget(super::ActiveRead::begin().unwrap());
        println!("marked {}", path.exists());
    }

    /// … and is run here on its own, with a data folder of its own.
    #[test]
    fn a_test_run_takes_its_marker_away() {
        let dir = std::env::temp_dir().join(format!("rw-marker-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("RigWise")).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ring0::tests::marks_itself_active", "--ignored", "--nocapture"])
            .env("LOCALAPPDATA", &dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(out.status.success() && text.contains("marked true"), "{text} {}", String::from_utf8_lossy(&out.stderr));
        let left: Vec<_> = std::fs::read_dir(dir.join("RigWise")).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with("ring0-active-")).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(left.is_empty(), "{left:?}");
    }

    /// The marker's `last` follows the calls: reads the AMD Tctl register every 5 s for 70 s and
    /// prints the marker before and after. Elevated, PawnIO, an AMD CPU; LOCALAPPDATA at a scratch folder.
    #[test]
    #[ignore]
    fn live_crash_guard_heartbeat() {
        let m = super::module(super::Mod::AmdFam17).expect("AMDFamily17 module");
        let marker = || std::fs::read_to_string(super::active_file(std::process::id())).unwrap_or_default().replace('\n', " ");
        println!("start: {}", marker());
        for _ in 0..14 {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let _ = m.call1("ioctl_read_smn", &[0x59800]);
        }
        println!("after 70 s: {}", marker());
        super::clean_exit();
        println!("after clean exit, file there: {}", super::active_file(std::process::id()).exists());
    }

    /// Needs an elevated prompt and PawnIO installed: cargo test --lib live_ring0 -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_ring0() {
        println!("{:?}", super::status());
        println!("{}", super::diagnostics());
        super::clean_exit(); // don't leave a ring0-active marker for the crash guard
    }
}
