//! AMD Device Library eXtra (amdadlx64.dll, which current Radeon drivers put in System32): live
//! sensors for AMD graphics cards and APUs, and each display's FreeSync switch, read-only, no admin
//! needed. Loaded at run time like nvml.rs, so machines without an AMD driver are fine.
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
const SYS_DISPLAYS: usize = 3;
const SYS_PERF: usize = 9;
/// IADLXDisplayServices (IDisplays.h): GetNumberOfDisplays, GetDisplays, Get3DLUT, GetGamut,
/// GetGamma, GetDisplayChangedHandling, GetFreeSync
const DS_DISPLAYS: usize = 4;
const DS_FREESYNC: usize = 9;
/// IADLXDisplayList: like IADLXGPUList, At_DisplayList at 11
const LIST_AT_DISPLAY: usize = 11;
/// IADLXDisplay: ManufacturerID, DisplayType, ConnectorType, Name, EDID, NativeResolution,
/// RefreshRate, PixelClock, ScanType, GetGPU, UniqueId
const DISP_NAME: usize = 6;
const DISP_GPU: usize = 12;
/// IADLXDisplayFreeSync (IDisplaySettings.h): IsSupported, IsEnabled, SetEnabled (never called)
const FS_SUPPORTED: usize = 3;
const FS_ENABLED: usize = 4;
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

/// Newer metrics, reached by QueryInterface on the objects above (IPerformanceMonitoring2.h and 3.h).
/// IADLXGPUMetricsSupport1 appends to IADLXGPUMetricsSupport (whose slots 13–24 are the range getters
/// and IsSupportedGPUIntakeTemperature): IsSupportedGPUMemoryTemperature 25, its range 26,
/// IsSupportedNPUFrequency 27, IsSupportedNPUActivityLevel 29; IADLXGPUMetricsSupport2 then
/// IsSupportedGPUSharedMemory 31. IADLXGPUMetrics1 appends to IADLXGPUMetrics (GPUIntakeTemperature
/// 14): GPUMemoryTemperature 15, NPUFrequency 16, NPUActivityLevel 17; IADLXGPUMetrics2 then
/// GPUSharedMemory 18 (MB).
///
/// Asked on the 8700G (Adrenalin 26.11.2, ADLX 1.5): the RX 9070 XT reports its memory temperature
/// (60 °C at idle = HWiNFO's "GPU Memory Junction Temperature", the hottest of its eight GDDR6 chips),
/// the 780M doesn't; both report shared memory (780M 663 MB = HWiNFO's "GPU D3D Memory Dynamic" and
/// Windows' "GPU Adapter Memory\Shared Usage"). Neither reports intake temperature, and the 780M has
/// no NPU frequency or activity although the 8700G has an NPU (Windows' counters show its load).
/// The memory temperature range is unsupported, so no limit is shown; the shared memory range
/// (0–46377 MB on 64 GB) is not the 30.6 GB Windows allows (half the RAM), so no total either.
const SUP1_MEM_TEMP: usize = 25;
const SUP2_SHARED: usize = 31;
const M1_MEM_TEMP: usize = 15;
const M2_SHARED: usize = 18;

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

/// The object's `iid` interface (released when dropped), if it has one.
unsafe fn query(o: Obj, iid: &str) -> Option<Own> {
    let iid: Vec<u16> = format!("{iid}\0").encode_utf16().collect();
    let mut out: Obj = null_mut();
    let r = unsafe { vfn::<FnQuery>(o, QUERY_INTERFACE)(o, iid.as_ptr(), &mut out) };
    let own = Own(out);
    (r == ADLX_OK && !own.0.is_null()).then_some(own)
}

unsafe fn supported(o: Obj, slot: usize) -> bool {
    unsafe { bool_of(o, slot) }.unwrap_or(false)
}

