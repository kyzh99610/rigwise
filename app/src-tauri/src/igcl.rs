//! Intel Graphics Control Library (ControlLib.dll, which Intel's graphics drivers put in System32):
//! live sensors, the slot link and Resizable BAR of Intel Arc cards, read-only, no admin needed.
//! Loaded at run time like nvml.rs and adlx.rs, so machines without Intel's driver are fine.
//!
//! The layouts below follow Intel's igcl_api.h (intel/drivers.gpu.control-library, 1.1, v306), read
//! on 2026-12-25; the test `layout` holds the sizes and offsets that header gives with Microsoft's
//! compiler. The header itself is not part of RigWise (its licence allows use "solely … on Intel
//! platforms"). Only the functions called here are named, and all of them read: the library can also
//! overclock, set fans and power limits, and none of those is declared.

use std::ffi::{c_char, c_void};
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::adlx::CardLive;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::core::{HSTRING, PCSTR};

type Handle = *mut c_void;
type FnInit = unsafe extern "C" fn(*mut InitArgs, *mut Handle) -> u32;
type FnClose = unsafe extern "C" fn(Handle) -> u32;
type FnEnum = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> u32;
/// every getter used here takes a handle and the structure to fill
type FnGet<T> = unsafe extern "C" fn(Handle, *mut T) -> u32;

const OK: u32 = 0;
/// CTL_MAKE_VERSION(1, 1)
const API_VERSION: u32 = (1 << 16) | 1;
/// CTL_INIT_FLAG_USE_LEVEL_ZERO: "usually required for telemetry"
const USE_LEVEL_ZERO: u32 = 1;
/// CTL_DEVICE_TYPE_GRAPHICS
const GRAPHICS: i32 = 1;
/// CTL_ADAPTER_PROPERTIES_FLAG_INTEGRATED
const INTEGRATED: u32 = 1;
/// CTL_MEM_LOC_DEVICE: the card's own memory, not the PC's
const ON_CARD: i32 = 1;

#[repr(C)]
#[derive(Default)]
struct InitArgs {
    size: u32,
    version: u8,
    app_version: u32,
    flags: u32,
    supported_version: u32,
    uid: [u32; 4],
}

#[repr(C)]
struct AdapterProps {
    size: u32,
    version: u8,
    device_id: *mut c_void,
    device_id_size: u32,
    device_type: i32,
    functions: u32,
    driver_version: u64,
    firmware: [u64; 3],
    vendor: u32,
    device: u32,
    revision: u32,
    eus_per_sub_slice: u32,
    sub_slices: u32,
    slices: u32,
    name: [c_char; 100],
    flags: u32,
    frequency: u32,
    subsys: u16,
    subsys_vendor: u16,
    /// PCI bus, device, function
    bdf: [u8; 3],
    xe_cores: u32,
    reserved: [c_char; 108],
}

