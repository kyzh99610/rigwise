//! NVIDIA Management Library (nvml.dll, installed with every NVIDIA driver): GPU details and live
//! sensors, read-only, no admin needed. Loaded at run time so machines without NVIDIA cards are fine.

use serde::Serialize;
use std::ffi::{c_char, c_void};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH};
use windows::core::{HSTRING, PCSTR};

type Dev = *mut c_void;
type FnU32 = unsafe extern "C" fn(Dev, *mut u32) -> i32;
type FnStr = unsafe extern "C" fn(Dev, *mut c_char, u32) -> i32;
type FnClock = unsafe extern "C" fn(Dev, u32, *mut u32) -> i32;
type FnU64 = unsafe extern "C" fn(Dev, *mut u64) -> i32;
type FnTriple = unsafe extern "C" fn(Dev, *mut Triple) -> i32;
type FnMemV2 = unsafe extern "C" fn(Dev, *mut MemV2) -> i32;
type FnUtil = unsafe extern "C" fn(Dev, *mut Util) -> i32;
type FnMinMax = unsafe extern "C" fn(Dev, *mut u32, *mut u32) -> i32;
type FnPci = unsafe extern "C" fn(Dev, *mut PciInfo) -> i32;

/// nvmlPciInfo_t (same layout for _v2 and _v3)
#[repr(C)]
struct PciInfo {
    bus_id_legacy: [c_char; 16],
    domain: u32,
    bus: u32,
    device: u32,
    pci_device_id: u32,
    pci_subsystem_id: u32,
    bus_id: [c_char; 32],
}

/// nvmlFanSpeedInfo_t
#[repr(C)]
#[derive(Default)]
struct FanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}
/// NVML_STRUCT_VERSION(FanSpeedInfo, 1)
const FAN_SPEED_V1: u32 = std::mem::size_of::<FanSpeedInfo>() as u32 | (1 << 24);
type FnFanRpm = unsafe extern "C" fn(Dev, *mut FanSpeedInfo) -> i32;
/// nvmlDeviceGetEncoderUtilization / DecoderUtilization: percent and sampling period in µs
type FnCodec = unsafe extern "C" fn(Dev, *mut u32, *mut u32) -> i32;
/// nvmlProcessInfo_t as the _v2 and _v3 calls fill it: the PID, then the memory in use and two instance numbers
#[repr(C)]
#[derive(Default, Clone)]
struct ProcessInfo {
    pid: u32,
    _rest: [u64; 2],
}
type FnProcs = unsafe extern "C" fn(Dev, *mut u32, *mut ProcessInfo) -> i32;

#[repr(C)]
#[derive(Default)]
struct Util {
    gpu: u32,
    memory: u32,
}
#[repr(C)]
#[derive(Default)]
struct Triple {
    total: u64,
    free: u64,
    used: u64,
}

/// nvmlMemory_v2_t: "used" without the memory the driver reserves for itself (what nvidia-smi
/// shows; the old call counts the reserved part as used, ~300 MB more on current cards).
#[repr(C)]
#[derive(Default)]
struct MemV2 {
    version: u32,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}
/// NVML_STRUCT_VERSION(Memory, 2): struct size | version << 24
const MEM_V2_VERSION: u32 = std::mem::size_of::<MemV2>() as u32 | (2 << 24);

/// nvmlMarginTemperature_v1_t: how many °C the card is below its highest operating temperature,
/// nvidia-smi's "GPU Current T.Limit Temp". RTX 50 (Blackwell) cards report no hotspot temperature
/// any more; this is the reading NVIDIA gives instead.
#[repr(C)]
#[derive(Default)]
struct MarginV1 {
    version: u32,
    margin: i32,
}
/// NVML_STRUCT_VERSION(MarginTemperature, 1)
const MARGIN_V1_VERSION: u32 = std::mem::size_of::<MarginV1>() as u32 | (1 << 24);

struct Lib {
    /// the loaded nvml.dll (an HMODULE), freed after nvmlShutdown when the driver is replaced
    module: usize,
    shutdown: Option<unsafe extern "C" fn() -> i32>,
    count: unsafe extern "C" fn(*mut u32) -> i32,
    handle: unsafe extern "C" fn(u32, *mut Dev) -> i32,
    driver: Option<unsafe extern "C" fn(*mut c_char, u32) -> i32>,
    name: Option<FnStr>,
    vbios: Option<FnStr>,
    temp: Option<FnClock>,
    fan: Option<FnU32>,
    power: Option<FnU32>,
    limit: Option<FnU32>,
    limit_default: Option<FnU32>,
    limit_range: Option<FnMinMax>,
    clock: Option<FnClock>,
    clock_max: Option<FnClock>,
    util: Option<FnUtil>,
    mem: Option<FnTriple>,
    mem_v2: Option<FnMemV2>,
    bar1: Option<FnTriple>,
    pcie_gen: Option<FnU32>,
    pcie_width: Option<FnU32>,
    pcie_gen_max: Option<FnU32>,
    pcie_gen_host: Option<FnU32>,
    pcie_width_max: Option<FnU32>,
    cores: Option<FnU32>,
    reasons: Option<FnU64>,
    pci: Option<FnPci>,
    mem_bus: Option<FnU32>,
    fans: Option<FnU32>,
    fan_rpm: Option<FnFanRpm>,
    encoder: Option<FnCodec>,
    decoder: Option<FnCodec>,
    replays: Option<FnU32>,
    /// (device, fan, out): nvmlDeviceGetFanControlPolicy_v2 and nvmlDeviceGetFanSpeed_v2
    fan_policy: Option<FnClock>,
    fan_speed: Option<FnClock>,
    margin: Option<unsafe extern "C" fn(Dev, *mut MarginV1) -> i32>,
    /// nvmlDeviceGetPerformanceState: 0 = P0 … 15 = P15, 32 = unknown
    pstate: Option<FnU32>,
    /// nvmlDeviceGetComputeRunningProcesses and …GraphicsRunningProcesses (count, infos)
    compute: Option<FnProcs>,
    graphics: Option<FnProcs>,
}

/// nvmlFanControlPolicy_t: NVML_FAN_POLICY_MANUAL (0 = the card's own temperature control)
const FAN_POLICY_MANUAL: u32 = 1;

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = format!("{name}\0");
    let f = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr())) }?;
    Some(unsafe { std::mem::transmute_copy(&f) })
}

/// "C:\Program Files" from the system's known-folder table. Not %ProgramFiles%: the elevated app
/// would take that from the user's environment (HKCU\Environment), which any program can change.
fn program_files() -> Option<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// Set once `load` refused an old driver's NVML: the GPU's NVML readings come back only after
/// RigWise is reopened (the monitor says so).
static NEEDS_REOPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn needs_reopen() -> bool {
    NEEDS_REOPEN.load(std::sync::atomic::Ordering::Relaxed)
}