/// An adlx_bool getter; None when the call fails.
unsafe fn bool_of(o: Obj, slot: usize) -> Option<bool> {
    let mut b = 0u8;
    (unsafe { vfn::<FnBool>(o, slot)(o, &mut b) } == ADLX_OK).then_some(b != 0)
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
    /// IADLXGPUMetrics1 memory temperature, IADLXGPUMetrics2 shared memory
    has_mem_temp: bool,
    has_shared: bool,
    /// PnP instance id
    pnp: String,
    /// PCIe generation and lanes of the slot link
    bus: Option<(u32, u32)>,
}

struct State {
    perf: Own,
    cards: Vec<Card>,
    /// IADLXDisplayServices, None on a driver that gives none
    displays: Option<Own>,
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
        let full_version: unsafe extern "C" fn(*mut u64) -> i32 = sym(lib, "ADLXQueryFullVersion")?;
        let init: unsafe extern "C" fn(u64, *mut Obj) -> i32 = sym(lib, "ADLXInitialize")?;
        let mut ver = 0u64;
        if full_version(&mut ver) != ADLX_OK {
            return None;
        }
        // ask for the version the driver has: every slot used here exists in all of them.
        // The system object belongs to ADLX and lives until the process ends.
        let mut sys: Obj = null_mut();
        if init(ver, &mut sys) != ADLX_OK || sys.is_null() {
            return None;
        }
        let perf = get(sys, SYS_PERF)?;
        let displays = get(sys, SYS_DISPLAYS);
        let list = get(sys, SYS_GPUS)?;
        let (begin, end) = (vfn::<FnIndex>(list.0, LIST_BEGIN)(list.0), vfn::<FnIndex>(list.0, LIST_END)(list.0));
        let mut cards: Vec<Card> = vec![];
        for i in begin..end.min(begin + 16) {
            let mut g: Obj = null_mut();
            let r = vfn::<FnAt>(list.0, LIST_AT_GPU)(list.0, i, &mut g);
            let gpu = Own(g);
            if r != ADLX_OK || gpu.0.is_null() {
                continue;
            }
            let (mut has, mut has_mem_temp, mut has_shared) = ([false; 10], false, false);
            if let Some(sup) = get_for(perf.0, PM_SUPPORTED, gpu.0) {
                for (k, h) in has.iter_mut().enumerate() {
                    *h = supported(sup.0, 3 + k);
                }
                has_mem_temp = query(sup.0, "IADLXGPUMetricsSupport1").is_some_and(|s1| supported(s1.0, SUP1_MEM_TEMP));
                has_shared = query(sup.0, "IADLXGPUMetricsSupport2").is_some_and(|s2| supported(s2.0, SUP2_SHARED));
            }
            cards.push(Card {
                name: str_of(gpu.0, GPU_NAME),
                integrated: int_of(gpu.0, GPU_TYPE) == Some(1),
                vram: int_of(gpu.0, GPU_TOTAL_VRAM).filter(|v| *v > 0).map(|mb| mb as u64 * 1048576).unwrap_or(0),
                has,
                has_mem_temp,
                has_shared,
                pnp: str_of(gpu.0, GPU_PNP),
                bus: bus_of(gpu.0),
                gpu,
            });
        }
        // identical cards get the same " #1", " #2" as in Windows' and NVML's lists, or their readings
        // can't be told apart and don't match Windows' names
        let names = crate::hw::number_twins(&cards.iter().map(|c| (c.name.clone(), crate::pcie::bus_number(&c.pnp))).collect::<Vec<_>>());
        for (c, n) in cards.iter_mut().zip(names) {
            c.name = n;
        }
        (!cards.is_empty()).then(|| Mutex::new(State { perf, cards, displays }))
    }
}

