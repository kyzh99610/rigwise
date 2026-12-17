//! AMD Device Library eXtra (amdadlx64.dll, which current Radeon drivers put in System32): live
//! sensors for AMD graphics cards and APUs, read-only, no admin needed. Loaded at run time like
//! nvml.rs, so machines without an AMD driver are fine.
//!
//! Past initialisation ADLX has no flat exports: every object is a pointer to a struct whose first
//! field is its vtable (SDK/Include/ISystem.h and IPerformanceMonitoring.h in
//! GPUOpen-LibrariesAndSDKs/ADLX). Only the slots used here are named, by position; AMD only
//! appends to these tables, so the positions hold for every driver that has the interface.
//! Nothing here calls a setter: no tuning, not even the sampling interval.

use serde::Serialize;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::core::{HSTRING, PCSTR};

type Obj = *mut c_void;
type FnRelease = unsafe extern "system" fn(Obj) -> i32;
type FnGet = unsafe extern "system" fn(Obj, *mut Obj) -> i32;
type FnGetFor = unsafe extern "system" fn(Obj, Obj, *mut Obj) -> i32;
type FnIndex = unsafe extern "system" fn(Obj) -> u32;
type FnAt = unsafe extern "system" fn(Obj, u32, *mut Obj) -> i32;
type FnQuery = unsafe extern "system" fn(Obj, *const u16, *mut Obj) -> i32;
type FnStr = unsafe extern "system" fn(Obj, *mut *const c_char) -> i32;
type FnI32 = unsafe extern "system" fn(Obj, *mut i32) -> i32;
type FnF64 = unsafe extern "system" fn(Obj, *mut f64) -> i32;
type FnBool = unsafe extern "system" fn(Obj, *mut u8) -> i32;

const ADLX_OK: i32 = 0;

// vtable slots, counted from 0
/// IADLXInterface (every object but IADLXSystem): Acquire, Release, QueryInterface
const RELEASE: usize = 1;
const QUERY_INTERFACE: usize = 2;
/// IADLXSystem: GetHybridGraphicsType, GetGPUs, QueryInterface, GetDisplaysServices,
/// GetDesktopsServices, GetGPUsChangedHandling, EnableLog, Get3DSettingsServices,
/// GetGPUTuningServices, GetPerformanceMonitoringServices
const SYS_GPUS: usize = 1;
const SYS_PERF: usize = 9;
/// IADLXGPUList: …, Size, Empty, Begin, End, At, Clear, Remove_Back, Add_Back, At_GPUList
const LIST_BEGIN: usize = 5;
const LIST_END: usize = 6;
const LIST_AT_GPU: usize = 11;
/// IADLXGPU: …, VendorId, ASICFamilyType, Type, IsExternal, Name, DriverPath, PNPString,
/// HasDesktops, TotalVRAM
const GPU_TYPE: usize = 5;
const GPU_NAME: usize = 7;
const GPU_PNP: usize = 9;
const GPU_TOTAL_VRAM: usize = 11;
/// IADLXGPU1 (ADLX 1.1+), after IADLXGPU's VRAMType … UniqueId (12–18): PCIBusType, PCIBusLaneWidth,
/// MultiGPUMode, ProductName
const GPU1_BUS_TYPE: usize = 19;
const GPU1_LANE_WIDTH: usize = 20;
/// IADLXPerformanceMonitoringServices: GetCurrentGPUMetrics and GetSupportedGPUMetrics
const PM_CURRENT: usize = 18;
const PM_SUPPORTED: usize = 21;

/// The ten GPU metrics, in vtable order. IADLXGPUMetricsSupport has IsSupported<X> at slot 3 + i,
/// IADLXGPUMetrics the getter at slot 4 + i (slot 3 is TimeStamp).
const METRICS: [(&str, bool); 10] = [
    // (name, value is a double; otherwise an int)
    ("usage", true),
    ("clock", false),
    ("vram_clock", false),
    ("temperature", true),
    ("hotspot", true),
    ("power", true),
    ("board_power", true),
    ("fan_rpm", false),
    ("vram_used", false),
    ("voltage", false),
];
const USAGE: usize = 0;
const CLOCK: usize = 1;
const VRAM_CLOCK: usize = 2;
const TEMP: usize = 3;
const HOTSPOT: usize = 4;
const POWER: usize = 5;
const BOARD_POWER: usize = 6;
const FAN: usize = 7;
const VRAM_USED: usize = 8;
const VOLTAGE: usize = 9;