fn load() -> Option<Lib> {
    // current drivers put nvml.dll in System32; old ones (before ~2019) only in NVSMI
    let lib = unsafe { LoadLibraryExW(&HSTRING::from("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .or_else(|e| {
            let p = format!(r"{}\NVIDIA Corporation\NVSMI\nvml.dll", program_files().ok_or(e)?);
            unsafe { LoadLibraryExW(&HSTRING::from(p), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
        })
        .ok()?;
    // an older driver's copy left behind by a driver swap must not be initialized again
    if let Some((old, running)) = stale_copy() {
        NEEDS_REOPEN.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::util::log(&tr!("NVIDIA 驱动已经换成 {running}，旧驱动 {old} 的 NVML 还留在机灵里，再用它会让机灵崩溃：重新打开机灵之前不再用 NVML 读显卡", running, old));
        let _ = unsafe { FreeLibrary(lib) };
        return None;
    }
    unsafe {
        let init = sym::<unsafe extern "C" fn() -> i32>(lib, "nvmlInit_v2");
        if init.is_none_or(|f| f() != 0) {
            // freed; NVIDIA's loader stays mapped anyway once it has loaded a driver's nvml.dll
            // (see `DriverSwap`)
            let _ = FreeLibrary(lib);
            return None;
        }
        Some(Lib {
            module: lib.0 as usize,
            shutdown: sym(lib, "nvmlShutdown"),
            count: sym(lib, "nvmlDeviceGetCount_v2")?,
            handle: sym(lib, "nvmlDeviceGetHandleByIndex_v2")?,
            driver: sym(lib, "nvmlSystemGetDriverVersion"),
            name: sym(lib, "nvmlDeviceGetName"),
            vbios: sym(lib, "nvmlDeviceGetVbiosVersion"),
            temp: sym(lib, "nvmlDeviceGetTemperature"),
            fan: sym(lib, "nvmlDeviceGetFanSpeed"),
            power: sym(lib, "nvmlDeviceGetPowerUsage"),
            limit: sym(lib, "nvmlDeviceGetEnforcedPowerLimit"),
            limit_default: sym(lib, "nvmlDeviceGetPowerManagementDefaultLimit"),
            limit_range: sym(lib, "nvmlDeviceGetPowerManagementLimitConstraints"),
            clock: sym(lib, "nvmlDeviceGetClockInfo"),
            clock_max: sym(lib, "nvmlDeviceGetMaxClockInfo"),
            util: sym(lib, "nvmlDeviceGetUtilizationRates"),
            mem: sym(lib, "nvmlDeviceGetMemoryInfo"),
            mem_v2: sym(lib, "nvmlDeviceGetMemoryInfo_v2"),
            bar1: sym(lib, "nvmlDeviceGetBAR1MemoryInfo"),
            pcie_gen: sym(lib, "nvmlDeviceGetCurrPcieLinkGeneration"),
            pcie_width: sym(lib, "nvmlDeviceGetCurrPcieLinkWidth"),
            // the card's own maximum; "Max" is the lower of the card's and the slot's (nvidia-smi's
            // "Device Max" / "Max")
            pcie_gen_max: sym(lib, "nvmlDeviceGetGpuMaxPcieLinkGeneration").or_else(|| sym(lib, "nvmlDeviceGetMaxPcieLinkGeneration")),
            pcie_gen_host: sym(lib, "nvmlDeviceGetMaxPcieLinkGeneration"),
            pcie_width_max: sym(lib, "nvmlDeviceGetMaxPcieLinkWidth"),
            cores: sym(lib, "nvmlDeviceGetNumGpuCores"),
            reasons: sym(lib, "nvmlDeviceGetCurrentClocksEventReasons").or_else(|| sym(lib, "nvmlDeviceGetCurrentClocksThrottleReasons")),
            pci: sym(lib, "nvmlDeviceGetPciInfo_v3").or_else(|| sym(lib, "nvmlDeviceGetPciInfo_v2")),
            mem_bus: sym(lib, "nvmlDeviceGetMemoryBusWidth"),
            fans: sym(lib, "nvmlDeviceGetNumFans"),
            fan_rpm: sym(lib, "nvmlDeviceGetFanSpeedRPM"),
            encoder: sym(lib, "nvmlDeviceGetEncoderUtilization"),
            decoder: sym(lib, "nvmlDeviceGetDecoderUtilization"),
            replays: sym(lib, "nvmlDeviceGetPcieReplayCounter"),
            fan_policy: sym(lib, "nvmlDeviceGetFanControlPolicy_v2"),
            fan_speed: sym(lib, "nvmlDeviceGetFanSpeed_v2"),
            margin: sym(lib, "nvmlDeviceGetMarginTemperature"),
            pstate: sym(lib, "nvmlDeviceGetPerformanceState"),
            // _v2 first: the first 535 drivers are said to fill larger entries in _v3
            compute: sym(lib, "nvmlDeviceGetComputeRunningProcesses_v2").or_else(|| sym(lib, "nvmlDeviceGetComputeRunningProcesses_v3")),
            graphics: sym(lib, "nvmlDeviceGetGraphicsRunningProcesses_v2").or_else(|| sym(lib, "nvmlDeviceGetGraphicsRunningProcesses_v3")),
        })
    }
}

struct State {
    lib: Option<Lib>,
    /// load() ran since the start or the last driver swap
    tried: bool,
}

static STATE: RwLock<State> = RwLock::new(State { lib: None, tried: false });

pub(crate) fn try_read<T>(l: &RwLock<T>) -> Option<RwLockReadGuard<'_, T>> {
    match l.try_read() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

pub(crate) fn try_write<T>(l: &RwLock<T>) -> Option<RwLockWriteGuard<'_, T>> {
    match l.try_write() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Runs `f` with the loaded library: None without one, and at once (never waiting) while
/// `DriverSwap` holds it closed.
fn with_lib<R>(f: impl FnOnce(&Lib) -> R) -> Option<R> {
    if !outside_swap::may_call() {
        return None;
    }
    // one load at a time, and whoever asks meanwhile waits for it: at the start the monitor and the
    // hardware scan ask at once, and the scan went without the NVIDIA card's data. Taken before a
    // look at STATE, so that only a `DriverSwap` can be what holds it
    let one = LOADING.lock().unwrap_or_else(|p| p.into_inner());
    if !try_read(&STATE)?.tried {
        let mut g = try_write(&STATE)?;
        if !g.tried {
            outside_swap::watch();
            g.lib = load();
            g.tried = true;
        }
    }
    let g = try_read(&STATE)?;
    let lib = g.lib.as_ref()?;
    drop(one); // calls run side by side as before
    Some(f(lib))
}

static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Keeps NVIDIA's libraries (nvml.dll, nvapi64.dll) shut while its driver is replaced. The
/// installer swaps the driver under the loaded copies, and a call into them at that moment ended
/// RigWise: BD790i with an RTX 4080, 616.56 → 621.47 (2026-12-18), access violation in the old
/// nvml.dll 2.5 minutes into the install, from the background monitor's once-a-second read (the
/// installer finished on its own). Taking it waits for calls in progress, then shuts both
/// libraries down; while it is held every read returns nothing at once. NVAPI is unloaded and the
/// first read after the swap loads the new driver's copy. NVML is not: System32's nvml.dll is
/// NVIDIA's loader (the driver's nvml_loader.dll), which loads the running driver's nvml.dll from
/// the DriverStore on its first init, and neither leaves the process after nvmlShutdown and
/// FreeLibrary, so after the swap a new init would reach the old driver's copy again, and that
/// copy crashes under the new driver. Found from the minidump of the crash on the Ryzen 9 9950X /
/// RTX 5070 Ti (616.56 → 621.47, 2026-12-19, 21 s after the install; WER's LocalDumps kept it in
/// %LOCALAPPDATA%\CrashDumps): every nvmlInit clears the copy's globals, its cached driver version
/// among them; its first init path (adapters through D3DKMT, with D3DKMTQueryAdapterInfo and the
/// other gdi32 functions looked up into its context) evidently found no GPU it accepts, and its
/// fallback path (RVA 0x178520 in 616.56's nvml.dll) makes a new, zeroed context without those
/// functions and still returns success. Live readings then work ("init 0 and one device", checked
/// the same day), but the hardware rescan's nvmlSystemGetDriverVersion had no cached version and
/// called the context's D3DKMTQueryAdapterInfo: a null pointer, so the process jumped to address 0
/// (WER: fault module unknown, offset 0, exception data 8). So `load` refuses a DriverStore
/// nvml.dll already mapped that isn't in a present display adapter's driver folder (`stale_copy`),
/// and NVML stays off until RigWise is opened again; `reopen_note` says so in the install result.
///
/// A swap that something else starts (NVIDIA App, NVIDIA's own installer, Windows Update by itself)
/// takes no `DriverSwap`: `outside_swap` notices it.
pub struct DriverSwap {
    _nvml: RwLockWriteGuard<'static, State>,
    _nvapi: crate::nvapi::Closed,
}

impl Drop for DriverSwap {
    fn drop(&mut self) {
        // the card going away and coming back was this swap's own doing
        outside_swap::forget();
    }
}

/// NVIDIA's driver replaced by something other than RigWise while its libraries are loaded here. The
/// background monitor reads NVML every second, and a call into the old copy once the driver under it
/// has changed ends RigWise (see `DriverSwap`). Windows takes the card's display interface away and
/// brings it back when it changes the driver, and says so (CM_Register_Notification). From then on
/// nothing calls NVML or NVAPI until the card has been back for `QUIET`; then the old copies are
/// either still the running driver's (the card was only switched off and on, as laptops do) and are
/// used again, or they are given up until RigWise is reopened. They are never shut down or freed at
/// that point: that would be a call into the old copy too.
pub(crate) mod outside_swap {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;

    /// GUID_DEVINTERFACE_DISPLAY_ADAPTER (ntddvdeo.h)
    const DISPLAY_ADAPTER: windows::core::GUID = windows::core::GUID::from_u128(0x5b45201d_f2f2_4f3b_85bb_30ff1f953599);
    /// how long the card must stay before its driver is looked at (ms)
    const QUIET: u64 = 30_000;
    /// how soon to look again while there is no NVIDIA driver to compare with (ms)
    const AGAIN: u64 = 5_000;

    /// `now()` of the last time an NVIDIA display adapter came or went, 0 = not since the last look
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    /// the NVIDIA driver version that ran when a library was loaded
    static LOADED: Mutex<String> = Mutex::new(String::new());

    fn now() -> u64 {
        unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }.max(1)
    }

    /// Start listening (once) and remember the running driver; called before a library is loaded.
    pub(crate) fn watch() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let mut f = di::CM_NOTIFY_FILTER { cbSize: std::mem::size_of::<di::CM_NOTIFY_FILTER>() as u32, FilterType: di::CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, ..Default::default() };
            f.u.DeviceInterface = di::CM_NOTIFY_FILTER_0_0 { ClassGuid: DISPLAY_ADAPTER };
            // kept until RigWise ends
            let mut h = di::HCMNOTIFICATION::default();
            let r = unsafe { di::CM_Register_Notification(&f, None, Some(on_change), &mut h) };
            if r != di::CR_SUCCESS {
                crate::util::log(&format!("CM_Register_Notification: {}", r.0));
            }
        });
        let version = adapter_drivers().1;
        *LOADED.lock().unwrap_or_else(|p| p.into_inner()) = version;
    }

    unsafe extern "system" fn on_change(_: di::HCMNOTIFICATION, _: *const c_void, action: di::CM_NOTIFY_ACTION, data: *const di::CM_NOTIFY_EVENT_DATA, size: u32) -> u32 {
        if action == di::CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL || action == di::CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL {
            // the interface's path follows the fixed part, up to `size` bytes in all
            let at = std::mem::offset_of!(di::CM_NOTIFY_EVENT_DATA, u) + std::mem::offset_of!(di::CM_NOTIFY_EVENT_DATA_0_0, SymbolicLink);
            let n = (size as usize).saturating_sub(at) / 2;
            let link: Vec<u16> = (0..n).map(|i| unsafe { data.cast::<u8>().add(at).cast::<u16>().add(i).read_unaligned() }).take_while(|c| *c != 0).collect();
            if is_nvidia(&String::from_utf16_lossy(&link)) {
                CHANGED.store(now(), Ordering::SeqCst);
            }
        }
        0 // ERROR_SUCCESS
    }

    /// "\\?\PCI#VEN_10DE&DEV_2C05&SUBSYS_…#{5b45201d-…}"
    pub(super) fn is_nvidia(link: &str) -> bool {
        link.to_ascii_uppercase().contains("VEN_10DE")
    }

    /// A `DriverSwap` ends: what it changed is dealt with, and the next load remembers the new driver.
    pub(super) fn forget() {
        LOADED.lock().unwrap_or_else(|p| p.into_inner()).clear();
        CHANGED.store(0, Ordering::SeqCst);
    }

    #[derive(Debug, PartialEq)]
    pub(super) enum Look {
        /// no NVIDIA driver runs: not back yet, or switched off
        Wait,
        /// the driver the libraries belong to
        Same,
        Replaced,
    }

    pub(super) fn judge(loaded: &str, running: &str, stale: bool) -> Look {
        if running.is_empty() {
            Look::Wait
        } else if stale || (!loaded.is_empty() && loaded != running) {
            Look::Replaced
        } else {
            Look::Same
        }
    }

    /// Whether NVML and NVAPI may be called now. One atomic read unless the card came or went.
    pub(crate) fn may_call() -> bool {
        let at = CHANGED.load(Ordering::SeqCst);
        if at == 0 {
            return true;
        }
        if now().saturating_sub(at) < QUIET {
            return false;
        }
        let running = adapter_drivers().1;
        let loaded = LOADED.lock().unwrap_or_else(|p| p.into_inner()).clone();
        match judge(&loaded, &running, stale_copy().is_some()) {
            Look::Wait => {
                let _ = CHANGED.compare_exchange(at, now().saturating_sub(QUIET - AGAIN).max(1), Ordering::SeqCst, Ordering::SeqCst);
                false
            }
            // a change since `at` was read is looked at next time
            Look::Same => {
                // no library yet (no driver at the last try): try again with the one that is there now
                if let Some(mut g) = try_write(&STATE) {
                    if g.lib.is_none() && !needs_reopen() {
                        g.tried = false;
                    }
                }
                CHANGED.compare_exchange(at, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok()
            }
            Look::Replaced => {
                if retire(&loaded, &running) {
                    let _ = CHANGED.compare_exchange(at, 0, Ordering::SeqCst, Ordering::SeqCst);
                }
                false
            }
        }
    }

    /// Tests: hands `on_change` the event Windows sends for the display adapter at `link`.
    #[cfg(test)]
    pub(super) fn pretend_event(link: &str, action: di::CM_NOTIFY_ACTION) {
        let mut b: Vec<u16> = vec![0; 4 + 8]; // FilterType, Reserved, ClassGuid
        b.extend(link.encode_utf16().chain([0]));
        // aligned like the real one
        let words: Vec<u32> = b.chunks(2).map(|c| c[0] as u32 | (*c.get(1).unwrap_or(&0) as u32) << 16).collect();
        unsafe { on_change(di::HCMNOTIFICATION::default(), std::ptr::null(), action, words.as_ptr().cast(), (b.len() * 2) as u32) };
    }

    /// Tests: the card changed `ago` ms ago, with the libraries of driver `loaded` (None = the real one).
    #[cfg(test)]
    pub(super) fn pretend_changed(ago: u64, loaded: Option<&str>) {
        if let Some(v) = loaded {
            *LOADED.lock().unwrap() = v.into();
        }
        CHANGED.store(now().saturating_sub(ago).max(1), Ordering::SeqCst);
    }

    /// Give up the old driver's libraries without a call into them. False while one is in use.
    fn retire(loaded: &str, running: &str) -> bool {
        let Some(mut g) = try_write(&STATE) else { return false };
        if !crate::nvapi::retire() {
            return false;
        }
        let had = g.lib.take().is_some();
        // nothing of the old driver was in use: the new one's may be loaded
        g.tried = had || needs_reopen();
        if had {
            NEEDS_REOPEN.store(true, Ordering::Relaxed);
            let name = |v: &str| crate::system::nvidia_friendly(v).unwrap_or_else(|| "?".into());
            let (running, old) = (name(running), name(loaded));
            crate::util::log(&tr!("NVIDIA 驱动已经换成 {running}，旧驱动 {old} 的 NVML 还留在机灵里，再用它会让机灵崩溃：重新打开机灵之前不再用 NVML 读显卡", running, old));
        }
        true
    }
}