/// PCIe generation and lane count of the card's link to the slot, from IADLXGPU1. On a card with
/// its own PCIe switch this is the switch's upstream link (an RX 9070 XT in an 8700G: PCIe 4.0 x8,
/// where Windows only knows the GPU-to-switch link, 5.0 x16). It stayed at 4.0 while the card idled,
/// so it is the trained link, not a power-saving state. None for an APU (bus type PCI, 0 lanes) and
/// on drivers without IADLXGPU1.
unsafe fn bus_of(gpu: Obj) -> Option<(u32, u32)> {
    let g1 = unsafe { query(gpu, "IADLXGPU1") }?;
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

/// One live reading of a graphics card or APU through its maker's library: AMD's here, Intel's in
/// igcl.rs (NVIDIA's cards have `nvml::NvGpu`). Each card reports only some of these.
#[derive(Serialize, Clone, Debug, Default)]
pub struct CardLive {
    /// what its readings' keys start with: "amd0", "arc0"
    pub key: String,
    /// "AMD" or "Intel"
    pub vendor: &'static str,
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
    /// the card reports a voltage, but at this clock it isn't the core's (`voltage_follows_rail`)
    pub voltage_idle: bool,
    /// bytes
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    /// °C: the hottest memory chip (discrete cards)
    pub mem_temp: Option<f64>,
    /// °C: the hottest of the card's voltage regulators (Intel)
    pub vr_temp: Option<f64>,
    /// watts the card may draw for long (Intel)
    pub power_limit: Option<f64>,
    /// bytes of system memory the GPU uses (Task Manager's "shared GPU memory")
    pub mem_shared: Option<u64>,
    /// the card sleeps (D3) and gives no readings until something uses it (Intel)
    pub asleep: bool,
    /// the driver's power for the chip was above the whole card's, so `power` is left out (Intel)
    pub odd_power: bool,
    /// the ends of the keys of all readings it has given so far: these rows stay when it gives none (Intel)
    pub known: Vec<&'static str>,
}

#[allow(dead_code)]
pub fn available() -> bool {
    state().is_some()
}

/// Each card with the metrics its driver says it can report (for the live test).
#[allow(dead_code)]
pub fn support() -> Vec<(String, Vec<&'static str>)> {
    let Some(Ok(s)) = state().map(|m| m.lock()) else { return vec![] };
    s.cards
        .iter()
        .map(|c| {
            let mut v: Vec<&'static str> = METRICS.iter().zip(c.has).filter(|(_, h)| *h).map(|(m, _)| m.0).collect();
            v.extend([(c.has_mem_temp, "mem_temp"), (c.has_shared, "mem_shared")].iter().filter(|x| x.0).map(|x| x.1));
            (c.name.clone(), v)
        })
        .collect()
}

/// The slot link (generation, lanes) of the AMD card with this PnP instance id.
pub fn bus_link(pnp: &str) -> Option<(u32, u32)> {
    let s = state()?.lock().ok()?;
    s.cards.iter().find(|c| c.pnp.eq_ignore_ascii_case(pnp)).and_then(|c| c.bus)
}

/// Memory size the driver gives the card with this PnP instance id, in bytes: the same number as
/// its registry `HardwareInformation.qwMemorySize` (8700G: RX 9070 XT 16304 MB, 780M 2048 MB = the
/// BIOS's UMA frame buffer), where DXGI's DedicatedVideoMemory leaves out what the driver keeps
/// (15.81 / 1.90 GB). The live monitor shows this total too.
pub fn total_vram(pnp: &str) -> Option<u64> {
    let s = state()?.lock().ok()?;
    s.cards.iter().find(|c| c.pnp.eq_ignore_ascii_case(pnp)).map(|c| c.vram).filter(|v| *v > 0)
}

/// AMD FreeSync of one display, as AMD Software shows it (Display → AMD FreeSync): whether the
/// display and the card can do it, and whether that switch is on. ADLX says nothing about the
/// tier (FreeSync / Premium / Premium Pro) or the refresh range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct FreeSync {
    pub supported: bool,
    pub enabled: bool,
}

