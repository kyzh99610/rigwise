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

fn load() -> Option<Lib> {
    // current drivers put nvml.dll in System32; old ones (before ~2019) only in NVSMI
    let lib = unsafe { LoadLibraryExW(&HSTRING::from("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .or_else(|e| {
            let p = format!(r"{}\NVIDIA Corporation\NVSMI\nvml.dll", program_files().ok_or(e)?);
            unsafe { LoadLibraryExW(&HSTRING::from(p), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
        })
        .ok()?;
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
    if !try_read(&STATE)?.tried {
        let mut g = try_write(&STATE)?;
        if !g.tried {
            g.lib = load();
            g.tried = true;
        }
    }
    try_read(&STATE)?.lib.as_ref().map(f)
}

/// Keeps NVIDIA's libraries (nvml.dll, nvapi64.dll) shut while its driver is replaced. The
/// installer swaps the driver under the loaded copies, and a call into them at that moment ended
/// RigWise: BD790i with an RTX 4080, 616.56 → 621.47 (2026-12-18), access violation in the old
/// nvml.dll 2.5 minutes into the install, from the background monitor's once-a-second read (the
/// installer finished on its own). Taking it waits for calls in progress, then shuts both
/// libraries down; while it is held every read returns nothing at once. NVAPI is unloaded and the
/// first read after the swap loads the new driver's copy. NVML is not: System32's nvml.dll is
/// NVIDIA's loader (the driver's nvml_loader.dll), which loads the running driver's nvml.dll from
/// the DriverStore on its first init, and neither leaves the process after nvmlShutdown and
/// FreeLibrary, so after the swap NVML initializes the old driver's copy again. That copy works
/// against the new driver: 616.56's nvml.dll under 621.47, init 0 and one device (Ryzen 9 9950X /
/// RTX 5070 Ti, 2026-12-19, where the old copy was still loaded when RigWise crashed 16 s after the
/// install, cause not found: see crashlog.rs).
pub struct DriverSwap {
    _nvml: RwLockWriteGuard<'static, State>,
    _nvapi: crate::nvapi::Closed,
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