/// The function in `slot` of the object's vtable.
unsafe fn vfn<T: Copy>(o: Obj, slot: usize) -> T {
    unsafe {
        let vt = *(o as *const *const *const c_void);
        std::mem::transmute_copy(&*vt.add(slot))
    }
}

/// A reference ADLX handed us; released when dropped.
struct Own(Obj);

impl Drop for Own {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { vfn::<FnRelease>(self.0, RELEASE)(self.0) };
        }
    }
}

unsafe fn get(o: Obj, slot: usize) -> Option<Own> {
    let mut out: Obj = null_mut();
    let r = unsafe { vfn::<FnGet>(o, slot)(o, &mut out) };
    let own = Own(out);
    (r == ADLX_OK && !own.0.is_null()).then_some(own)
}

unsafe fn get_for(o: Obj, slot: usize, gpu: Obj) -> Option<Own> {
    let mut out: Obj = null_mut();
    let r = unsafe { vfn::<FnGetFor>(o, slot)(o, gpu, &mut out) };
    let own = Own(out);
    (r == ADLX_OK && !own.0.is_null()).then_some(own)
}

unsafe fn int_of(o: Obj, slot: usize) -> Option<i32> {
    let mut v = 0i32;
    (unsafe { vfn::<FnI32>(o, slot)(o, &mut v) } == ADLX_OK).then_some(v)
}

unsafe fn str_of(o: Obj, slot: usize) -> String {
    let mut p: *const c_char = null();
    if unsafe { vfn::<FnStr>(o, slot)(o, &mut p) } != ADLX_OK || p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().trim().to_string()
}

/// One metric from an IADLXGPUMetrics; None if unreadable or not a sane value.
unsafe fn metric(m: Obj, i: usize) -> Option<f64> {
    let slot = 4 + i;
    let v = if METRICS[i].1 {
        let mut d = 0f64;
        (unsafe { vfn::<FnF64>(m, slot)(m, &mut d) } == ADLX_OK).then_some(d)?
    } else {
        let mut d = 0i32;
        (unsafe { vfn::<FnI32>(m, slot)(m, &mut d) } == ADLX_OK).then_some(d as f64)?
    };
    (v.is_finite() && v >= 0.0).then_some(v)
}

struct Card {
    gpu: Own,
    name: String,
    integrated: bool,
    /// bytes; for an APU the memory the firmware sets aside for it
    vram: u64,
    has: [bool; 10],
    /// PnP instance id
    pnp: String,
    /// PCIe generation and lanes of the slot link
    bus: Option<(u32, u32)>,
}

struct State {
    perf: Own,
    cards: Vec<Card>,
}

// The raw pointers are only used while holding the mutex.
unsafe impl Send for State {}

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = format!("{name}\0");
    let f = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr())) }?;
    Some(unsafe { std::mem::transmute_copy(&f) })
}