/// A display on an AMD GPU, as ADLX lists it.
#[derive(Clone, Debug, Default)]
pub struct AmdDisplay {
    /// the name from the display's EDID, as Windows' monitorFriendlyDeviceName gives it
    pub name: String,
    /// PnP instance id of the GPU it is connected to
    pub gpu_pnp: String,
    pub freesync: Option<FreeSync>,
}

/// Every display ADLX knows, with its FreeSync state (only getters: SetEnabled is never called).
pub fn displays() -> Vec<AmdDisplay> {
    let Some(Ok(s)) = state().map(|m| m.lock()) else { return vec![] };
    let Some(ds) = s.displays.as_ref() else { return vec![] };
    let mut out = vec![];
    unsafe {
        let Some(list) = get(ds.0, DS_DISPLAYS) else { return out };
        let (begin, end) = (vfn::<FnIndex>(list.0, LIST_BEGIN)(list.0), vfn::<FnIndex>(list.0, LIST_END)(list.0));
        for i in begin..end.min(begin + 16) {
            let mut d: Obj = null_mut();
            let r = vfn::<FnAt>(list.0, LIST_AT_DISPLAY)(list.0, i, &mut d);
            let disp = Own(d);
            if r != ADLX_OK || disp.0.is_null() {
                continue;
            }
            let freesync = get_for(ds.0, DS_FREESYNC, disp.0).and_then(|fs| {
                let supported = bool_of(fs.0, FS_SUPPORTED)?;
                let enabled = if supported { bool_of(fs.0, FS_ENABLED)? } else { false };
                Some(FreeSync { supported, enabled })
            });
            out.push(AmdDisplay {
                name: str_of(disp.0, DISP_NAME),
                gpu_pnp: get(disp.0, DISP_GPU).map(|g| str_of(g.0, GPU_PNP)).unwrap_or_default(),
                freesync,
            });
        }
    }
    out
}

/// The FreeSync state of the display named `name` (empty: unnamed) on the GPU whose PnP id passes
/// `on_gpu`. A name several displays share counts only when they all say the same; an unnamed
/// display only when it is the GPU's only one. Never another display's state.
pub fn freesync_of(all: &[AmdDisplay], name: &str, on_gpu: impl Fn(&str) -> bool) -> Option<FreeSync> {
    let here: Vec<&AmdDisplay> = all.iter().filter(|d| on_gpu(&d.gpu_pnp)).collect();
    let pick: Vec<&AmdDisplay> = if name.trim().is_empty() {
        if here.len() == 1 { here } else { vec![] }
    } else {
        here.into_iter().filter(|d| d.name.trim().eq_ignore_ascii_case(name.trim())).collect()
    };
    let first = pick.first()?.freesync?;
    pick.iter().all(|d| d.freesync == Some(first)).then_some(first)
}

/// A card's GPUVoltage follows the core rail only while the graphics core runs. The 9800X3D's RX 9070 XT
/// (Adrenalin 26.12.1, 2026-12-21, paired with HWiNFO 8.60's VDDCR_GFX from the regulator): reads at
/// 41–125 MHz gave 615–717 mV while HWiNFO read 0.51–0.52 V in the same seconds, reads at 650–750 MHz
/// 473–507 mV against 0.49–0.54 V. The 8700G's idle card read ~40 mV at 0 MHz. Below this clock the
/// voltage is left out (no data between 125 and 470 MHz yet).
const RAIL_MIN_MHZ: u32 = 200;

fn voltage_follows_rail(clock_gpu: Option<u32>) -> bool {
    clock_gpu.is_some_and(|mhz| mhz >= RAIL_MIN_MHZ)
}