/// One value of the telemetry: whether the card has it, its unit and type, and eight bytes to read as that type.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Item {
    supported: u8,
    unit: i32,
    kind: i32,
    value: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Psu {
    supported: u8,
    kind: i32,
    energy: Item,
    voltage: Item,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Telemetry {
    size: u32,
    version: u8,
    time: Item,
    gpu_energy: Item,
    gpu_voltage: Item,
    gpu_clock: Item,
    gpu_temp: Item,
    busy: Item,
    render_busy: Item,
    media_busy: Item,
    /// limited by power, temperature, current, voltage, low use
    gpu_limits: [u8; 5],
    vram_energy: Item,
    vram_voltage: Item,
    vram_clock: Item,
    vram_rate: Item,
    vram_read: Item,
    vram_write: Item,
    vram_temp: Item,
    vram_limits: [u8; 5],
    card_energy: Item,
    psu: [Psu; 5],
    fans: [Item; 5],
    // from here on filled for version 1 only
    gpu_vr_temp: Item,
    vram_vr_temp: Item,
    sa_vr_temp: Item,
    gpu_effective_clock: Item,
    over_voltage: Item,
    power_percent: Item,
    temp_percent: Item,
    vram_read_rate: Item,
    vram_write_rate: Item,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PciAddress {
    size: u32,
    version: u8,
    domain: u32,
    bus: u32,
    device: u32,
    function: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PciSpeed {
    size: u32,
    version: u8,
    /// -1 = unknown, like `width`
    generation: i32,
    width: i32,
    bandwidth: i64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PciProps {
    size: u32,
    version: u8,
    address: PciAddress,
    max: PciSpeed,
    rebar_supported: u8,
    rebar_enabled: u8,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PciState {
    size: u32,
    version: u8,
    speed: PciSpeed,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MemProps {
    size: u32,
    version: u8,
    kind: i32,
    location: i32,
    physical: u64,
    bus_width: i32,
    channels: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MemState {
    size: u32,
    version: u8,
    free: u64,
    total: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Sustained {
    on: u8,
    milliwatts: i32,
    over_ms: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Burst {
    on: u8,
    milliwatts: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PowerLimits {
    size: u32,
    version: u8,
    sustained: Sustained,
    burst: Burst,
    /// on mains and on battery
    peak: [i32; 2],
}

const fn size<T>() -> u32 {
    std::mem::size_of::<T>() as u32
}

/// The item's number in its own unit; None when the card doesn't have it or it is no sane value.
fn number(i: &Item) -> Option<f64> {
    if i.supported == 0 {
        return None;
    }
    let b = i.value.to_le_bytes();
    let v = match i.kind {
        0 => b[0] as i8 as f64,
        1 => b[0] as f64,
        2 => i16::from_le_bytes([b[0], b[1]]) as f64,
        3 => u16::from_le_bytes([b[0], b[1]]) as f64,
        4 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        5 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        6 => i.value as i64 as f64,
        7 => i.value as f64,
        8 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
        9 => f64::from_le_bytes(b),
        _ => return None,
    };
    v.is_finite().then_some(v)
}

/// The item in `unit` (ctl_units_t), None when the driver gives another one: a value whose unit isn't
/// the expected one is left out rather than shown wrong.
fn in_unit(i: &Item, unit: i32) -> Option<f64> {
    number(i).filter(|v| i.unit == unit && *v >= 0.0)
}

const MHZ: i32 = 0;
const VOLTS: i32 = 3;
const CELSIUS: i32 = 5;
const JOULES: i32 = 6;
const SECONDS: i32 = 7;
const RPM: i32 = 9;

struct Lib {
    module: isize,
    api: Handle,
    close: FnClose,
    telemetry: FnGet<Telemetry>,
    pci_state: Option<FnGet<PciState>>,
    mem_state: Option<FnGet<MemState>>,
    cards: Vec<Card>,
    /// reads in a row that no card answered
    silent: u32,
}

struct Card {
    h: Handle,
    name: String,
    key: String,
    bus: u32,
    pci: PciProps,
    /// the card's own memory, and its ctl_mem_type_t
    memory: Option<Handle>,
    mem_type: Option<i32>,
    power_limit: Option<f64>,
    /// the telemetry version this driver takes
    version: u8,
    last: Option<(Instant, Counters)>,
    /// see `CardLive::known`
    known: Vec<&'static str>,
    /// bytes of its own memory, for the row's name while the card sleeps
    total: Option<u64>,
}

// The raw pointers are only used while holding the mutex.
unsafe impl Send for Lib {}

/// Counters that only grow; power and load are their growth per second.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Counters {
    seconds: Option<f64>,
    gpu_joules: Option<f64>,
    card_joules: Option<f64>,
    busy: Option<f64>,
}

impl Counters {
    fn of(t: &Telemetry) -> Self {
        // a counter that stands at 0 isn't one: the B580 (ASRock, driver 32.0.101.6252, 2026-12-25) says it
        // has the whole card's energy and gives 0 J for ever
        let joules = |i| in_unit(i, JOULES).filter(|x| *x > 0.0);
        Counters { seconds: in_unit(&t.time, SECONDS), gpu_joules: joules(&t.gpu_energy), card_joules: joules(&t.card_energy), busy: in_unit(&t.busy, SECONDS) }
    }

    /// Load and power since `before`. None without two readings, when a counter started again, or for a
    /// span so short or long that the number says nothing about now.
    /// The B580's counter for the chip jumps while the card idles: 90 W for three seconds at 31 °C and 3 %
    /// load, with the whole card at 21 W (driver 32.0.101.9261, 2026-12-30). A chip can't take more than its
    /// card, so its number is left out then. In the last moment before the card sleeps both stand nearly
    /// still (0.4 and 0.1 W), which is no reading either.
    fn since(&self, before: &Counters) -> Rates {
        let Some(dt) = self.seconds.zip(before.seconds).map(|(a, b)| a - b).filter(|d| (0.2..=30.0).contains(d)) else { return Rates::default() };
        let rate = |a: Option<f64>, b: Option<f64>| a.zip(b).map(|(a, b)| (a - b) / dt).filter(|r| *r >= 0.0);
        let watts = |a, b| rate(a, b).filter(|w| (0.5..2000.0).contains(w));
        let (chip, card) = (watts(self.gpu_joules, before.gpu_joules), watts(self.card_joules, before.card_joules));
        let odd = chip.zip(card).is_some_and(|(chip, card)| chip > card);
        Rates { load: rate(self.busy, before.busy).map(|r| (r * 100.0).min(100.0)), chip: chip.filter(|_| !odd), card, odd }
    }
}

/// Percent and watts, and whether the chip's watts were left out for being above the card's.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Rates {
    load: Option<f64>,
    chip: Option<f64>,
    card: Option<f64>,
    odd: bool,
}

enum Slot {
    /// not looked for yet
    New,
    /// no Intel driver, or none this library opens: looked for again after `LOOK_AGAIN`, because Windows
    /// may put one on by itself while RigWise runs (the B580's, 2026-12-25)
    None(Instant),
    Open(Box<Lib>),
}

const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// So many reads in a row without an answer from any card: the driver under the library was changed.
const LOST: u32 = 5;

static STATE: Mutex<Slot> = Mutex::new(Slot::New);

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = format!("{name}\0");
    let f = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr())) }?;
    Some(unsafe { std::mem::transmute_copy(&f) })
}

/// Every handle a ctlEnum… function gives for `of`.
unsafe fn handles(f: FnEnum, of: Handle) -> Vec<Handle> {
    let mut n = 0u32;
    if unsafe { f(of, &mut n, null_mut()) } != OK || n == 0 {
        return vec![];
    }
    n = n.min(16);
    let mut v = vec![null_mut(); n as usize];
    if unsafe { f(of, &mut n, v.as_mut_ptr()) } != OK {
        return vec![];
    }
    v.truncate(n as usize);
    v.retain(|h| !h.is_null());
    v
}

/// The key of a card's readings, by its place in the driver's list. Integrated graphics keep their place
/// (the card behind them is "arc1", as it was before they were left out) but are asked nothing more.
fn card_key(next: &mut usize, flags: u32) -> Option<String> {
    let index = *next;
    *next += 1;
    (flags & INTEGRATED == 0).then(|| format!("arc{index}"))
}

fn load() -> Option<Lib> {
    let lib = unsafe { LoadLibraryExW(&HSTRING::from("ControlLib.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
    let opened = unsafe { open(lib) };
    if opened.is_none() {
        let _ = unsafe { FreeLibrary(lib) };
    }
    opened
}

unsafe fn open(lib: HMODULE) -> Option<Lib> {
    unsafe {
        let init: FnInit = sym(lib, "ctlInit")?;
        let close: FnClose = sym(lib, "ctlClose")?;
        let devices: FnEnum = sym(lib, "ctlEnumerateDevices")?;
        let props: FnGet<AdapterProps> = sym(lib, "ctlGetDeviceProperties")?;
        let telemetry: FnGet<Telemetry> = sym(lib, "ctlPowerTelemetryGet")?;
        let mut args = InitArgs { size: size::<InitArgs>(), app_version: API_VERSION, flags: USE_LEVEL_ZERO, ..Default::default() };
        let mut api: Handle = null_mut();
        if init(&mut args, &mut api) != OK || api.is_null() {
            return None;
        }
        let pci_props: Option<FnGet<PciProps>> = sym(lib, "ctlPciGetProperties");
        let memories: Option<FnEnum> = sym(lib, "ctlEnumMemoryModules");
        let mem_props: Option<FnGet<MemProps>> = sym(lib, "ctlMemoryGetProperties");
        let domains: Option<FnEnum> = sym(lib, "ctlEnumPowerDomains");
        let limits: Option<FnGet<PowerLimits>> = sym(lib, "ctlPowerGetLimits");
        let mut cards = vec![];
        let mut next = 0;
        for h in handles(devices, api) {
            let mut luid = 0u64;
            let mut p: AdapterProps = std::mem::zeroed();
            p.size = size::<AdapterProps>();
            p.version = 2;
            p.device_id = &mut luid as *mut u64 as *mut c_void;
            p.device_id_size = 8;
            if props(h, &mut p) != OK || p.device_type != GRAPHICS || p.vendor != 0x8086 {
                continue;
            }
            let Some(key) = card_key(&mut next, p.flags) else { continue };
            let mut pci = PciProps { size: size::<PciProps>(), ..Default::default() };
            pci.address.size = size::<PciAddress>();
            pci.max.size = size::<PciSpeed>();
            if !pci_props.is_some_and(|f| f(h, &mut pci) == OK) {
                pci = PciProps::default();
            }
            let own = memories.zip(mem_props).and_then(|(list, f)| {
                handles(list, h).into_iter().find_map(|m| {
                    let mut x = MemProps { size: size::<MemProps>(), ..Default::default() };
                    (f(m, &mut x) == OK && x.location == ON_CARD).then_some((m, x.kind))
                })
            });
            let power_limit = domains.zip(limits).and_then(|(list, f)| {
                handles(list, h).into_iter().find_map(|d| {
                    let mut x = PowerLimits { size: size::<PowerLimits>(), ..Default::default() };
                    (f(d, &mut x) == OK && x.sustained.on != 0 && x.sustained.milliwatts > 0).then_some(x.sustained.milliwatts as f64 / 1000.0)
                })
            });
            // version 1 has the regulator temperatures; a driver that doesn't know it says so
            let version = [1u8, 0].into_iter().find(|v| telemetry(h, &mut Telemetry { size: size::<Telemetry>(), version: *v, ..Default::default() }) == OK);
            let name: Vec<u8> = p.name.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
            cards.push(Card {
                h,
                name: String::from_utf8_lossy(&name).trim().to_string(),
                key,
                bus: p.bdf[0] as u32,
                pci,
                memory: own.map(|o| o.0),
                mem_type: own.map(|o| o.1),
                power_limit,
                version: version.unwrap_or(0),
                last: None,
                known: vec![],
                total: None,
            });
        }
        if cards.is_empty() {
            close(api);
            return None;
        }
        // identical cards are numbered as Windows' and the other makers' lists do it
        let names = crate::hw::number_twins(&cards.iter().map(|c| (c.name.clone(), Some(c.bus))).collect::<Vec<_>>());
        for (c, n) in cards.iter_mut().zip(names) {
            c.name = n;
        }
        Some(Lib { module: lib.0 as isize, api, close, telemetry, pci_state: sym(lib, "ctlPciGetState"), mem_state: sym(lib, "ctlMemoryGetState"), cards, silent: 0 })
    }
}

impl Drop for Lib {
    fn drop(&mut self) {
        unsafe {
            if (self.close)(self.api) == OK {
                let _ = FreeLibrary(HMODULE(self.module as *mut c_void));
            }
        }
    }
}

/// Whether these Intel display devices (names as Windows has them) include a graphics card. Only then
/// is the library started: it says nothing RigWise shows about integrated graphics, and starting it
/// (Level Zero included) goes to the graphics driver. An i5-14400 with UHD Graphics 730 (Windows 11
/// 26300.10253) stopped with 0x139 about a second after RigWise's window came up, when the monitor
/// takes its first reading; whether this library did it isn't known (2026-12-29).
fn has_card(names: &[String]) -> bool {
    names.iter().any(|n| crate::display::integrated(n, "Intel") == Some(false))
}

/// The library, loaded at the first call. None at once while a driver install holds it closed.
fn lib() -> Option<MutexGuard<'static, Slot>> {
    let mut g = STATE.try_lock().or_else(|e| match e {
        std::sync::TryLockError::Poisoned(p) => Ok(p.into_inner()),
        std::sync::TryLockError::WouldBlock => Err(()),
    });
    if g.is_err() {
        // another thread reads right now: that takes milliseconds, a driver install minutes
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(10));
            if let Ok(x) = STATE.try_lock() {
                g = Ok(x);
                break;
            }
        }
    }
    let mut g = g.ok()?;
    if match &*g {
        Slot::New => true,
        Slot::None(at) => at.elapsed() > LOOK_AGAIN,
        // dropped before the new one is loaded
        Slot::Open(l) => l.silent >= LOST,
    } {
        *g = Slot::New;
        let opened = if has_card(&crate::system::intel_display_devices()) { load() } else { None };
        *g = opened.map_or_else(|| Slot::None(Instant::now()), |l| Slot::Open(Box::new(l)));
    }
    Some(g)
}

fn with<T>(f: impl FnOnce(&mut Lib) -> Option<T>) -> Option<T> {
    match &mut *lib()? {
        Slot::Open(l) => f(l),
        _ => None,
    }
}

/// While this lives nothing here loads or reads the library: Intel's installer replaces
/// ControlLib.dll, which it can't do while RigWise has it open.
pub struct DriverSwap(#[allow(dead_code)] MutexGuard<'static, Slot>);

pub fn close_for_driver_swap() -> DriverSwap {
    let mut g = STATE.lock().unwrap_or_else(|p| p.into_inner());
    // dropped here; the next read after the swap loads the new driver's library
    *g = Slot::New;
    DriverSwap(g)
}

fn reading(l: &Lib, c: &Card) -> Option<Telemetry> {
    let mut t = Telemetry { size: size::<Telemetry>(), version: c.version, ..Default::default() };
    (unsafe { (l.telemetry)(c.h, &mut t) } == OK).then_some(t)
}

/// An idle card without a display goes to sleep (D3) about a second after a reading. The driver still
/// answers without an error then, only that the card has none of the items (B580, 32.0.101.9261, 2026-12-30).
/// `ctlInit` would wake it, so the library isn't opened again for this.
fn asleep(t: &Telemetry) -> bool {
    [&t.time, &t.gpu_energy, &t.gpu_voltage, &t.gpu_clock, &t.gpu_temp, &t.busy, &t.vram_clock, &t.vram_temp, &t.card_energy].iter().all(|i| i.supported == 0)
}

/// Every Intel card's readings. Load and power need two readings, so the first has neither.
/// Integrated graphics are left out: nobody has compared what this library says about them yet.
pub fn live() -> Vec<CardLive> {
    with(|l| {
        let (mut out, mut answered) = (vec![], false);
        for i in 0..l.cards.len() {
            let c = &l.cards[i];
            let mut v = CardLive { key: c.key.clone(), vendor: "Intel", name: c.name.clone(), power_limit: c.power_limit, ..Default::default() };
            if let (Some(f), Some(m)) = (l.mem_state, c.memory) {
                let mut s = MemState { size: size::<MemState>(), ..Default::default() };
                if unsafe { f(m, &mut s) } == OK && s.total > 0 && s.free <= s.total {
                    v.mem_used = Some(s.total - s.free);
                    v.mem_total = Some(s.total);
                }
            }
            v.mem_total = v.mem_total.or(c.total);
            let t = reading(l, c);
            // an empty answer is one: the driver under the library is still there
            answered |= t.is_some();
            v.asleep = t.as_ref().is_some_and(asleep);
            let t = t.filter(|_| !v.asleep);
            if v.asleep {
                v.mem_used = None;
            }
            if let Some(t) = &t {
                let sane = |x: Option<f64>| x.filter(|c| *c > 0.0 && *c < 150.0);
                v.temp = sane(in_unit(&t.gpu_temp, CELSIUS));
                v.mem_temp = sane(in_unit(&t.vram_temp, CELSIUS));
                v.vr_temp = [&t.gpu_vr_temp, &t.vram_vr_temp, &t.sa_vr_temp].into_iter().filter_map(|x| sane(in_unit(x, CELSIUS))).reduce(f64::max);
                v.clock_gpu = in_unit(&t.gpu_clock, MHZ).map(|x| x.round() as u32);
                v.clock_mem = in_unit(&t.vram_clock, MHZ).map(|x| x.round() as u32);
                v.voltage = in_unit(&t.gpu_voltage, VOLTS).filter(|x| *x < 3.0).map(|x| (x * 1000.0).round() as u32);
                v.fan_rpm = t.fans.iter().filter_map(|f| in_unit(f, RPM)).reduce(f64::max).map(|x| x.round() as u32);
            }
            let now = t.map(|t| Counters::of(&t));
            let c = &mut l.cards[i];
            c.total = v.mem_total;
            if v.asleep {
                c.last = None; // no power or load over the time it slept
            }
            if let Some(n) = now {
                // the driver answers with the same numbers within 50 ms: keep the older reading then
                match &c.last {
                    Some((at, before)) if at.elapsed().as_secs() < 30 => {
                        let r = n.since(before);
                        (v.util, v.power, v.board_power, v.odd_power) = (r.load, r.chip, r.card, r.odd);
                        if v.util.is_some() || v.power.is_some() || v.board_power.is_some() || n.seconds.zip(before.seconds).is_none_or(|(a, b)| a < b) {
                            c.last = Some((Instant::now(), n));
                        }
                    }
                    _ => c.last = Some((Instant::now(), n)),
                }
            }
            // load and power need a second reading: their rows are there from the first one on
            let has = [
                ("temp", v.temp.is_some()),
                ("mtemp", v.mem_temp.is_some()),
                ("vrtemp", v.vr_temp.is_some()),
                ("util", now.is_some_and(|n| n.busy.is_some())),
                ("clk", v.clock_gpu.is_some()),
                ("mclk", v.clock_mem.is_some()),
                ("vram", v.mem_used.is_some()),
                ("tbp", now.is_some_and(|n| n.card_joules.is_some())),
                ("pwr", now.is_some_and(|n| n.gpu_joules.is_some())),
                ("fan", v.fan_rpm.is_some()),
                ("volt", v.voltage.is_some()),
            ];
            for (end, _) in has.into_iter().filter(|(_, yes)| *yes) {
                if !c.known.contains(&end) {
                    c.known.push(end);
                }
            }
            v.known = c.known.clone();
            out.push(v);
        }
        l.silent = if answered || out.is_empty() { 0 } else { l.silent + 1 };
        Some(out)
    })
    .unwrap_or_default()
}

/// What the library says about the card on this PCI bus: its slot link now and at most (generation,
/// lanes) and whether Resizable BAR is on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bus {
    pub now: Option<(u32, u32)>,
    pub max: Option<(u32, u32)>,
    pub rebar: Option<bool>,
}

fn link(s: &PciSpeed) -> Option<(u32, u32)> {
    ((1..=7).contains(&s.generation) && (1..=16).contains(&s.width)).then_some((s.generation as u32, s.width as u32))
}

pub fn bus(number: u32) -> Option<Bus> {
    with(|l| {
        let c = l.cards.iter().find(|c| c.bus == number)?;
        let now = l.pci_state.and_then(|f| {
            let mut s = PciState { size: size::<PciState>(), ..Default::default() };
            s.speed.size = size::<PciSpeed>();
            (unsafe { f(c.h, &mut s) } == OK).then(|| link(&s.speed)).flatten()
        });
        // `size` stays 0 when the driver didn't fill the properties in
        Some(Bus { now, max: link(&c.pci.max), rebar: (c.pci.size > 0 && c.pci.rebar_supported != 0).then_some(c.pci.rebar_enabled != 0) })
    })
}

/// The kind of memory on the card on this PCI bus (ctl_mem_type_t); the library has no maker for it.
/// 0 would be HBM, but it is also what a driver leaves there that doesn't fill the field in: not shown.
pub fn memory_kind(number: u32) -> Option<&'static str> {
    with(|l| match l.cards.iter().find(|c| c.bus == number)?.mem_type? {
        9 => Some("GDDR4"),
        10 => Some("GDDR5"),
        11 => Some("GDDR5X"),
        12 => Some("GDDR6"),
        13 => Some("GDDR6X"),
        14 => Some("GDDR7"),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn integrated_graphics_alone_never_start_the_library() {
        let has = |v: &[&str]| has_card(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(!has(&[]));
        assert!(!has(&["Intel(R) UHD Graphics 730"]));
        assert!(!has(&["Intel(R) UHD Graphics 770"]));
        assert!(!has(&["Intel(R) Arc(TM) Graphics"]));
        assert!(!has(&["Intel(R) Arc(TM) 140V GPU (16GB)"]));
        assert!(!has(&["Microsoft Basic Display Adapter"]));
        assert!(has(&["Intel(R) Arc(TM) B580 Graphics"]));
        assert!(has(&["Intel(R) Arc(TM) Pro B50 Graphics"]));
        assert!(has(&["Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) A770 Graphics"]));
    }

    /// How long the look for an Intel card takes: the monitor does it once a minute.
    #[test]
    #[ignore]
    fn live_has_card() {
        for _ in 0..4 {
            let t = Instant::now();
            let names = crate::system::intel_display_devices();
            println!("{names:?} card {} in {:.1} ms", has_card(&names), t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn integrated_graphics_keep_their_place_in_the_list() {
        let mut next = 0;
        assert_eq!(card_key(&mut next, INTEGRATED | 2), None);
        assert_eq!(card_key(&mut next, 0).as_deref(), Some("arc1"));
        assert_eq!(card_key(&mut next, 2).as_deref(), Some("arc2"));
        assert_eq!(card_key(&mut next, INTEGRATED), None);
    }

    /// Sizes and offsets as igcl_api.h (v306) gives them with Microsoft's compiler for x64.
    #[test]
    fn layout() {
        assert_eq!((size::<InitArgs>(), offset_of!(InitArgs, app_version), offset_of!(InitArgs, uid)), (36, 8, 20));
        assert_eq!((offset_of!(AdapterProps, device_id), offset_of!(AdapterProps, device_type), offset_of!(AdapterProps, driver_version)), (8, 20, 32));
        assert_eq!((offset_of!(AdapterProps, vendor), offset_of!(AdapterProps, name), offset_of!(AdapterProps, flags)), (64, 88, 188));
        assert_eq!((offset_of!(AdapterProps, bdf), offset_of!(AdapterProps, xe_cores), size::<AdapterProps>()), (200, 204, 320));
        assert_eq!((size::<Item>(), offset_of!(Item, unit), offset_of!(Item, kind), offset_of!(Item, value)), (24, 4, 8, 16));
        assert_eq!((size::<Psu>(), offset_of!(Psu, energy)), (56, 8));
        assert_eq!((offset_of!(Telemetry, time), offset_of!(Telemetry, gpu_limits), offset_of!(Telemetry, vram_energy)), (8, 200, 208));
        assert_eq!((offset_of!(Telemetry, vram_temp), offset_of!(Telemetry, card_energy), offset_of!(Telemetry, psu)), (352, 384, 408));
        assert_eq!((offset_of!(Telemetry, fans), offset_of!(Telemetry, gpu_vr_temp), offset_of!(Telemetry, vram_write_rate), size::<Telemetry>()), (688, 808, 1000, 1024));
        assert_eq!((size::<PciAddress>(), size::<PciSpeed>(), offset_of!(PciSpeed, generation), offset_of!(PciSpeed, bandwidth)), (24, 24, 8, 16));
        assert_eq!((size::<PciProps>(), offset_of!(PciProps, address), offset_of!(PciProps, max), offset_of!(PciProps, rebar_supported)), (64, 8, 32, 56));
        assert_eq!((size::<PciState>(), offset_of!(PciState, speed)), (32, 8));
        assert_eq!((size::<MemProps>(), offset_of!(MemProps, location), offset_of!(MemProps, physical)), (32, 12, 16));
        assert_eq!((size::<MemState>(), offset_of!(MemState, free)), (24, 8));
        assert_eq!((size::<PowerLimits>(), offset_of!(PowerLimits, sustained), offset_of!(PowerLimits, burst), offset_of!(PowerLimits, peak)), (36, 8, 20, 28));
    }

    #[test]
    fn items_are_read_as_what_they_are() {
        let i = |kind, unit, value| Item { supported: 1, unit, kind, value };
        assert_eq!(number(&i(9, VOLTS, 0.75f64.to_bits())), Some(0.75));
        assert_eq!(number(&i(8, CELSIUS, 41.5f32.to_bits() as u64)), Some(41.5));
        assert_eq!(number(&i(5, MHZ, 2850)), Some(2850.0));
        assert_eq!(number(&i(4, MHZ, (-3i32) as u32 as u64)), Some(-3.0));
        assert_eq!(number(&Item { supported: 0, ..i(5, MHZ, 2850) }), None);
        assert_eq!(number(&i(10, MHZ, 1)), None); // text
        assert_eq!(number(&i(9, MHZ, f64::NAN.to_bits())), None);
        // another unit than expected isn't shown as if it were the expected one
        assert_eq!(in_unit(&i(5, 10, 95_000), 4), None);
        assert_eq!(in_unit(&i(4, MHZ, (-3i32) as u32 as u64), MHZ), None);
    }

    #[test]
    fn power_and_load_from_counters() {
        let c = |s: f64, g: f64, b: f64, u: f64| Counters { seconds: Some(s), gpu_joules: Some(g), card_joules: Some(b), busy: Some(u) };
        let r = |load, chip, card, odd| Rates { load, chip, card, odd };
        assert_eq!(c(11.0, 130.0, 260.0, 5.25).since(&c(10.0, 100.0, 200.0, 5.0)), r(Some(25.0), Some(30.0), Some(60.0), false));
        // the same reading again, a counter that started over, a gap of minutes
        assert_eq!(c(10.0, 100.0, 200.0, 5.0).since(&c(10.0, 100.0, 200.0, 5.0)), Rates::default());
        assert_eq!(c(11.0, 1.0, 260.0, 5.0).since(&c(10.0, 100.0, 200.0, 5.0)), r(Some(0.0), None, Some(60.0), false));
        assert_eq!(c(400.0, 1.0, 260.0, 5.0).since(&c(10.0, 100.0, 200.0, 5.0)), Rates::default());
        let none = Counters { gpu_joules: None, ..c(11.0, 0.0, 260.0, 5.0) };
        assert_eq!(none.since(&c(10.0, 100.0, 200.0, 5.0)).chip, None);
    }

    /// The idle B580's own numbers (32.0.101.9261, 2026-12-30): its chip's counter jumps past the card's, and
    /// both stand still in the last 0.2 s before it sleeps.
    #[test]
    fn the_chip_never_takes_more_than_its_card() {
        let c = |s: f64, g: f64, b: f64, u: f64| Counters { seconds: Some(s), gpu_joules: Some(g), card_joules: Some(b), busy: Some(u) };
        let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 0.1);
        let jump = c(1602.722697, 53607.373169, 14504.126953, 2.777207).since(&c(1601.721236, 53517.609863, 14482.782227, 2.746081));
        assert!(jump.odd && jump.chip.is_none() && near(jump.card, 21.3) && near(jump.load, 3.1), "{jump:?}");
        let calm = c(1606.723569, 53795.056946, 14571.065247, 2.901543).since(&c(1605.723788, 53789.101074, 14558.893188, 2.870607));
        assert!(!calm.odd && near(calm.chip, 5.96) && near(calm.card, 12.17), "{calm:?}");
        let last = c(1592.089997, 53487.012329, 14404.687439, 2.653725).since(&c(1591.888024, 53486.929688, 14404.662537, 2.653513));
        assert!((last.chip, last.card, last.odd) == (None, None, false) && last.load.is_some(), "{last:?}");
    }

    #[test]
    fn an_answer_without_items_is_a_sleeping_card() {
        assert!(asleep(&Telemetry { size: size::<Telemetry>(), version: 1, ..Default::default() }));
        let time = Item { supported: 1, unit: SECONDS, kind: 9, value: 1572.1f64.to_bits() };
        assert!(!asleep(&Telemetry { time, ..Default::default() }));
    }

    /// Everything the library gives for this PC's Intel cards, raw and as RigWise takes it:
    /// cargo test --lib live_igcl -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_igcl() {
        let t0 = Instant::now();
        let shown = with(|l| {
            println!("opened in {:?}", t0.elapsed());
            for c in &l.cards {
                println!("{} {} bus {} telemetry version {} limit {:?} W", c.name, c.key, c.bus, c.version, c.power_limit);
                println!("  pci: max gen {} x{}, rebar supported {} enabled {}", c.pci.max.generation, c.pci.max.width, c.pci.rebar_supported, c.pci.rebar_enabled);
                let Some(t) = reading(l, c) else { println!("  no telemetry"); continue };
                let all = [
                    ("time", t.time), ("gpu_energy", t.gpu_energy), ("gpu_voltage", t.gpu_voltage), ("gpu_clock", t.gpu_clock), ("gpu_temp", t.gpu_temp), ("busy", t.busy),
                    ("render_busy", t.render_busy), ("media_busy", t.media_busy), ("vram_energy", t.vram_energy), ("vram_voltage", t.vram_voltage), ("vram_clock", t.vram_clock),
                    ("vram_rate", t.vram_rate), ("vram_read", t.vram_read), ("vram_write", t.vram_write), ("vram_temp", t.vram_temp), ("card_energy", t.card_energy),
                    ("gpu_vr_temp", t.gpu_vr_temp), ("vram_vr_temp", t.vram_vr_temp), ("sa_vr_temp", t.sa_vr_temp), ("gpu_effective_clock", t.gpu_effective_clock),
                    ("over_voltage", t.over_voltage), ("power_percent", t.power_percent), ("temp_percent", t.temp_percent), ("vram_read_rate", t.vram_read_rate), ("vram_write_rate", t.vram_write_rate),
                ];
                for (n, i) in all {
                    println!("  {n}: supported {} unit {} type {} = {:?}", i.supported, i.unit, i.kind, number(&i));
                }
                println!("  limits {:?}, fans {:?}, psu {:?}", t.gpu_limits, t.fans.map(|f| (f.supported, f.unit, number(&f))), t.psu.map(|p| (p.supported, p.kind, number(&p.energy), number(&p.voltage))));
            }
            Some(())
        });
        if shown.is_none() {
            println!("no Intel card this library opens");
            return;
        }
        for b in with(|l| Some(l.cards.iter().map(|c| c.bus).collect::<Vec<_>>())).unwrap_or_default() {
            println!("bus {b}: {:?}", bus(b));
        }
        for _ in 0..6 {
            let t = Instant::now();
            let v = live();
            println!("{} ({:?}): {v:?}", chrono::Local::now().format("%H:%M:%S%.3f"), t.elapsed());
            std::thread::sleep(Duration::from_secs(1));
        }
        // closed for a driver install, then opened again
        let swap = close_for_driver_swap();
        let t = Instant::now();
        assert!(live().is_empty(), "read while a driver install holds it closed");
        println!("closed: a read returns in {:?}, ControlLib.dll still loaded: {}", t.elapsed(), unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(&HSTRING::from("ControlLib.dll")) }.is_ok());
        drop(swap);
        println!("open again: {} card(s)", live().len());
    }
}