impl DriverSwap {
    /// After the install: the line for the result when the old driver's NVML is still in this
    /// process (`stale_copy`), so the GPU's readings come back only after RigWise is reopened.
    pub fn reopen_note(&self) -> Option<String> {
        stale_copy().map(|(old, _)| tr!("ℹ 旧驱动 {old} 的显卡读数接口（NVML）还留在机灵里：重新打开机灵后，实时监控和硬件信息才能读到新驱动的显卡数据", old))
    }
}

/// The path of a driver's own nvml.dll (in the DriverStore) already mapped into this process.
fn mapped_driver_copy() -> Option<String> {
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    use windows::Win32::System::ProcessStatus::K32EnumProcessModules;
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut mods = vec![HMODULE::default(); 2048];
    let mut need = 0u32;
    let size = std::mem::size_of_val(mods.as_slice()) as u32;
    if !unsafe { K32EnumProcessModules(GetCurrentProcess(), mods.as_mut_ptr(), size, &mut need) }.as_bool() {
        return None;
    }
    let n = (need as usize / std::mem::size_of::<HMODULE>()).min(mods.len());
    mods[..n].iter().find_map(|&m| {
        let mut buf = [0u16; 1024];
        let len = (unsafe { GetModuleFileNameW(Some(m), &mut buf) } as usize).min(buf.len());
        let p = String::from_utf16_lossy(&buf[..len]);
        is_driver_copy(&p).then_some(p)
    })
}