pub fn live() -> Vec<CardLive> {
    let Some(Ok(s)) = state().map(|m| m.lock()) else { return vec![] };
    s.cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut v = CardLive {
                key: format!("amd{i}"),
                vendor: "AMD",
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
                let volts = if c.integrated { None } else { rd(VOLTAGE) };
                v.voltage = volts.filter(|_| voltage_follows_rail(v.clock_gpu)).map(|x| x as u32);
                v.voltage_idle = volts.is_some() && v.voltage.is_none();
                v.mem_used = rd(VRAM_USED).map(|mb| mb as u64 * 1048576);
                if c.has_mem_temp {
                    if let Some(m1) = unsafe { query(m.0, "IADLXGPUMetrics1") } {
                        let mut d = 0f64;
                        let ok = unsafe { vfn::<FnF64>(m1.0, M1_MEM_TEMP)(m1.0, &mut d) } == ADLX_OK;
                        v.mem_temp = (ok && d > 0.0 && d < 200.0).then_some(d);
                    }
                }
                if c.has_shared {
                    if let Some(m2) = unsafe { query(m.0, "IADLXGPUMetrics2") } {
                        v.mem_shared = unsafe { int_of(m2.0, M2_SHARED) }.filter(|mb| *mb >= 0).map(|mb| mb as u64 * 1048576);
                    }
                }
            }
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// The RX 9070 XT's idle reads (41 / 125 MHz) are no rail voltage; its busy ones (658 MHz) are.
    #[test]
    fn idle_voltage_left_out() {
        assert!(!super::voltage_follows_rail(Some(41)) && !super::voltage_follows_rail(Some(125)) && !super::voltage_follows_rail(Some(0)));
        assert!(!super::voltage_follows_rail(None));
        assert!(super::voltage_follows_rail(Some(658)));
    }

    /// Which ADLX display a Windows display gets: same GPU and name; never a guess between two.
    #[test]
    fn freesync_by_gpu_and_name() {
        use super::{freesync_of, AmdDisplay, FreeSync};
        let (on, off) = (FreeSync { supported: true, enabled: true }, FreeSync { supported: true, enabled: false });
        let d = |name: &str, gpu: &str, f: Option<FreeSync>| AmdDisplay { name: name.into(), gpu_pnp: gpu.into(), freesync: f, ..Default::default() };
        // the 9800X3D: one 32M2V on the RX 9070 XT
        let one = [d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", Some(on))];
        let card = |p: &str| p.contains("DEV_7550");
        assert_eq!(freesync_of(&one, "32M2V", card), Some(on));
        assert_eq!(freesync_of(&one, "32m2v ", card), Some(on));
        assert_eq!(freesync_of(&one, "U2723QE", card), None);
        assert_eq!(freesync_of(&one, "32M2V", |p| p.contains("DEV_15BF")), None);
        // an unnamed display (a laptop panel) only when it is the GPU's only display
        assert_eq!(freesync_of(&one, "", card), Some(on));
        let two = [d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", Some(on)), d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", Some(off))];
        assert_eq!(freesync_of(&two, "", card), None);
        // two of the same model: only when both say the same
        assert_eq!(freesync_of(&two, "32M2V", card), None);
        let same = [d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", Some(on)), d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", Some(on))];
        assert_eq!(freesync_of(&same, "32M2V", card), Some(on));
        assert_eq!(freesync_of(&[d("32M2V", "PCI\\VEN_1002&DEV_7550\\A", None)], "32M2V", card), None);
    }

    /// cargo test --lib live_adlx_freesync -- --ignored --nocapture: every display ADLX lists, then
    /// what the display list (display.rs) shows for each
    #[test]
    #[ignore]
    fn live_adlx_freesync() {
        let t = std::time::Instant::now();
        let all = super::displays();
        println!("{} displays in {} ms", all.len(), t.elapsed().as_millis());
        for d in &all {
            println!("{:?} gpu {} bus {:?}", d, d.gpu_pnp, crate::pcie::bus_number(&d.gpu_pnp));
        }
        for d in crate::display::displays() {
            println!("{} | {} | {} | {}x{} {} Hz | freesync {:?} | vrr {:?}", d.name, d.connection, d.gpu, d.width, d.height, d.refresh, d.freesync, d.vrr);
        }
    }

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