fn load() -> Option<Mutex<State>> {
    let lib = unsafe { LoadLibraryExW(&HSTRING::from("amdadlx64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
    unsafe {
        let query: unsafe extern "C" fn(*mut u64) -> i32 = sym(lib, "ADLXQueryFullVersion")?;
        let init: unsafe extern "C" fn(u64, *mut Obj) -> i32 = sym(lib, "ADLXInitialize")?;
        let mut ver = 0u64;
        if query(&mut ver) != ADLX_OK {
            return None;
        }
        // ask for the version the driver has: every slot used here exists in all of them.
        // The system object belongs to ADLX and lives until the process ends.
        let mut sys: Obj = null_mut();
        if init(ver, &mut sys) != ADLX_OK || sys.is_null() {
            return None;
        }
        let perf = get(sys, SYS_PERF)?;
        let list = get(sys, SYS_GPUS)?;
        let (begin, end) = (vfn::<FnIndex>(list.0, LIST_BEGIN)(list.0), vfn::<FnIndex>(list.0, LIST_END)(list.0));
        let mut cards = vec![];
        for i in begin..end.min(begin + 16) {
            let mut g: Obj = null_mut();
            let r = vfn::<FnAt>(list.0, LIST_AT_GPU)(list.0, i, &mut g);
            let gpu = Own(g);
            if r != ADLX_OK || gpu.0.is_null() {
                continue;
            }
            let mut has = [false; 10];
            if let Some(sup) = get_for(perf.0, PM_SUPPORTED, gpu.0) {
                for (k, h) in has.iter_mut().enumerate() {
                    let mut b = 0u8;
                    *h = vfn::<FnBool>(sup.0, 3 + k)(sup.0, &mut b) == ADLX_OK && b != 0;
                }
            }
            cards.push(Card {
                name: str_of(gpu.0, GPU_NAME),
                integrated: int_of(gpu.0, GPU_TYPE) == Some(1),
                vram: int_of(gpu.0, GPU_TOTAL_VRAM).filter(|v| *v > 0).map(|mb| mb as u64 * 1048576).unwrap_or(0),
                has,
                pnp: str_of(gpu.0, GPU_PNP),
                bus: bus_of(gpu.0),
                gpu,
            });
        }
        (!cards.is_empty()).then(|| Mutex::new(State { perf, cards }))
    }
}

/// PCIe generation and lane count of the card's link to the slot, from IADLXGPU1. On a card with
/// its own PCIe switch this is the switch's upstream link (an RX 9070 XT in an 8700G: PCIe 4.0 x8,
/// where Windows only knows the GPU-to-switch link, 5.0 x16). It stayed at 4.0 while the card idled,
/// so it is the trained link, not a power-saving state. None for an APU (bus type PCI, 0 lanes) and
/// on drivers without IADLXGPU1.
unsafe fn bus_of(gpu: Obj) -> Option<(u32, u32)> {
    let iid: Vec<u16> = "IADLXGPU1\0".encode_utf16().collect();
    let mut g1: Obj = null_mut();
    let r = unsafe { vfn::<FnQuery>(gpu, QUERY_INTERFACE)(gpu, iid.as_ptr(), &mut g1) };
    let g1 = Own(g1);
    if r != ADLX_OK || g1.0.is_null() {
        return None;
    }
    // ADLX_PCI_BUS_TYPE: 0 undefined, 1 PCI, 2 AGP, 3 PCIE, 4 PCIE_2_0 … 7 PCIE_5_0
    let generation = match unsafe { int_of(g1.0, GPU1_BUS_TYPE) }? {
        t @ 3..=7 => (t - 2) as u32,
        _ => return None,
    };
    let width = unsafe { int_of(g1.0, GPU1_LANE_WIDTH) }?;
    (width > 0).then_some((generation, width as u32))
}

static STATE: OnceLock<Option<Mutex<State>>> = OnceLock::new();

fn state() -> Option<&'static Mutex<State>> {
    STATE.get_or_init(load).as_ref()
}

/// One live reading of an AMD GPU. Each card reports only some of these.
#[derive(Serialize, Clone, Debug, Default)]
pub struct AmdLive {
    pub index: usize,
    pub name: String,
    pub integrated: bool,
    /// percent
    pub util: Option<f64>,
    /// °C: edge temperature and the hottest spot on the die
    pub temp: Option<f64>,
    pub hotspot: Option<f64>,
    /// MHz
    pub clock_gpu: Option<u32>,
    pub clock_mem: Option<u32>,
    /// watts: the GPU chip, and the whole card (newer discrete cards)
    pub power: Option<f64>,
    pub board_power: Option<f64>,
    pub fan_rpm: Option<u32>,
    /// millivolts
    pub voltage: Option<u32>,
    /// bytes
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
}

#[allow(dead_code)]
pub fn available() -> bool {
    state().is_some()
}

/// Each card with the metrics its driver says it can report (for the live test).
#[allow(dead_code)]
pub fn support() -> Vec<(String, Vec<&'static str>)> {
    let Some(Ok(s)) = state().map(|m| m.lock()) else { return vec![] };
    s.cards.iter().map(|c| (c.name.clone(), METRICS.iter().zip(c.has).filter(|(_, h)| *h).map(|(m, _)| m.0).collect())).collect()
}

/// The slot link (generation, lanes) of the AMD card with this PnP instance id.
pub fn bus_link(pnp: &str) -> Option<(u32, u32)> {
    let s = state()?.lock().ok()?;
    s.cards.iter().find(|c| c.pnp.eq_ignore_ascii_case(pnp)).and_then(|c| c.bus)
}

pub fn live() -> Vec<AmdLive> {
    let Some(Ok(s)) = state().map(|m| m.lock()) else { return vec![] };
    s.cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut v = AmdLive {
                index: i,
                name: c.name.clone(),
                integrated: c.integrated,
                mem_total: (c.vram > 0).then_some(c.vram),
                ..Default::default()
            };
            // a card that is asleep (ADLX_GPU_INACTIVE) gives no metrics: leave it all None
            if let Some(m) = unsafe { get_for(s.perf.0, PM_CURRENT, c.gpu.0) } {
                let rd = |k: usize| if c.has[k] { unsafe { metric(m.0, k) } } else { None };
                v.util = rd(USAGE).map(|x| x.min(100.0));
                v.clock_gpu = rd(CLOCK).map(|x| x as u32);
                v.clock_mem = rd(VRAM_CLOCK).map(|x| x as u32);
                v.temp = rd(TEMP).filter(|t| *t < 200.0);
                v.hotspot = rd(HOTSPOT).filter(|t| *t < 200.0);
                v.power = rd(POWER);
                v.board_power = rd(BOARD_POWER);
                v.fan_rpm = rd(FAN).map(|x| x as u32);
                // On an APU this is not the graphics voltage: on the 8700G it jumped between
                // 0.87 and 1.31 V at idle while HWiNFO's GPU core voltage stayed at 0.80 V
                v.voltage = if c.integrated { None } else { rd(VOLTAGE).map(|x| x as u32) };
                v.mem_used = rd(VRAM_USED).map(|mb| mb as u64 * 1048576);
            }
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn live_adlx() {
        let t0 = std::time::Instant::now();
        println!("available {} (init {} ms)", super::available(), t0.elapsed().as_millis());
        for (name, has) in super::support() {
            println!("{name}: {}", has.join(", "));
        }
        if let Some(Ok(s)) = super::state().map(|m| m.lock()) {
            for c in &s.cards {
                println!("{} pnp {} bus {:?}", c.name, c.pnp, c.bus);
            }
        }
        // RIGWISE_ADLX_READS (default 3) reads a second apart; with more than 3, one short line per
        // read with the RAPL package power beside it (elevated with PawnIO), so an APU's GPUPower
        // can be told from the whole chip's
        let reads: usize = std::env::var("RIGWISE_ADLX_READS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let mut cpu = (reads > 3).then(|| crate::msr::CpuMon::new().ok()).flatten();
        if let Some(c) = cpu.as_mut() {
            let _ = c.sample();
        }
        for i in 0..reads {
            let t = std::time::Instant::now();
            let v = super::live();
            if reads > 3 {
                let rapl = cpu.as_mut().and_then(|c| c.sample().package_power);
                let gpus: Vec<String> = v.iter().map(|g| format!("{}: power {:?} board {:?} util {:?} clock {:?}", g.name, g.power, g.board_power, g.util, g.clock_gpu)).collect();
                println!("{i:>3} RAPL {rapl:.1?} | {}", gpus.join(" | "));
            } else {
                println!("--- read in {} ms", t.elapsed().as_millis());
                for g in v {
                    println!("{g:?}");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
        crate::ring0::clean_exit();
    }
}