fn is_driver_copy(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    l.contains(r"\driverstore\") && l.ends_with(r"\nvml.dll")
}

/// An older driver's nvml.dll still mapped in this process (see `DriverSwap`): it isn't in the
/// DriverStore folder of any display adapter present now, which is where NVIDIA's loader takes the
/// running driver's copy from. When no adapter names such a folder (an older driver that keeps its
/// user-mode files in System32), its version against System32's nvml.dll decides, and either
/// unreadable counts as stale too. (old, running) in NVIDIA's numbering.
fn stale_copy() -> Option<(String, String)> {
    let mapped = mapped_driver_copy()?;
    let (dirs, nv_version) = adapter_drivers();
    let system32 = crate::util::version_string(&format!(r"{}\System32\nvml.dll", crate::util::windir()), "FileVersion");
    let old = crate::util::version_string(&mapped, "FileVersion");
    let stale = if dirs.is_empty() { is_stale(&old, &system32) } else { !in_dirs(&mapped, &dirs) };
    let running = if nv_version.is_empty() { system32 } else { nv_version };
    stale.then(|| (nv_name(&old), nv_name(&running)))
}

fn is_stale(old: &str, running: &str) -> bool {
    old.is_empty() || running.is_empty() || old != running
}

/// The DriverStore folders the present display adapters' user-mode drivers run from
/// (UserModeDriverName in each adapter's driver key: "C:\WINDOWS\System32\DriverStore\
/// FileRepository\nv_dispi.inf_amd64_<hash>\nvldumdx.dll" on the RTX 5070 Ti with 621.47), and the
/// NVIDIA adapter's driver version. Only present adapters: the key of a card that was moved or
/// removed keeps its old folder.
fn adapter_drivers() -> (Vec<String>, String) {
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    use windows::Win32::Devices::Properties as pr;
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    let (mut dirs, mut version) = (vec![], String::new());
    unsafe {
        let Ok(set) = di::SetupDiGetClassDevsW(Some(&di::GUID_DEVCLASS_DISPLAY), None, None, di::DIGCF_PRESENT) else { return (dirs, version) };
        for i in 0..64 {
            let mut d = di::SP_DEVINFO_DATA { cbSize: std::mem::size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if di::SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            // "{4d36e968-e325-11ce-bfc1-08002be10318}\0001", the driver key under Control\Class
            let mut ty = pr::DEVPROPTYPE(0);
            let mut b = [0u8; 512];
            if di::SetupDiGetDevicePropertyW(set, &d, &pr::DEVPKEY_Device_Driver, &mut ty, Some(&mut b), None, 0).is_err() || ty != pr::DEVPROP_TYPE_STRING {
                continue;
            }
            let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
            let key = String::from_utf16_lossy(&w);
            if key.is_empty() || key.contains("..") {
                continue;
            }
            let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(format!(r"SYSTEM\CurrentControlSet\Control\Class\{key}"), KEY_READ) else { continue };
            let names: Vec<String> = k.get_value("UserModeDriverName").unwrap_or_default();
            dirs.extend(names.iter().filter_map(|n| driver_dir(n)));
            let provider: String = k.get_value("ProviderName").unwrap_or_default();
            if version.is_empty() && provider.to_ascii_uppercase().contains("NVIDIA") {
                version = k.get_value("DriverVersion").unwrap_or_default();
            }
        }
        let _ = di::SetupDiDestroyDeviceInfoList(set);
    }
    dirs.sort();
    dirs.dedup();
    (dirs, version)
}

/// The DriverStore folder of a user-mode driver's full path, lower case; None for anything else
/// (a bare file name in System32).
fn driver_dir(path: &str) -> Option<String> {
    let l = path.trim().to_ascii_lowercase();
    let (dir, _) = l.rsplit_once('\\')?;
    (l.get(1..3) == Some(r":\") && dir.contains(r"\driverstore\")).then(|| dir.to_string())
}

fn in_dirs(mapped: &str, dirs: &[String]) -> bool {
    let l = mapped.to_ascii_lowercase();
    l.rsplit_once('\\').is_some_and(|(dir, _)| dirs.iter().any(|d| d == dir))
}

/// nvml.dll's file version 8.17.16.1656 → 616.56, numbered like the driver's.
fn nv_name(v: &str) -> String {
    crate::system::nvidia_friendly(v).unwrap_or_else(|| if v.is_empty() { "?".into() } else { v.to_string() })
}

pub fn close_for_driver_swap() -> DriverSwap {
    let mut g = STATE.write().unwrap_or_else(|p| p.into_inner());
    if let Some(l) = g.lib.take() {
        // freed only after a clean shutdown: NVML's own threads must have stopped
        if l.shutdown.is_some_and(|f| unsafe { f() } == 0) {
            let _ = unsafe { FreeLibrary(HMODULE(l.module as *mut c_void)) };
        }
    }
    g.tried = false;
    crate::util::log(&tr!("NVIDIA 驱动更换期间，先停止读取显卡传感器（NVML / NVAPI）"));
    DriverSwap { _nvml: g, _nvapi: crate::nvapi::close() }
}

fn codec(f: Option<FnCodec>, d: Dev) -> Option<u32> {
    let (mut u, mut period) = (0u32, 0u32);
    (unsafe { f?(d, &mut u, &mut period) } == 0).then_some(u)
}

/// Every fan's RPM (nvmlDeviceGetFanSpeedRPM, driver 535 and later); empty when unsupported.
fn fan_rpm(l: &Lib, d: Dev) -> Vec<u32> {
    let (Some(n), Some(f)) = (u32_of(l.fans, d), l.fan_rpm) else { return vec![] };
    (0..n.min(8))
        .map_while(|fan| {
            let mut i = FanSpeedInfo { version: FAN_SPEED_V1, fan, speed: 0 };
            (unsafe { f(d, &mut i) } == 0).then_some(i.speed)
        })
        .collect()
}

/// See `NvGpu.idle`.
fn idle_of(l: &Lib, d: Dev) -> Option<bool> {
    let util = l.util.and_then(|f| {
        let mut u = Util::default();
        (unsafe { f(d, &mut u) } == 0).then_some(u.gpu)
    });
    let compute = pids(l.compute, d).zip(pids(l.graphics, d)).map(|(c, g)| only_compute(&c, &g));
    idle_from(util, compute, u32_of(l.pstate, d))
}

/// The programs in one of NVML's two lists.
fn pids(f: Option<FnProcs>, d: Dev) -> Option<Vec<u32>> {
    let f = f?;
    let mut v = vec![ProcessInfo::default(); 512];
    let mut n = v.len() as u32;
    (unsafe { f(d, &mut n, v.as_mut_ptr()) } == 0).then(|| v.iter().take(n as usize).map(|p| p.pid).collect())
}

/// How many programs only compute on the card. Every window on a card that drives a display is in both
/// lists (nvidia-smi's type C+G): 27 of them on the 13900KS at 0-1 % load, 2026-12-24.
fn only_compute(compute: &[u32], graphics: &[u32]) -> u32 {
    compute.iter().filter(|p| !graphics.contains(p)).count() as u32
}

/// Load (%), programs that only compute and P-state → `NvGpu.idle`. Up to 10 % is an idle desktop's own.
fn idle_from(util: Option<u32>, compute: Option<u32>, pstate: Option<u32>) -> Option<bool> {
    if util.is_some_and(|u| u > 10) || compute.is_some_and(|n| n > 0) {
        return Some(false);
    }
    (util.is_some() && compute == Some(0) && pstate == Some(0)).then_some(true)
}

/// One card as it was when read, for what "prefer maximum performance" does to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rest {
    /// load in %
    pub load: Option<u32>,
    /// core clock in MHz
    pub mhz: Option<u32>,
    pub watts: Option<f64>,
    pub pstate: Option<u32>,
    /// see `NvGpu.idle`
    pub idle: Option<bool>,
}

impl Rest {
    fn numbers(&self) -> Option<(u32, u32, f64)> {
        Some((self.load?, self.mhz?, self.watts?))
    }
}

/// Every NVIDIA card's `Rest`.
pub fn at_rest() -> Vec<Rest> {
    with_lib(|l| {
        devices(l)
            .into_iter()
            .map(|d| {
                let mut u = Util::default();
                let load = l.util.is_some_and(|f| unsafe { f(d, &mut u) } == 0).then_some(u.gpu);
                Rest { load, mhz: clock_of(l.clock, d, 0), watts: u32_of(l.power, d).map(|v| v as f64 / 1000.0), pstate: u32_of(l.pstate, d), idle: idle_of(l, d) }
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Whether a card with nothing to do keeps its full speed, and the (load %, MHz, W) that shows it:
/// Some(true) = one sat idle in P0, Some(false) = none did and one had dropped to a power-saving state
/// (P5 and lower; P0-P3 are the 3D states), None = can't tell (busy, or not read).
/// "Prefer maximum performance" doesn't settle it: it holds a card that drives the display (13900KS's
/// RTX 5070: P0, 2572 MHz, 39 W), while one without a display that has nothing to work on drops all the same (7800X3D's
/// RTX 4070 Ti SUPER, monitor on the board: P8, 210 MHz, 4 W, 2026-12-25; also the 9700X's and the AERO 15's).
pub fn stays_fast(cards: &[Rest]) -> (Option<bool>, Option<(u32, u32, f64)>) {
    if let Some(c) = cards.iter().find(|c| c.idle == Some(true)) {
        return (Some(true), c.numbers());
    }
    match cards.iter().find(|c| c.pstate.is_some_and(|p| (5..=15).contains(&p))) {
        Some(c) => (Some(false), c.numbers()),
        None => (None, None),
    }
}

fn u32_of(f: Option<FnU32>, d: Dev) -> Option<u32> {
    let f = f?;
    let mut v = 0u32;
    (unsafe { f(d, &mut v) } == 0).then_some(v)
}
/// The memory overclock in MHz from the running and the maximum memory clock (see `NvGpu.mem_oc`);
/// 20 MHz of slack for rounding.
fn mem_oc(now: Option<u32>, max: Option<u32>) -> Option<u32> {
    match (now, max) {
        (Some(n), Some(m)) if m > 0 && n > m + 20 => Some(n - m),
        _ => None,
    }
}

fn clock_of(f: Option<FnClock>, d: Dev, kind: u32) -> Option<u32> {
    let f = f?;
    let mut v = 0u32;
    (unsafe { f(d, kind, &mut v) } == 0).then_some(v)
}
fn str_of(f: Option<FnStr>, d: Dev) -> String {
    let Some(f) = f else { return String::new() };
    let mut b = [0 as c_char; 96];
    if unsafe { f(d, b.as_mut_ptr(), b.len() as u32) } != 0 {
        return String::new();
    }
    let bytes: Vec<u8> = b.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}
fn triple_of(f: Option<FnTriple>, d: Dev) -> Option<Triple> {
    let f = f?;
    let mut t = Triple::default();
    (unsafe { f(d, &mut t) } == 0).then_some(t)
}

/// °C below the card's highest operating temperature (negative: above it), None without the call.
fn margin_of(l: &Lib, d: Dev) -> Option<i32> {
    let f = l.margin?;
    let mut m = MarginV1 { version: MARGIN_V1_VERSION, ..Default::default() };
    (unsafe { f(d, &mut m) } == 0).then_some(m.margin)
}

/// (used, total) in bytes; the v2 call where the driver has it (R510 and later).
fn mem_of(l: &Lib, d: Dev) -> Option<(u64, u64)> {
    if let Some(f) = l.mem_v2 {
        let mut m = MemV2 { version: MEM_V2_VERSION, ..Default::default() };
        if unsafe { f(d, &mut m) } == 0 && m.total > 0 {
            return Some((m.used, m.total));
        }
    }
    triple_of(l.mem, d).map(|m| (m.used, m.total))
}

fn bus_of(l: &Lib, d: Dev) -> Option<u32> {
    let f = l.pci?;
    let mut p = PciInfo { bus_id_legacy: [0; 16], domain: 0, bus: 0, device: 0, pci_device_id: 0, pci_subsystem_id: 0, bus_id: [0; 32] };
    (unsafe { f(d, &mut p) } == 0).then_some(p.bus)
}

fn devices(l: &Lib) -> Vec<Dev> {
    let mut n = 0u32;
    if unsafe { (l.count)(&mut n) } != 0 {
        return vec![];
    }
    (0..n)
        .filter_map(|i| {
            let mut d: Dev = std::ptr::null_mut();
            (unsafe { (l.handle)(i, &mut d) } == 0).then_some(d)
        })
        .collect()
}

/// The slot's limit when it is below the card's own maximum generation.
fn slot_gen(card: Option<u32>, both: Option<u32>) -> Option<u32> {
    match (card, both) {
        (Some(c), Some(b)) if b > 0 && b < c => Some(b),
        _ => None,
    }
}

fn pcie(gen_: Option<u32>, width: Option<u32>) -> String {
    match (gen_, width) {
        (Some(g), Some(w)) if g > 0 => format!("PCIe {} x{w}", match g {
            1 => "1.1".to_string(),
            g => format!("{g}.0"),
        }),
        _ => String::new(),
    }
}

/// Fixed facts about one NVIDIA GPU.
#[derive(Serialize, Clone, Debug, Default)]
pub struct NvGpu {
    pub index: usize,
    /// identical cards numbered " #1", " #2" … by PCI bus
    pub name: String,
    /// PCI bus number, to pair the card with DXGI and Windows' device list
    #[serde(skip)]
    pub bus: Option<u32>,
    pub driver: String,
    pub vbios: String,
    pub cores: Option<u32>,
    pub mem_total: u64,
    /// BAR1 aperture; much larger than 256 MB means Resizable BAR is on
    pub bar1_total: u64,
    pub pcie_now: String,
    /// what the card supports
    pub pcie_max: String,
    /// the generation the slot allows, only when lower than the card's: a slot set to Gen 4 in the BIOS
    /// (as with a PCIe 4.0 riser cable), or a board / processor that stops there. 13900KS test PC:
    /// RTX 5070 (5.0) on a Lian Li SUP01's PCIe 4.0 riser, nvidia-smi "Device Max 5, Host Max 4".
    pub pcie_slot_gen: Option<u32>,
    /// memory bus width in bits
    pub mem_bus: Option<u32>,
    /// PCIe replays since the card was last reset (start of Windows, driver install): packets the card
    /// had to send again because they arrived corrupt, nvidia-smi's "Replays Since Reset". A clean
    /// link stays at 0, and it counts whether or not the board reports PCIe errors to Windows.
    /// 13900KS test PC (2026-12-17): 0 after two days on the PCIe 4.0 riser at Gen 4, as nvidia-smi
    pub pcie_replays: Option<u32>,
    pub clock_gpu_max: Option<u32>,
    pub clock_mem_max: Option<u32>,
    /// MHz the memory runs above the card's own maximum memory clock: an offset a tuning program
    /// set, which neither NVML (`nvmlDeviceGetClockOffsets` 0, the VF-offset calls NOT_SUPPORTED)
    /// nor NVAPI's P-state table reports. The maximum excludes offsets, and the memory clock is fixed
    /// per P-state, so a running clock above it has nothing else to come from; idle cards (P8) run
    /// far below it and show nothing. 13900KS test PC (2026-12-17): the RTX 5070 at 14201 MHz in P0
    /// against its 14001 MHz maximum = +200 MHz, the memory offset in MSI Afterburner's profile.
    pub mem_oc: Option<u32>,
    /// watts
    pub power_limit: Option<f64>,
    pub power_default: Option<f64>,
    pub power_min: Option<f64>,
    pub power_max: Option<f64>,
    /// the fan speed in % when a fan is under manual control instead of the card's own temperature
    /// control. A tuning program with a custom fan curve keeps the fans in that mode and sets the
    /// speed itself; when it ends or crashes, the last speed stays until the next restart. 13900KS
    /// test PC (2026-12-17): MSI Afterburner's software fan curve (`SwAutoFanControl=1`), Afterburner
    /// crashed the day before, both fans of the RTX 5070 stood at 49 % (1378 RPM) at 37 °C idle.
    pub fan_manual: Option<u32>,
    /// Whether the card sat idle when it was read: Some(true) = next to no load, no program that only
    /// computes and still in P0, where only a setting such as "prefer maximum performance" keeps it;
    /// Some(false) = load or such a program; None = NVML couldn't tell. The PCIe note (main.ts `pcieNote`) blames that
    /// setting for a fast idle link only on Some(true). 9700X workstation (2026-12-23), three RTX 5060 Ti
    /// with the setting on: #1 / #2 with llama-server loaded idle in P8 at PCIe 1.1, #3 with two programs
    /// on it stays in P1 at 2610 MHz and PCIe 4.0 at 0 % load, and the note blamed the setting.
    pub idle: Option<bool>,
}

/// The speed of the fastest fan under manual control, None when every fan follows the card's own
/// control (or the driver can't say).
fn fan_manual(l: &Lib, d: Dev) -> Option<u32> {
    let (count, policy) = (l.fans?, l.fan_policy?);
    let mut n = 0u32;
    if unsafe { count(d, &mut n) } != 0 {
        return None;
    }
    (0..n.min(8))
        .filter(|&i| {
            let mut p = 0u32;
            let ok = unsafe { policy(d, i, &mut p) } == 0;
            ok && p == FAN_POLICY_MANUAL
        })
        .filter_map(|i| {
            let mut s = 0u32;
            let f = l.fan_speed?;
            (unsafe { f(d, i, &mut s) } == 0).then_some(s)
        })
        .max()
}

/// One live reading.
#[derive(Serialize, Clone, Debug, Default)]
pub struct NvLive {
    pub index: usize,
    /// numbered like `NvGpu::name`
    pub name: String,
    #[serde(skip)]
    pub bus: Option<u32>,
    pub temp: Option<u32>,
    /// °C left before the card's highest operating temperature (`margin_of`)
    pub margin: Option<i32>,
    pub fan: Option<u32>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub clock_gpu: Option<u32>,
    pub clock_mem: Option<u32>,
    pub util_gpu: Option<u32>,
    pub util_mem: Option<u32>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub pcie_now: String,
    /// video engine clock (NVENC / NVDEC)
    pub clock_video: Option<u32>,
    /// video encoder / decoder load in percent
    pub encoder: Option<u32>,
    pub decoder: Option<u32>,
    /// RPM of each fan (0 while a zero-RPM card rests)
    pub fan_rpm: Vec<u32>,
    /// why the clock is held back right now (power, heat, idle …)
    pub limits: Vec<String>,
}

#[allow(dead_code)]
pub fn available() -> bool {
    with_lib(|_| ()).is_some()
}

pub fn gpus() -> Vec<NvGpu> {
    with_lib(gpus_of).unwrap_or_default()
}

/// Each card's `NvGpu::fan_manual` read now, by NVML index: a few calls, for `hw::refresh_fans`.
pub fn fans_now() -> Vec<(usize, Option<u32>)> {
    with_lib(|l| devices(l).into_iter().enumerate().map(|(i, d)| (i, fan_manual(l, d))).collect()).unwrap_or_default()
}

fn gpus_of(l: &Lib) -> Vec<NvGpu> {
    let driver = l
        .driver
        .map(|f| {
            let mut b = [0 as c_char; 96];
            if unsafe { f(b.as_mut_ptr(), b.len() as u32) } == 0 {
                let v: Vec<u8> = b.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
                String::from_utf8_lossy(&v).to_string()
            } else {
                String::new()
            }
        })
        .unwrap_or_default();
    let mut v = devices(l)
        .into_iter()
        .enumerate()
        .map(|(i, d)| {
            let (mut pmin, mut pmax) = (0u32, 0u32);
            let range = l.limit_range.map(|f| unsafe { f(d, &mut pmin, &mut pmax) } == 0).unwrap_or(false);
            let name = str_of(l.name, d);
            // the chip's capability, capped where the board connects fewer lanes (RTX 5060 Ti: x16 → x8)
            let lanes = crate::pcie::board_lanes(&name, None);
            let width_max = u32_of(l.pcie_width_max, d).map(|w| lanes.map_or(w, |n| w.min(n)));
            NvGpu {
                index: i,
                name,
                bus: bus_of(l, d),
                driver: driver.clone(),
                vbios: str_of(l.vbios, d),
                cores: u32_of(l.cores, d).filter(|c| *c > 0),
                mem_total: triple_of(l.mem, d).map(|m| m.total).unwrap_or(0),
                bar1_total: triple_of(l.bar1, d).map(|m| m.total).unwrap_or(0),
                pcie_now: pcie(u32_of(l.pcie_gen, d), u32_of(l.pcie_width, d)),
                pcie_max: pcie(u32_of(l.pcie_gen_max, d), width_max),
                pcie_slot_gen: slot_gen(u32_of(l.pcie_gen_max, d), u32_of(l.pcie_gen_host, d)),
                mem_bus: u32_of(l.mem_bus, d).filter(|b| *b > 0),
                pcie_replays: u32_of(l.replays, d),
                clock_gpu_max: clock_of(l.clock_max, d, 0),
                clock_mem_max: clock_of(l.clock_max, d, 2),
                mem_oc: mem_oc(clock_of(l.clock, d, 2), clock_of(l.clock_max, d, 2)),
                power_limit: u32_of(l.limit, d).map(|v| v as f64 / 1000.0),
                power_default: u32_of(l.limit_default, d).map(|v| v as f64 / 1000.0),
                power_min: range.then_some(pmin as f64 / 1000.0),
                power_max: range.then_some(pmax as f64 / 1000.0),
                fan_manual: fan_manual(l, d),
                idle: idle_of(l, d),
            }
        })
        .collect::<Vec<_>>();
    // identical cards get " #1", " #2" … by PCI bus, the same way `hw::gpus` numbers DXGI's names
    let names = crate::hw::number_twins(&v.iter().map(|g| (g.name.clone(), g.bus)).collect::<Vec<_>>());
    for (g, n) in v.iter_mut().zip(names) {
        g.name = n;
    }
    v
}

fn reasons(bits: u64) -> Vec<String> {
    let mut v = vec![];
    for (b, t) in [
        (0x4u64, tk!("功耗墙")),
        (0x8, tk!("硬件降频")),
        (0x20, tk!("温度墙")),
        (0x40, tk!("过热保护")),
        (0x80, tk!("电源制动")),
        (0x100, tk!("显示时钟设置")),
        // nvidia-smi's "Board Limit" and "Reliability"; 0x400 is the only bit an RTX 5070 reports when
        // it sits at its top clock (GPU-Z: "VRel", the highest voltage NVIDIA allows for the chip's
        // life; checked against nvidia-smi 621.47 on the 13900KS, 2026-12-17)
        (0x200, tk!("板卡限制")),
        (0x400, tk!("电压上限")),
    ] {
        if bits & b != 0 {
            v.push(crate::i18n::t(t));
        }
    }
    // a reason newer drivers add: say there is one instead of "not limited" (0x2 application clocks,
    // deprecated, and 0x10 SLI sync boost are left out)
    let other = bits & !0x7FF;
    if other != 0 {
        v.push(tr!("其他原因（{bits}）", bits = format!("0x{other:X}")));
    }
    if v.is_empty() && bits & 0x1 != 0 {
        v.push(tr!("空闲"));
    }
    v
}

pub fn live() -> Vec<NvLive> {
    with_lib(live_of).unwrap_or_default()
}

fn live_of(l: &Lib) -> Vec<NvLive> {
    let mut v = devices(l)
        .into_iter()
        .enumerate()
        .map(|(i, d)| {
            let util = l.util.and_then(|f| {
                let mut u = Util::default();
                (unsafe { f(d, &mut u) } == 0).then_some(u)
            });
            let mem = mem_of(l, d);
            let mut bits = 0u64;
            let have_bits = l.reasons.map(|f| unsafe { f(d, &mut bits) } == 0).unwrap_or(false);
            NvLive {
                index: i,
                name: str_of(l.name, d),
                bus: bus_of(l, d),
                temp: clock_of(l.temp, d, 0),
                margin: margin_of(l, d),
                fan: u32_of(l.fan, d),
                power: u32_of(l.power, d).map(|v| v as f64 / 1000.0),
                power_limit: u32_of(l.limit, d).map(|v| v as f64 / 1000.0),
                clock_gpu: clock_of(l.clock, d, 0),
                clock_mem: clock_of(l.clock, d, 2),
                util_gpu: util.as_ref().map(|u| u.gpu),
                util_mem: util.as_ref().map(|u| u.memory),
                mem_used: mem.map(|m| m.0),
                mem_total: mem.map(|m| m.1),
                pcie_now: pcie(u32_of(l.pcie_gen, d), u32_of(l.pcie_width, d)),
                clock_video: clock_of(l.clock, d, 3),
                encoder: codec(l.encoder, d),
                decoder: codec(l.decoder, d),
                fan_rpm: fan_rpm(l, d),
                limits: if have_bits { reasons(bits) } else { vec![] },
            }
        })
        .collect::<Vec<_>>();
    // identical cards get " #1", " #2" … by PCI bus, the same way `hw::gpus` numbers DXGI's names
    let names = crate::hw::number_twins(&v.iter().map(|g| (g.name.clone(), g.bus)).collect::<Vec<_>>());
    for (g, n) in v.iter_mut().zip(names) {
        g.name = n;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 9700X workstation's three RTX 5060 Ti (2026-12-23, nvidia-smi): #1 / #2 with llama-server
    /// loaded (P8, 0 %), #3 with two programs (P1, 0 %); a card with no program in P0 is the setting's.
    /// So is the 13900KS's RTX 5070, which drives the display: P0, 0-1 %, 27 windows in both lists.
    #[test]
    fn idle_needs_no_load_no_program_and_p0() {
        let windows: Vec<u32> = (1..=27).map(|n| n * 4).collect();
        assert_eq!(idle_from(Some(1), Some(only_compute(&windows, &windows)), Some(0)), Some(true));
        // a program that only computes beside them
        assert_eq!(idle_from(Some(1), Some(only_compute(&[windows.clone(), vec![999]].concat(), &windows)), Some(0)), Some(false));
        assert_eq!(std::mem::size_of::<ProcessInfo>(), 24);
        assert_eq!(idle_from(Some(0), Some(1), Some(8)), Some(false));
        assert_eq!(idle_from(Some(0), Some(3), Some(1)), Some(false));
        assert_eq!(idle_from(Some(12), Some(0), Some(0)), Some(false));
        assert_eq!(idle_from(Some(0), Some(0), Some(0)), Some(true));
        // P2 with nothing on it, or something NVML didn't answer: can't tell
        assert_eq!(idle_from(Some(0), Some(0), Some(2)), None);
        assert_eq!(idle_from(Some(0), None, Some(0)), None);
        assert_eq!(idle_from(None, Some(0), Some(0)), None);
    }

    #[test]
    fn prefer_maximum_performance_judged_by_the_card() {
        let card = |load, mhz, watts, pstate, idle| Rest { load: Some(load), mhz: Some(mhz), watts: Some(watts), pstate: Some(pstate), idle };
        // 13900KS: drives the display, idle in P0
        let held = card(0, 2572, 38.8, 0, Some(true));
        assert_eq!(stays_fast(&[held]), (Some(true), Some((0, 2572, 38.8))));
        // 7800X3D: the monitor is on the board, nothing uses the card
        let resting = card(0, 210, 4.08, 8, None);
        assert_eq!(stays_fast(&[resting]), (Some(false), Some((0, 210, 4.08))));
        // 9700X workstation: two cards rest, a third is in P1 with programs on it
        let busy = card(0, 2600, 40.0, 1, Some(false));
        assert_eq!(stays_fast(&[busy, resting, resting]).0, Some(false));
        // one card held outweighs one that rests, whatever their order
        assert_eq!(stays_fast(&[resting, held]), (Some(true), Some((0, 2572, 38.8))));
        // a game running, P2 with nothing on it, an unknown state (32), nothing read, no card
        for c in [card(97, 2850, 248.0, 0, Some(false)), card(0, 2500, 30.0, 2, None), card(0, 210, 4.0, 32, None), Rest::default()] {
            assert_eq!(stays_fast(&[c]), (None, None), "{c:?}");
        }
        assert_eq!(stays_fast(&[]), (None, None));
        // the state without the numbers still counts
        assert_eq!(stays_fast(&[Rest { watts: None, ..resting }]), (Some(false), None));
    }

    /// The 9950X crash's two files: 616.56's copy mapped, 621.47's loader in System32.
    #[test]
    fn stale_driver_copy() {
        assert!(is_driver_copy(r"C:\Windows\System32\DriverStore\FileRepository\nv_dispi.inf_amd64_a3944b54ff18b284\nvml.dll"));
        assert!(!is_driver_copy(r"C:\WINDOWS\SYSTEM32\nvml.dll"));
        assert!(!is_driver_copy(r"C:\Windows\System32\DriverStore\FileRepository\nv_dispi.inf_amd64_a3944b54ff18b284\nvml_loader.dll"));
        let now = driver_dir(r"C:\WINDOWS\System32\DriverStore\FileRepository\nv_dispi.inf_amd64_da51e5796702c926\nvldumdx.dll").unwrap();
        assert_eq!(now, r"c:\windows\system32\driverstore\filerepository\nv_dispi.inf_amd64_da51e5796702c926");
        assert_eq!(driver_dir("nvldumdx.dll"), None);
        assert_eq!(driver_dir(r"C:\Windows\System32\nvldumdx.dll"), None);
        let dirs = [now];
        assert!(in_dirs(r"C:\WINDOWS\system32\DriverStore\FileRepository\nv_dispi.inf_amd64_da51e5796702c926\nvml.dll", &dirs));
        assert!(!in_dirs(r"C:\Windows\System32\DriverStore\FileRepository\nv_dispi.inf_amd64_a3944b54ff18b284\nvml.dll", &dirs));
        assert!(is_stale("8.17.16.1656", "8.17.16.2147"));
        assert!(!is_stale("8.17.16.2147", "8.17.16.2147"));
        // the old DriverStore folder deleted, or the driver gone
        assert!(is_stale("", "8.17.16.2147") && is_stale("8.17.16.1656", ""));
        assert_eq!((nv_name("8.17.16.1656"), nv_name("8.17.16.2147"), nv_name("")), ("616.56".into(), "621.47".into(), "?".into()));
    }

    /// A swap started by NVIDIA App, NVIDIA's installer or Windows Update.
    #[test]
    fn driver_changed_by_someone_else() {
        use outside_swap::{Look, is_nvidia, judge};
        // 616.56 loaded, 621.47 installed over it
        assert_eq!(judge("32.0.16.1656", "32.0.16.2147", false), Look::Replaced);
        assert_eq!(judge("32.0.16.1656", "32.0.16.1656", true), Look::Replaced);
        assert_eq!(judge("", "32.0.16.2147", true), Look::Replaced);
        // the card was only switched off and on
        assert_eq!(judge("32.0.16.1656", "32.0.16.1656", false), Look::Same);
        assert_eq!(judge("", "32.0.16.2147", false), Look::Same);
        // a clean install removed the old driver and hasn't put the new one in yet
        assert_eq!(judge("32.0.16.1656", "", true), Look::Wait);
        assert!(is_nvidia(r"\\?\PCI#VEN_10DE&DEV_2C05&SUBSYS_8A8A1043&REV_A1#4&1&0&0008#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}"));
        assert!(!is_nvidia(r"\\?\PCI#VEN_1002&DEV_7550&SUBSYS_1#4&1&0&0008#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}"));
        // nothing came or went in the test: calls go through
        assert!(outside_swap::may_call());
        // the event as Windows lays it out: another maker's card changes nothing, NVIDIA's stops the calls
        use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL as GONE, CM_NOTIFY_ACTION_DEVICEQUERYREMOVE as ASKED};
        let nv = r"\\?\PCI#VEN_10DE&DEV_2F04&SUBSYS_1&REV_A1#4&1&0&0008#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}";
        outside_swap::pretend_event(&nv.replace("10DE", "1002"), GONE);
        outside_swap::pretend_event(nv, ASKED);
        assert!(outside_swap::may_call());
        outside_swap::pretend_event(nv, GONE);
        assert!(!outside_swap::may_call());
        outside_swap::forget();
        assert!(outside_swap::may_call());
    }

    /// Read-only, on a PC with an NVIDIA card: the calls stop when the card leaves, go on when it is
    /// back with the same driver, and stay off, without a crash, once the driver is another one (only
    /// pretended: nothing is installed or restarted).
    /// `cargo test --lib live_outside_swap -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_outside_swap() {
        let read = || (live().len(), crate::nvapi::power_mode().is_some());
        let first = read();
        println!("driver {:?}: NVML cards, NVAPI = {first:?}", adapter_drivers().1);
        assert!(first.0 > 0 && first.1, "needs an NVIDIA card");
        outside_swap::pretend_changed(1_000, None);
        assert_eq!(read(), (0, false), "just changed");
        outside_swap::pretend_changed(31_000, None);
        assert_eq!(read(), first, "back with the same driver");
        assert!(!needs_reopen());
        outside_swap::pretend_changed(31_000, Some("32.0.16.1656"));
        assert_eq!(read(), (0, false), "another driver");
        assert!(needs_reopen());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert_eq!(read(), (0, false), "stays off");
        assert!(needs_reopen());
    }

    /// Read-only: which driver copy NVML mapped here and whether `load` would take it again
    /// (without a driver swap it must: same version as System32's).
    #[test]
    #[ignore]
    fn live_nvml_stale_copy() {
        assert!(available(), "nvml");
        let mapped = mapped_driver_copy();
        println!("mapped: {mapped:?}");
        println!("System32: {}", crate::util::version_string(&format!(r"{}\System32\nvml.dll", crate::util::windir()), "FileVersion"));
        println!("copy: {}", mapped.as_deref().map(|p| crate::util::version_string(p, "FileVersion")).unwrap_or_default());
        println!("adapters: {:?}", adapter_drivers());
        assert!(mapped.is_some() && stale_copy().is_none());
    }

    /// Pretends a driver swap left an older copy behind: RIGWISE_OLD_NVML names an older nvml.dll
    /// in any folder with \DriverStore\ in its path. It is mapped without running any of its code
    /// (DONT_RESOLVE_DLL_REFERENCES), and `load` must refuse NVML before calling into anything. Run
    /// it alone (--exact): another test in the same process may have mapped the real copy first.
    #[test]
    #[ignore]
    fn live_nvml_refuses_old_copy() {
        use windows::Win32::System::LibraryLoader::DONT_RESOLVE_DLL_REFERENCES;
        let p = std::env::var("RIGWISE_OLD_NVML").expect("RIGWISE_OLD_NVML");
        let m = unsafe { LoadLibraryExW(&HSTRING::from(p.as_str()), None, DONT_RESOLVE_DLL_REFERENCES) }.expect("map");
        let s = stale_copy();
        println!("stale: {s:?}");
        assert!(s.is_some());
        assert!(!available(), "load must refuse the old copy");
        let _ = unsafe { FreeLibrary(m) };
    }

    #[test]
    fn memory_overclock_from_clocks() {
        // the 13900KS's RTX 5070 in P0 with Afterburner's +200 MHz
        assert_eq!(mem_oc(Some(14201), Some(14001)), Some(200));
        // no offset, rounding, idle (P8), nothing read
        assert_eq!(mem_oc(Some(14001), Some(14001)), None);
        assert_eq!(mem_oc(Some(14011), Some(14001)), None);
        assert_eq!(mem_oc(Some(405), Some(14001)), None);
        assert_eq!(mem_oc(None, Some(14001)), None);
        assert_eq!(mem_oc(Some(14201), Some(0)), None);
    }

    #[test]
    fn memory_v2_struct_version() {
        // nvml.h: sizeof(nvmlMemory_v2_t) = 40 on 64-bit, so nvmlMemory_v2 = 0x02000028
        assert_eq!(MEM_V2_VERSION, 0x0200_0028);
        // sizeof(nvmlMarginTemperature_v1_t) = 8
        assert_eq!(MARGIN_V1_VERSION, 0x0100_0008);
        // nvmlFanSpeedInfo_v1 = NVML_STRUCT_VERSION(FanSpeedInfo, 1), three unsigned ints
        assert_eq!(FAN_SPEED_V1, 0x0100_000C);
    }

    /// Read-only: each card's link and `idle` (what the PCIe note goes by) next to nvidia-smi's P-state,
    /// load, link and compute programs (its own list marks the windows of a display's card C+G).
    /// cargo test --lib live_nvml_idle -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvml_idle() {
        for g in gpus() {
            println!("{} bus {:?}: {} (max {}), idle {:?}", g.name, g.bus, g.pcie_now, g.pcie_max, g.idle);
        }
        let rest = at_rest();
        println!("{rest:?}\nstays fast: {:?}; global power mode {:?}", stays_fast(&rest), crate::nvapi::power_mode().map(|m| (m.value, m.user_set)));
        let q = |args: &[&str]| std::process::Command::new("nvidia-smi").args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        print!("{}", q(&["--query-gpu=pci.bus_id,pstate,utilization.gpu,pcie.link.gen.gpucurrent", "--format=csv,noheader"]));
        for l in q(&["--query-compute-apps=gpu_bus_id,pid", "--format=csv,noheader"]).lines() {
            println!("compute: {l}");
        }
    }

    /// Read-only: the thermal margin next to nvidia-smi's "GPU Current T.Limit Temp", five times.
    /// cargo test --lib live_nvml_margin -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvml_margin() {
        for _ in 0..5 {
            let ours: Vec<_> = live().iter().map(|g| (g.name.clone(), g.temp, g.margin)).collect();
            let smi = std::process::Command::new("nvidia-smi").args(["-q", "-d", "TEMPERATURE"]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let line = |k: &str| smi.lines().find(|l| l.contains(k)).map(|l| l.trim().to_string()).unwrap_or_default();
            println!("{ours:?}  |  {}  |  {}", line("GPU Current Temp"), line("GPU Current T.Limit Temp"));
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
    }

    /// Read-only: closes NVML and NVAPI as for a driver install while another thread keeps reading
    /// every 10 ms, then reads again with freshly loaded copies.
    /// cargo test --lib live_driver_swap -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_driver_swap() {
        let first = live();
        assert!(!first.is_empty(), "no NVIDIA card");
        assert!(crate::nvapi::power_mode().is_some());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let (mut got, mut none) = (0, 0);
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    if live().is_empty() { none += 1 } else { got += 1 }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                (got, none)
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let t = std::time::Instant::now();
        let swap = close_for_driver_swap();
        println!("closed after {:?}", t.elapsed());
        let t = std::time::Instant::now();
        assert!(live().is_empty() && gpus().is_empty() && crate::nvapi::power_mode().is_none());
        println!("reads while closed return in {:?}", t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(500));
        drop(swap);
        std::thread::sleep(std::time::Duration::from_millis(300));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        println!("reader (with data, empty): {:?}", reader.join().unwrap());
        let again = live();
        println!("before {:?} °C, after {:?} °C, power mode {:?}", first[0].temp, again.first().and_then(|g| g.temp), crate::nvapi::power_mode().map(|m| m.value));
        assert!(!again.is_empty() && crate::nvapi::power_mode().is_some());
    }

    /// Read-only: what this PC's NVIDIA card reports (compare with nvidia-smi).
    #[test]
    #[ignore]
    fn live_nvml_memory() {
        with_lib(|l| {
            for d in devices(l) {
                println!("v2/v1 (used, total) = {:?} / {:?}", mem_of(l, d), triple_of(l.mem, d).map(|m| (m.used, m.total)));
            }
        })
        .expect("nvml");
    }
}
