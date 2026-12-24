//! CPU temperature, power and power limits through PawnIO (read-only).
//!
//! Intel: digital thermal sensor per core (IA32_THERM_STATUS) and package, TjMax, RAPL energy
//! counters (package / cores / integrated graphics), PL1 / PL2, core VID and the reasons the CPU is
//! holding its clock back. AMD Zen: Tctl and per-CCD temperatures over SMN, package energy MSR.
//! Per-core registers only answer for the core the thread runs on, so the thread is pinned to each
//! core in turn and put back afterwards.

use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;

use crate::clock::{self, Lp};
use crate::ring0::{self, BusLock, Mod, Module};

const IA32_PERF_STATUS: u64 = 0x198;
/// actual clock cycles while in C0 (allowed for reading by PawnIO's IntelMSR module since 2026-01)
const IA32_APERF: u64 = 0xE8;
/// cycles at the base frequency while in C0 (also allowed for reading)
const IA32_MPERF: u64 = 0xE7;
const IA32_THERM_STATUS: u64 = 0x19C;
const TEMPERATURE_TARGET: u64 = 0x1A2;
const PACKAGE_THERM_STATUS: u64 = 0x1B1;
const RAPL_POWER_UNIT: u64 = 0x606;
const PKG_POWER_LIMIT: u64 = 0x610;
const PKG_ENERGY_STATUS: u64 = 0x611;
const PKG_POWER_INFO: u64 = 0x614;
const PP0_ENERGY_STATUS: u64 = 0x639;
const PP1_ENERGY_STATUS: u64 = 0x641;
const PERF_LIMIT_REASONS: u64 = 0x64F;

const AMD_PWR_UNIT: u64 = 0xC001_0299;
const AMD_PKG_ENERGY: u64 = 0xC001_029B;
const AMD_TCTL: u64 = 0x0005_9800;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Vendor {
    Intel,
    Amd,
    Other,
}

pub fn ident() -> (Vendor, u32, u32) {
    let l0 = crate::hw::cpuid(0, 0);
    let v: Vec<u8> = [l0[1], l0[3], l0[2]].iter().flat_map(|r| r.to_le_bytes()).collect();
    let vendor = match &v[..] {
        b"GenuineIntel" => Vendor::Intel,
        b"AuthenticAMD" => Vendor::Amd,
        _ => Vendor::Other,
    };
    let eax = crate::hw::cpuid(1, 0)[0];
    let (base_model, base_family) = (eax >> 4 & 0xF, eax >> 8 & 0xF);
    let family = if base_family == 0xF { base_family + (eax >> 20 & 0xFF) } else { base_family };
    let model = if base_family == 0x6 || base_family == 0xF { ((eax >> 16 & 0xF) << 4) + base_model } else { base_model };
    (vendor, family, model)
}

// ------------------------------------------------------------------ pinning

/// Restores the thread's processor affinity when dropped.
struct Affinity(windows::Win32::System::SystemInformation::GROUP_AFFINITY);

impl Affinity {
    fn save() -> Option<Affinity> {
        use windows::Win32::System::Threading::{GetCurrentThread, GetThreadGroupAffinity};
        let mut a = Default::default();
        unsafe { GetThreadGroupAffinity(GetCurrentThread(), &mut a) }.as_bool().then_some(Affinity(a))
    }
}

impl Drop for Affinity {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
        unsafe {
            let _ = SetThreadGroupAffinity(GetCurrentThread(), &self.0, None);
        }
    }
}

/// Move the calling thread onto `lp` and make sure it really runs there.
fn on(lp: &Lp) -> bool {
    use windows::Win32::System::Threading::GetCurrentProcessorNumber;
    if !clock::pin(lp) {
        return false;
    }
    for _ in 0..4 {
        if lp.group != 0 || unsafe { GetCurrentProcessorNumber() } == lp.bit as u32 {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

/// First logical processor of every physical core.
fn first_lps() -> Vec<Lp> {
    let mut seen = vec![];
    clock::logical()
        .into_iter()
        .filter(|l| {
            let new = !seen.contains(&l.core);
            seen.push(l.core);
            new
        })
        .collect()
}

// ------------------------------------------------------------------ chipset (PCH) temperature

/// The Intel chipset's own temperature sensor, through PawnIO's read-only IntelPCHThermal module
/// (namazso/PawnIO.Modules 0.2.12): on a chipset with a supported LPC/eSPI controller (600 / 700 /
/// 800 series: Z690 is 0x7A84) it maps the PMC's fixed PWRM window and returns the register at
/// 0xFE000000 + 0x1560 (route 2), on older ones the legacy PCI thermal device's BAR0 (route 1). The
/// module refuses to load on other PCs. HWiNFO shows the same sensor as "Intel PCH: PCH Temperature".
/// Checked on the 13900KS's Z690 (2026-12-17, elevated): route 2, raw 0x23F / 0x240 (bit 9 set,
/// bits 8:0 = 63 / 64 °C) against HWiNFO's 64 °C on the same PC.
pub struct PchThermal {
    m: Arc<Module>,
}

impl PchThermal {
    pub fn open() -> Result<PchThermal, String> {
        if ident().0 != Vendor::Intel {
            return Err("-".into());
        }
        let m = ring0::module(Mod::IntelPchThermal)?;
        let p = PchThermal { m };
        p.read().map(|_| p).ok_or_else(|| tr!("芯片组温度读数不在合理范围内"))
    }

    pub fn read(&self) -> Option<f64> {
        let v = self.m.call("ioctl_read_raw", &[], 2).ok()?;
        pch_decode(v[0], v[1])
    }

    /// raw register and route, for the live test
    #[cfg(test)]
    pub fn raw(&self) -> Option<(u64, u64)> {
        self.m.call("ioctl_read_raw", &[], 2).ok().map(|v| (v[0], v[1]))
    }
}

/// Route 1 (legacy PCI thermal device, Linux intel_pch_thermal): bits 8:0 in half degrees from
/// −50 °C. Route 2 (the PMC's thermal registers, coreboot's "thermal behind PMC", whose trip points
/// are whole °C in 9-bit fields): bits 8:0 in °C, checked on Z690 (the half-degree decoding would
/// give −18 °C there). Anything outside 0–125 °C is not a reading.
pub(crate) fn pch_decode(raw: u64, route: u64) -> Option<f64> {
    let t = match route {
        1 => (raw & 0x1FF) as f64 / 2.0 - 50.0,
        2 => (raw & 0x1FF) as f64,
        _ => return None,
    };
    (t > 0.0 && t <= 125.0).then_some(t)
}

// ------------------------------------------------------------------ live readings

#[derive(Serialize, Clone, Debug, Default)]
pub struct CoreTemp {
    pub core: u32,
    pub kind: String,
    pub temp: f64,
    /// at or above the throttle temperature right now
    pub hot: bool,
    /// multiplier the core reports right now (IA32_PERF_STATUS[15:8]), 0 = unknown.
    /// × bus clock this is what HWiNFO and others show as "Core Clock".
    pub ratio: u32,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CpuNow {
    pub package_temp: Option<f64>,
    pub cores: Vec<CoreTemp>,
    /// AMD: Tctl and one value per CCD
    pub tctl: Option<f64>,
    pub ccds: Vec<f64>,
    pub package_power: Option<f64>,
    pub cores_power: Option<f64>,
    pub gt_power: Option<f64>,
    /// Intel integrated graphics (MCHBAR PP1_TEMPERATURE), only where that register is checked
    pub gt_temp: Option<f64>,
    pub vid: Option<f64>,
    /// active reasons the CPU is held below its maximum clock (Intel)
    pub limits: Vec<String>,
    pub tjmax: Option<f64>,
}

/// Tctl in °C from SMN 0x59800. Bit 19 set, or bits 17:16 both set, means a range that starts 49 °C
/// lower (Linux k10temp: ZEN_CUR_TEMP_RANGE_SEL_MASK, ZEN_CUR_TEMP_TJ_SEL_MASK).
fn amd_tctl(v: u64) -> f64 {
    let t = (v >> 21 & 0x7FF) as f64 * 0.125;
    if v & 0x80000 != 0 || v & 0x30000 == 0x30000 { t - 49.0 } else { t }
}

struct Energy {
    msr: u64,
    last: Option<(u64, Instant)>,
}

impl Energy {
    fn new(msr: u64) -> Self {
        Energy { msr, last: None }
    }
    /// Watts since the previous reading (32-bit counter, wraps). `now` is when `raw` was read.
    fn watts(&mut self, raw: u64, now: Instant, unit: f64) -> Option<f64> {
        let raw = raw & 0xFFFF_FFFF;
        let w = self.last.and_then(|(r0, t0)| {
            let dt = now.duration_since(t0).as_secs_f64();
            // after sleep the counter may have started over, which looks like a wrap of hundreds of
            // watts: a long gap only gives a new starting point (samples come every second)
            if !(0.05..=10.0).contains(&dt) {
                return None;
            }
            let d = raw.wrapping_sub(r0) & 0xFFFF_FFFF;
            Some(d as f64 * unit / dt)
        });
        self.last = Some((raw, now));
        w.filter(|x| x.is_finite() && *x >= 0.0 && *x < 2000.0)
    }
}

pub struct CpuMon {
    vendor: Vendor,
    m: Arc<Module>,
    cores: Vec<(Lp, f64)>, // first LP of each core, its TjMax
    energy_unit: f64,
    pkg: Energy,
    pp0: Energy,
    pp1: Energy,
    /// Intel: MCHBAR module for the integrated graphics temperature (`gt_temp_checked`)
    mch: Option<Arc<Module>>,
    // AMD
    single_die: bool,
    ccd_base: u64,
    /// how many CCD temperature registers to look at (0 = this model has none we know of)
    ccds: u64,
    tctl_offset: f64,
}

/// SMN address of the first per-CCD temperature register and how many there can be, as Linux
/// k10temp picks them (ZEN_REPORTED_TEMP_CTRL_BASE 0x59800 + offset 0x154 / 0x300 / 0x308).
/// None: k10temp reads no CCD temperatures on that model, so neither do we.
pub(crate) fn amd_ccd(family: u32, model: u32) -> Option<(u64, u64)> {
    match (family, model) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => Some((0x5_9954, 4)),        // Zen, Zen+ (incl. Raven Ridge / Picasso)
        (0x17, 0x31 | 0x60 | 0x68 | 0x71) => Some((0x5_9954, 8)),        // Castle Peak, Renoir, Lucienne, Matisse
        (0x17, 0xA0..=0xAF) => Some((0x5_9B00, 8)),                      // Mendocino
        (0x19, 0x00 | 0x01 | 0x08 | 0x21 | 0x50..=0x5F) => Some((0x5_9954, 8)), // Milan, Chagall, Vermeer, Cezanne
        (0x19, 0x10..=0x1F | 0xA0..=0xAF) => Some((0x5_9B00, 12)),       // Genoa, Bergamo / Siena
        (0x19, 0x40..=0x4F) => Some((0x5_9B00, 8)),                      // Rembrandt
        (0x19, 0x60..=0x7F) => Some((0x5_9B08, 8)),                      // Raphael, Phoenix
        (0x1A, 0x40..=0x4F) => Some((0x5_9B08, 8)),                      // Zen 5 desktop (Granite Ridge)
        _ => None,
    }
}

/// One die for cores, graphics and I/O (APUs: Raven Ridge … Phoenix, Strix Point): what k10temp calls
/// "Tccd1" there is the core complex, not a separate chiplet.
pub(crate) fn amd_single_die(family: u32, model: u32) -> bool {
    matches!(
        (family, model),
        (0x17, 0x11 | 0x18 | 0x20..=0x2F | 0x60..=0x6F | 0x90..=0x9F | 0xA0..=0xAF) | (0x19, 0x40..=0x5F | 0x74..=0x7F) | (0x1A, 0x20..=0x2F | 0x60..=0x6F) // not Strix Halo (0x70): that one has CCDs
    )
}

/// DDR5 memory controllers (UMC layout of Zen 4 / Rembrandt and later); same model ranges as amd_ccd.
pub(crate) fn amd_ddr5(family: u32, model: u32) -> bool {
    matches!((family, model), (0x19, 0x10..=0x1F | 0x40..=0x4F | 0x60..=0x7F | 0xA0..=0xAF) | (0x1A, _))
}

/// MCHBAR temperatures in whole °C: package 0x5978, IA cores 0x597C, graphics 0x5980.
const MCH_PKG_TEMPERATURE: u64 = 0x5978;
const MCH_PP1_TEMPERATURE: u64 = 0x5980;

/// Where MCHBAR 0x5980 is known to be the integrated graphics temperature. Tiger Lake-H (AERO 15,
/// 2026-12-17): idle 46–48 °C, 55–60 °C under a WebGL load on the UHD Graphics while the IA cores
/// stayed at 45–48 °C (0x597C), within 1 °C of HWiNFO 8.60 "CPU GT Cores (Graphics)". Raptor Lake
/// (13900KS, 2026-12-17, elevated, `live_mch_poll` every 250 ms for 12 s): 0x5980 read 42–44 °C
/// while HWiNFO 8.60's "CPU GT Cores (Graphics)" showed 42–46 °C, with the package at 56–75 °C;
/// there 0x5978 and 0x597C both follow the package. That board switches the iGPU off (no graphics
/// load to try), and the sensor still reads, so the monitor shows it only when Windows has the
/// integrated graphics (`system::intel_igpu_present`). Other generations: compare the diagnostics
/// file's MCHBAR 0x5978–0x5980 with HWiNFO first.
fn gt_temp_checked(family: u32, model: u32) -> bool {
    family == 6 && matches!(model, 0x8C | 0x8D | 0xB7)
}

fn gt_temp(raw: u64, tjmax: f64) -> Option<f64> {
    let t = (raw & 0xFF) as f64;
    (t > 0.0 && t <= tjmax + 5.0).then_some(t)
}

fn limit_names(v: u64) -> Vec<String> {
    let mut out = vec![];
    for (bit, name) in [
        (1, tk!("温度墙（过热降频）")),
        (0, tk!("PROCHOT 信号（主板或供电要求降频）")),
        (6, tk!("供电模块过热")),
        (7, tk!("供电电流上限（VR TDC）")),
        (8, tk!("电流/电气限制（ICCMax / EDP）")),
        (10, tk!("长时功耗墙 PL1")),
        (11, tk!("短时功耗墙 PL2")),
        (5, tk!("平均温度限制")),
        (4, tk!("驻留状态调节")),
        (13, tk!("睿频切换限制")),
        // Thermal Velocity Boost (i9): the top bins only while the chip is cool. Not a throttle below
        // the turbo table, but on the 13900KS (2026-12-17, live_tvb_watch) it took the P-cores from
        // ratio 58–60 to 54–55 whenever the package was above ~60 °C, while this row said "not
        // limited". Bit 12 (max turbo limit: at the table's ratio) stays hidden.
        (14, tk!("温度加速暂停（偏热时不给最高几档频率）")),
    ] {
        if v >> bit & 1 == 1 {
            out.push(crate::i18n::t(name));
        }
    }
    out
}

impl CpuMon {
    pub fn new() -> Result<CpuMon, String> {
        let (vendor, family, model) = ident();
        let lps = first_lps();
        if lps.is_empty() {
            return Err(tr!("读不到处理器拓扑"));
        }
        match vendor {
            Vendor::Intel => {
                let m = ring0::module(Mod::IntelMsr)?;
                let units = m.call1("ioctl_read_msr", &[RAPL_POWER_UNIT]).unwrap_or(0);
                let energy_unit = if units != 0 { 1.0 / (1u64 << (units >> 8 & 0x1F)) as f64 } else { 0.0 };
                let mut cores = vec![];
                {
                    let _restore = Affinity::save();
                    for lp in &lps {
                        if !on(lp) {
                            continue;
                        }
                        let t = m.call1("ioctl_read_msr", &[TEMPERATURE_TARGET]).map(|v| (v >> 16 & 0xFF) as f64).unwrap_or(0.0);
                        cores.push((lp.clone(), if t >= 60.0 && t <= 130.0 { t } else { 100.0 }));
                    }
                }
                if cores.is_empty() {
                    return Err(tr!("没法把线程固定到各个核心上"));
                }
                Ok(CpuMon {
                    vendor,
                    m,
                    cores,
                    energy_unit,
                    pkg: Energy::new(PKG_ENERGY_STATUS),
                    pp0: Energy::new(PP0_ENERGY_STATUS),
                    pp1: Energy::new(PP1_ENERGY_STATUS),
                    mch: if gt_temp_checked(family, model) && crate::system::intel_igpu_present() { ring0::module(Mod::IntelMchbar).ok() } else { None },
                    single_die: false,
                    ccd_base: 0,
                    ccds: 0,
                    tctl_offset: 0.0,
                })
            }
            Vendor::Amd => {
                if !(0x17..=0x1A).contains(&family) {
                    return Err(tr!("只支持锐龙（Zen）系列处理器"));
                }
                let m = ring0::module(Mod::AmdFam17)?;
                let units = m.call1("ioctl_read_msr", &[AMD_PWR_UNIT]).unwrap_or(0);
                let energy_unit = if units != 0 { 1.0 / (1u64 << (units >> 8 & 0x1F)) as f64 } else { 0.0 };
                let name = crate::hw::cpu(&[]).name.to_uppercase();
                // first-generation X models report Tctl with a fixed offset over the real die temperature
                let tctl_offset = if ["1600X", "1700X", "1800X"].iter().any(|x| name.contains(x)) {
                    20.0
                } else if name.contains("2700X") {
                    10.0
                } else if name.contains("THREADRIPPER 19") || name.contains("THREADRIPPER 29") {
                    27.0
                } else {
                    0.0
                };
                let (ccd_base, ccds) = amd_ccd(family, model).unwrap_or((0, 0));
                Ok(CpuMon {
                    vendor,
                    m,
                    cores: lps.into_iter().map(|l| (l, 0.0)).collect(),
                    energy_unit,
                    pkg: Energy::new(AMD_PKG_ENERGY),
                    pp0: Energy::new(0),
                    pp1: Energy::new(0),
                    mch: None,
                    single_die: amd_single_die(family, model),
                    ccd_base,
                    ccds,
                    tctl_offset,
                })
            }
            Vendor::Other => Err(tr!("不认识这个处理器厂商")),
        }
    }

    fn msr(&self, reg: u64) -> Option<u64> {
        self.m.call1("ioctl_read_msr", &[reg]).ok()
    }

    fn smn(&self, addr: u64) -> Option<u32> {
        // SMN goes through a PCI index/data pair that other tools use too: never without the mutex
        let _l = BusLock::take(ring0::LOCK_PCI, 200)?;
        self.m.call1("ioctl_read_smn", &[addr]).ok().map(|v| v as u32)
    }

    /// AMD APU with cores, graphics and I/O on one die (no separate CCDs).
    pub fn single_die(&self) -> bool {
        self.single_die
    }

    pub fn is_intel(&self) -> bool {
        self.vendor == Vendor::Intel
    }

    pub fn sample(&mut self) -> CpuNow {
        match self.vendor {
            Vendor::Intel => self.sample_intel(),
            Vendor::Amd => self.sample_amd(),
            Vendor::Other => CpuNow::default(),
        }
    }

    fn sample_intel(&mut self) -> CpuNow {
        let mut n = CpuNow { tjmax: self.cores.first().map(|c| c.1), ..Default::default() };
        let mut pkg_raw = None;
        let mut pp0_raw = None;
        let mut pp1_raw = None;
        {
            let _restore = Affinity::save();
            for (i, (lp, tj)) in self.cores.iter().enumerate() {
                if !on(lp) {
                    continue;
                }
                let perf = self.msr(IA32_PERF_STATUS);
                let ratio = perf.map(|v| (v >> 8 & 0xFF) as u32).unwrap_or(0);
                // All cores share one supply rail, which follows the highest request: show the
                // highest VID of all cores (core 0 alone swings with whatever it is doing).
                if let Some(v) = perf {
                    let vid = (v >> 32 & 0xFFFF) as f64 / 8192.0;
                    if vid > 0.2 && vid < 2.0 && n.vid.is_none_or(|m| vid > m) {
                        n.vid = Some(vid);
                    }
                }
                if let Some(v) = self.msr(IA32_THERM_STATUS) {
                    if v >> 31 & 1 == 1 {
                        n.cores.push(CoreTemp { core: lp.core, kind: lp.kind.clone(), temp: tj - (v >> 16 & 0x7F) as f64, hot: v & 1 == 1, ratio });
                    }
                }
                if i == 0 {
                    if let Some(v) = self.msr(PACKAGE_THERM_STATUS) {
                        n.package_temp = Some(tj - (v >> 16 & 0x7F) as f64);
                    }
                    pkg_raw = self.msr(self.pkg.msr).map(|r| (r, Instant::now()));
                    pp0_raw = self.msr(self.pp0.msr).map(|r| (r, Instant::now()));
                    pp1_raw = self.msr(self.pp1.msr).map(|r| (r, Instant::now()));
                    if let Some(v) = self.msr(PERF_LIMIT_REASONS) {
                        n.limits = limit_names(v);
                    }
                }
            }
        }
        let u = self.energy_unit;
        if u > 0.0 {
            n.package_power = pkg_raw.and_then(|(r, t)| self.pkg.watts(r, t, u));
            n.cores_power = pp0_raw.and_then(|(r, t)| self.pp0.watts(r, t, u));
            n.gt_power = pp1_raw.and_then(|(r, t)| self.pp1.watts(r, t, u));
        }
        if let Some(m) = &self.mch {
            n.gt_temp = m.call1("ioctl_read_dword", &[MCH_PP1_TEMPERATURE]).ok().and_then(|v| gt_temp(v, n.tjmax.unwrap_or(100.0)));
        }
        n
    }

    fn sample_amd(&mut self) -> CpuNow {
        let mut n = CpuNow::default();
        if let Some(v) = self.smn(AMD_TCTL) {
            let t = amd_tctl(v as u64);
            if t > -20.0 && t < 150.0 {
                n.tctl = Some(t);
                n.package_temp = Some(t - self.tctl_offset);
            }
        }
        for i in 0..self.ccds {
            let Some(v) = self.smn(self.ccd_base + i * 4) else { break };
            if v & 0x800 != 0 {
                let t = (v & 0x7FF) as f64 * 0.125 - 49.0;
                if t > -20.0 && t < 150.0 {
                    n.ccds.push(t);
                }
            }
        }
        if self.energy_unit > 0.0 {
            let u = self.energy_unit;
            n.package_power = self.msr(AMD_PKG_ENERGY).and_then(|r| self.pkg.watts(r, Instant::now(), u));
        }
        n
    }
}

// ------------------------------------------------------------------ static info (hardware page)

#[derive(Serialize, Clone, Debug, Default)]
pub struct PowerInfo {
    pub tjmax: Option<f64>,
    /// TCC activation offset (°C below TjMax where throttling starts)
    pub tcc_offset: Option<u32>,
    pub pl1: Option<f64>,
    pub pl1_on: bool,
    pub pl2: Option<f64>,
    pub pl2_on: bool,
    /// PL1 time window, seconds
    pub tau: Option<f64>,
    pub locked: bool,
    /// thermal design power the CPU reports (PKG_POWER_INFO)
    pub tdp: Option<f64>,
    /// the same limits in the memory-mapped copy (the lower of the two applies)
    pub mmio_pl1: Option<f64>,
    pub mmio_pl2: Option<f64>,
    /// turbo multipliers the BIOS allows (MSR_TURBO_RATIO_LIMIT, highest first: few busy cores → many);
    /// on hybrid CPUs these are the P-cores and `e_turbo_ratios` (0x650) the E-cores
    pub turbo_ratios: Vec<u32>,
    pub e_turbo_ratios: Vec<u32>,
    /// base (non-turbo) multiplier, MSR_PLATFORM_INFO[15:8]
    pub base_ratio: Option<u32>,
}

const PLATFORM_INFO: u64 = 0xCE;
const TURBO_RATIO_LIMIT: u64 = 0x1AD;
const SECONDARY_TURBO_RATIO_LIMIT: u64 = 0x650;

/// Intel hybrid CPU (P-cores + E-cores): CPUID.07H:EDX[15].
fn ident_hybrid() -> bool {
    crate::hw::cpuid(7, 0)[3] >> 15 & 1 == 1
}

/// The bus clock `measure_bclk` found, once it has run (MHz × 1000; 0 = not measured).
static MEASURED_BCLK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(Serialize, Clone, Debug, Default)]
pub struct Bclk {
    /// MHz, the average over each measurement (spread spectrum lowers it)
    pub mhz: f64,
    /// highest minus lowest of the measurements that agreed, MHz
    pub spread: f64,
    pub samples: u32,
}

/// The bus (reference) clock as it really runs, not the nominal 100 MHz. On Intel since Skylake the
/// time-stamp counter runs from the crystal (CPUID 15h: 13900KS 38.4 MHz × 166 / 2 = 3187.2 MHz,
/// which Windows' timer agrees with to 0.2 ppm), while a core runs multiplier × bus clock. So a
/// core's actual cycles (APERF) against the TSC while it is kept busy, divided by the multiplier it
/// reports (IA32_PERF_STATUS [15:8]) before and after, is the bus clock itself; with spread spectrum
/// on, the clock swings below 100 MHz and the average drops (0.5 % down-spread: about 99.75 MHz),
/// which is what HWiNFO's "Bus Clock" shows. Windows' own counters can't tell: its MPERF ticks
/// against the nominal 3200 MHz. Without the driver, the measured clock divided by a guessed
/// multiplier scatters between 99.0 and 99.9 MHz on that PC (live_bclk_cores). MPERF tells which
/// measurements to trust (`bclk_values`). Reads only.
///
/// Each core is measured in a row of short stretches (`BCLK_STRETCHES` of about 2 ms), because a core
/// may change its multiplier every few milliseconds. On an i7-11800H laptop (AERO 15, 2026-12-23,
/// elevated) cores that said 46 before and after 25 ms had averaged 45.7–45.9: one stretch of 25 ms a
/// core gave no result 20 times out of 20, and the hardware page showed 99.77 and 99.83 MHz, from the
/// three of them that happened to pass. A quarter of the 2-ms stretches there held their multiplier, and
/// three ways agree on the bus clock: APERF by the multiplier 99.769 MHz, MPERF by the base multiplier
/// 99.770 (the same in every stretch on every core), and the add chain alone, without the driver,
/// 99.770 at most (an interrupt in between only lowers it).
pub fn measure_bclk() -> Result<Bclk, String> {
    let (vendor, family, _) = ident();
    let l15 = crate::hw::cpuid(0, 0)[0].checked_sub(0x15).map(|_| crate::hw::cpuid(0x15, 0));
    // a crystal-driven TSC: before Skylake the TSC ran from the bus clock itself
    if vendor != Vendor::Intel || family != 6 || !l15.is_some_and(|l| l[0] > 0 && l[1] > 0) {
        return Err(tr!("只有 6 代及以后的 Intel 处理器能这样测外频"));
    }
    let m = ring0::module(Mod::IntelMsr)?;
    let hz = tsc_rate(l15.unwrap_or_default(), clock::tsc_hz());
    if hz <= 0.0 {
        return Err(tr!("读不到时间戳计数器的频率"));
    }
    let base = m.call1("ioctl_read_msr", &[PLATFORM_INFO]).map(|v| (v >> 8 & 0xFF) as f64).unwrap_or(0.0);
    if base < 8.0 {
        return Err(tr!("读不到处理器的基础倍频"));
    }
    let lps = bclk_cores(&first_lps());
    let reads: Vec<BclkRead> = std::thread::spawn(move || {
        let _keep = Affinity::save();
        let rd = |r: u64| m.call1("ioctl_read_msr", &[r]).ok();
        // the multiplier and the three counts; the TSC in the middle of the two driver calls (about 2 µs
        // each), so that it moves over the same time as both
        let edge = || {
            let ratio = (rd(IA32_PERF_STATUS)? >> 8 & 0xFF) as f64;
            let mperf = rd(IA32_MPERF)?;
            let tsc = clock::rdtsc();
            Some((ratio, mperf, tsc, rd(IA32_APERF)?))
        };
        let mut out = vec![];
        for lp in &lps {
            if !on(lp) {
                continue;
            }
            // ramp the core up, then the stretches of work, one after another
            let w = std::time::Instant::now();
            while w.elapsed() < std::time::Duration::from_millis(5) {
                std::hint::black_box(clock::chain(2000));
            }
            let mut last = edge();
            for _ in 0..BCLK_STRETCHES {
                std::hint::black_box(clock::chain(BCLK_ITERS));
                let now = edge();
                if let (Some((ratio, m0, t0, a0)), Some((ratio_after, m1, t1, a1))) = (last, now) {
                    out.push(BclkRead { ratio, ratio_after, aperf: a1.wrapping_sub(a0), mperf: m1.wrapping_sub(m0), tsc: t1.wrapping_sub(t0) });
                }
                last = now;
            }
        }
        out
    })
    .join()
    .unwrap_or_default();
    let b = settle_bclk(&mut bclk_values(&reads, base, hz)).filter(|b| b.samples >= BCLK_AGREE).ok_or_else(|| tr!("测出来的数对不上（核心倍频一直在变），没法给出外频"))?;
    MEASURED_BCLK.store((b.mhz * 1000.0).round() as u32, std::sync::atomic::Ordering::Relaxed);
    Ok(b)
}

/// Stretches of work on each core, and their length: 9 million cycles, about 2 ms.
const BCLK_STRETCHES: usize = 12;
const BCLK_ITERS: u64 = 72_000;
/// So many stretches must agree. Out of a hundred a few agree by chance, and showing no bus clock is
/// better than a wrong one. On the i7-11800H 9 to 32 of 96 did in 59 of 60 runs (99.76–99.78 MHz); the
/// other run, while the PC was compiling, gave no result.
const BCLK_AGREE: u32 = 8;

/// The TSC's rate in Hz: the crystal times its ratio, from CPUID 15h, where the CPU names its crystal;
/// else as measured against Windows' timer. That measurement is off when something else gets the CPU at
/// its start or end, as while the start-up scans run: 0.1 ms of it moves the bus clock by 0.12 MHz.
fn tsc_rate([den, num, crystal, _]: [u32; 4], measured: f64) -> f64 {
    let exact = if den > 0 { crystal as f64 * num as f64 / den as f64 } else { 0.0 };
    // a hypervisor may scale the TSC without saying so there
    if exact > 0.0 && (exact / measured - 1.0).abs() < 0.01 { exact } else { measured }
}

/// One core's counts over one stretch of work: the multiplier it reported before and after, and
/// how far APERF, MPERF and the TSC moved.
#[derive(Clone, Copy, Debug)]
struct BclkRead {
    ratio: f64,
    ratio_after: f64,
    aperf: u64,
    mperf: u64,
    tsc: u64,
}

/// The bus clock from each measurement that can be trusted, in MHz: APERF against the TSC divided
/// by the multiplier. Left out:
/// - the multiplier changed in between: different before and after, or APERF / MPERF × the base
///   multiplier (Intel: actual against base frequency while running, i.e. the average multiplier)
///   more than 0.1 % off it. Reading it before and after misses a change and back: on the 13900KS
///   (2026-12-17, elevated) three E-cores of one four-core cluster dropped below 46 for part of a
///   stretch together and agreed on 99.71 MHz, which would have read as spread spectrum, while
///   five other runs gave 99.98–99.99 MHz; P-cores at 55 went to 58 and back (100.4–100.6).
/// - the core stopped for a moment (APERF and MPERF both stand still then, the TSC doesn't): MPERF
///   against the TSC more than 0.03 % below the usual value of the run (1.00421–1.00436 on every
///   core there, P or E, whatever the multiplier).
fn bclk_values(reads: &[BclkRead], base: f64, tsc_hz: f64) -> Vec<f64> {
    let held: Vec<&BclkRead> = reads
        .iter()
        .filter(|r| r.ratio >= 8.0 && r.ratio == r.ratio_after && r.tsc > 0 && r.mperf > 0)
        .filter(|r| (r.aperf as f64 / r.mperf as f64 * base / r.ratio - 1.0).abs() <= 1e-3)
        .collect();
    let mut busy: Vec<f64> = held.iter().map(|r| r.mperf as f64 / r.tsc as f64).collect();
    busy.sort_by(|a, b| a.total_cmp(b));
    let Some(&usual) = busy.get(busy.len() / 2) else { return vec![] };
    held.iter()
        .filter(|r| r.mperf as f64 / r.tsc as f64 >= usual * (1.0 - 3e-4))
        .map(|r| r.aperf as f64 / r.tsc as f64 * tsc_hz / r.ratio / 1e6)
        .filter(|mhz| (80.0..=150.0).contains(mhz))
        .collect()
}

/// The cores `measure_bclk` measures: up to 8, on hybrid CPUs up to 6 of each core type. The
/// 13900KS's P-cores change their multiplier (54–58: Thermal Velocity Boost and the number of busy
/// cores) within most 25-ms windows, so the first 8 cores, all P-cores there, rarely gave three
/// measurements that agreed; its E-cores hold 46.
fn bclk_cores(lps: &[Lp]) -> Vec<Lp> {
    if lps.iter().any(|l| !l.kind.is_empty()) {
        let mut out: Vec<Lp> = lps.iter().filter(|l| l.kind == "P").take(6).cloned().collect();
        out.extend(lps.iter().filter(|l| l.kind != "P").take(6).cloned());
        out
    } else {
        lps.iter().take(8).cloned().collect()
    }
}

/// The measurements that agree: the most of them within 0.05 MHz of each other, at least three. A
/// core that changes its multiplier in between, or idles for a moment, reads off to either side and
/// the values scatter, while the cores that held their multiplier land in one narrow band. On a tie
/// the higher band: a core reads low far more often than high (a raised multiplier is mostly caught
/// by reading it before and after). 13900KS (2026-12-17, elevated, HWiNFO 8.60 showing 100.000):
/// P-cores 99.80 / 99.88 / 100.61 with the rest changing their multiplier, E-cores 99.58–100.00 with
/// seven of them between 99.96 and 100.00; the median ± 0.1 MHz this replaced saw only P-cores there
/// and gave up.
fn settle_bclk(v: &mut [f64]) -> Option<Bclk> {
    const BAND: f64 = 0.05;
    v.sort_by(|a, b| a.total_cmp(b));
    let mut best = (0, 0);
    for i in 0..v.len() {
        let end = i + v[i..].iter().take_while(|x| **x - v[i] <= BAND).count();
        if end - i >= best.1 - best.0 {
            best = (i, end);
        }
    }
    let near = &v[best.0..best.1];
    if near.len() < 3 {
        return None;
    }
    let mhz = near.iter().sum::<f64>() / near.len() as f64;
    let spread = near.last()? - near.first()?;
    Some(Bclk { mhz, spread, samples: near.len() as u32 })
}

/// Bus (reference) clock in MHz: as measured once `measure_bclk` ran, else from CPUID.16H:ECX, else
/// 100 MHz.
pub fn bus_mhz() -> f64 {
    let measured = MEASURED_BCLK.load(std::sync::atomic::Ordering::Relaxed);
    if measured > 0 {
        return measured as f64 / 1000.0;
    }
    let max_leaf = crate::hw::cpuid(0, 0)[0];
    let b = if max_leaf >= 0x16 { crate::hw::cpuid(0x16, 0)[2] & 0xFFFF } else { 0 };
    if (50..=200).contains(&b) { b as f64 } else { 100.0 }
}

/// The eight ratio bytes of a turbo-ratio-limit MSR, zeros dropped.
fn ratio_bytes(v: u64) -> Vec<u32> {
    (0..8).map(|i| (v >> (i * 8) & 0xFF) as u32).filter(|r| *r > 0).collect()
}

pub fn power_info() -> Result<PowerInfo, String> {
    let (vendor, _, _) = ident();
    if vendor != Vendor::Intel {
        return Err(tr!("功耗墙读取目前只支持 Intel"));
    }
    let m = ring0::module(Mod::IntelMsr)?;
    let rd = |r: u64| m.call1("ioctl_read_msr", &[r]).ok();
    let units = rd(RAPL_POWER_UNIT).ok_or_else(|| tr!("读不到功耗单位"))?;
    let regs = PowerRegs {
        units,
        temp_target: rd(TEMPERATURE_TARGET),
        limit: rd(PKG_POWER_LIMIT),
        info: rd(PKG_POWER_INFO),
        platform: rd(PLATFORM_INFO),
        turbo: rd(TURBO_RATIO_LIMIT),
        e_turbo: if ident_hybrid() { rd(SECONDARY_TURBO_RATIO_LIMIT) } else { None },
        mmio: ring0::module(Mod::IntelMchbar).ok().and_then(|mm| mm.call1("ioctl_read_qword", &[0x59A0]).ok()),
    };
    Ok(decode_power(&regs))
}

/// The raw registers behind `PowerInfo` (None: not readable, or not an Intel hybrid CPU for `e_turbo`).
#[derive(Default)]
struct PowerRegs {
    /// RAPL_POWER_UNIT 0x606
    units: u64,
    /// TEMPERATURE_TARGET 0x1A2
    temp_target: Option<u64>,
    /// PKG_POWER_LIMIT 0x610
    limit: Option<u64>,
    /// PKG_POWER_INFO 0x614
    info: Option<u64>,
    /// PLATFORM_INFO 0xCE
    platform: Option<u64>,
    /// TURBO_RATIO_LIMIT 0x1AD
    turbo: Option<u64>,
    /// SECONDARY_TURBO_RATIO_LIMIT 0x650
    e_turbo: Option<u64>,
    /// MCHBAR + 0x59A0
    mmio: Option<u64>,
}

fn decode_power(r: &PowerRegs) -> PowerInfo {
    let pu = 1.0 / (1u64 << (r.units & 0xF)) as f64;
    let tu = 1.0 / (1u64 << (r.units >> 16 & 0xF)) as f64;
    let mut p = PowerInfo::default();
    if let Some(t) = r.temp_target {
        p.tjmax = Some((t >> 16 & 0xFF) as f64);
        p.tcc_offset = Some((t >> 24 & 0x3F) as u32);
    }
    if let Some(v) = r.limit {
        p.pl1 = Some((v & 0x7FFF) as f64 * pu);
        p.pl1_on = v >> 15 & 1 == 1;
        p.pl2 = Some((v >> 32 & 0x7FFF) as f64 * pu);
        p.pl2_on = v >> 47 & 1 == 1;
        let y = (v >> 17 & 0x1F) as i32;
        let z = (v >> 22 & 0x3) as f64;
        p.tau = Some(2f64.powi(y) * (1.0 + z / 4.0) * tu);
        p.locked = v >> 63 & 1 == 1;
    }
    if let Some(v) = r.info {
        let t = (v & 0x7FFF) as f64 * pu;
        if t > 0.0 {
            p.tdp = Some(t);
        }
    }
    if let Some(v) = r.platform {
        let b = (v >> 8 & 0xFF) as u32;
        p.base_ratio = (b > 0).then_some(b);
    }
    p.turbo_ratios = r.turbo.map(ratio_bytes).unwrap_or_default();
    p.e_turbo_ratios = r.e_turbo.map(ratio_bytes).unwrap_or_default();
    if let Some(v) = r.mmio {
        (p.mmio_pl1, p.mmio_pl2) = mmio_limits(v, pu);
    }
    p
}

/// The second set of package limits in MCHBAR+0x59A0 (same layout as MSR 0x610). A limit counts
/// only with its enable bit set: this PC reads 0 W with the enable bits clear, which means "not used".
fn mmio_limits(v: u64, pu: f64) -> (Option<f64>, Option<f64>) {
    if v == u64::MAX {
        return (None, None);
    }
    let one = |w: u64, on: u64| (v >> on & 1 == 1 && w > 0).then(|| w as f64 * pu);
    (one(v & 0x7FFF, 15), one(v >> 32 & 0x7FFF, 47))
}

// ------------------------------------------------------------------ diagnostics

pub fn dump() -> String {
    let (vendor, family, model) = ident();
    let mut r = format!("vendor={vendor:?} family={family:X}h model={model:X}h\n");
    match vendor {
        Vendor::Intel => {
            let m = match ring0::module(Mod::IntelMsr) {
                Ok(m) => m,
                Err(e) => return r + &e + "\n",
            };
            // 0x601 = MSR_VR_CURRENT_CONFIG (IccMax in [12:0], 1/8 A): not shown anywhere, because it read
            // nothing on the 13900KS with VBS on; here to see what other PCs give
            for reg in [RAPL_POWER_UNIT, PKG_POWER_LIMIT, PKG_POWER_INFO, TEMPERATURE_TARGET, PACKAGE_THERM_STATUS, PKG_ENERGY_STATUS, PP0_ENERGY_STATUS, PP1_ENERGY_STATUS, IA32_PERF_STATUS, PERF_LIMIT_REASONS, PLATFORM_INFO, TURBO_RATIO_LIMIT, SECONDARY_TURBO_RATIO_LIMIT, 0x601, 0xE7, IA32_APERF] {
                match m.call1("ioctl_read_msr", &[reg]) {
                    Ok(v) => r.push_str(&format!("MSR {reg:#05X} = {v:#018X}\n")),
                    Err(c) => r.push_str(&format!("MSR {reg:#05X} : {}\n", ring0::err_text(c))),
                }
            }
            let _restore = Affinity::save();
            for lp in first_lps() {
                if !on(&lp) {
                    r.push_str(&format!("core {} : pin failed\n", lp.core));
                    continue;
                }
                let t = m.call1("ioctl_read_msr", &[IA32_THERM_STATUS]).unwrap_or(0);
                let tt = m.call1("ioctl_read_msr", &[TEMPERATURE_TARGET]).unwrap_or(0);
                let ps = m.call1("ioctl_read_msr", &[IA32_PERF_STATUS]).unwrap_or(0);
                r.push_str(&format!("core {:>2} {} LP{:>2}: THERM_STATUS={t:#010X} TEMP_TARGET={tt:#010X} PERF_STATUS={ps:#018X}\n", lp.core, lp.kind, lp.id));
            }
            // the bus clock as it runs (spread spectrum lowers it), against the TSC from CPUID 15h
            let l15 = crate::hw::cpuid(0x15, 0);
            r.push_str(&format!("CPUID 15h = {:?}, TSC {:.4} MHz\n", &l15[..3], clock::tsc_hz() / 1e6));
            match measure_bclk() {
                Ok(b) => r.push_str(&format!("measured BCLK {:.4} MHz (spread {:.4} MHz, {} samples)\n", b.mhz, b.spread, b.samples)),
                Err(e) => r.push_str(&format!("measured BCLK : {e}\n")),
            }
            if let Ok(mm) = ring0::module(Mod::IntelMchbar) {
                match mm.call1("ioctl_read_qword", &[0x59A0]) {
                    Ok(v) => r.push_str(&format!("MCHBAR 0x59A0 (PL MMIO) = {v:#018X}\n")),
                    Err(c) => r.push_str(&format!("MCHBAR 0x59A0 : {}\n", ring0::err_text(c))),
                }
                // package / IA cores / graphics temperature in °C (checked on Tiger Lake and Raptor Lake)
                for o in [MCH_PKG_TEMPERATURE, MCH_PKG_TEMPERATURE + 4, MCH_PP1_TEMPERATURE] {
                    match mm.call1("ioctl_read_dword", &[o]) {
                        Ok(v) => r.push_str(&format!("MCHBAR {o:#06X} (temperature) = {:#010X}\n", v & 0xFFFF_FFFF)),
                        Err(c) => r.push_str(&format!("MCHBAR {o:#06X} : {}\n", ring0::err_text(c))),
                    }
                }
            }
            match power_info() {
                Ok(p) => r.push_str(&format!("{p:?}\n")),
                Err(e) => r.push_str(&format!("power_info: {e}\n")),
            }
            // chipset temperature: which way the module reads it (route 1 PCI device / 2 PMC), the
            // LPC/eSPI or thermal device ID and address it found, and the raw register
            match ring0::module(Mod::IntelPchThermal) {
                Ok(p) => {
                    match p.call("ioctl_identity", &[], 5) {
                        Ok(v) => r.push_str(&format!("PCH thermal: route {} id {:#010X} pci {:#X} mmio {:#X} size {:#X}\n", v[0], v[1], v[2], v[3], v[4])),
                        Err(c) => r.push_str(&format!("PCH thermal identity: {}\n", ring0::err_text(c))),
                    }
                    match p.call("ioctl_read_raw", &[], 2) {
                        Ok(v) => r.push_str(&format!("PCH thermal raw {:#010X} route {} → {:?} °C\n", v[0], v[1], pch_decode(v[0], v[1]))),
                        Err(c) => r.push_str(&format!("PCH thermal raw: {}\n", ring0::err_text(c))),
                    }
                }
                Err(e) => r.push_str(&format!("PCH thermal: {e}\n")),
            }
        }
        Vendor::Amd => {
            let m = match ring0::module(Mod::AmdFam17) {
                Ok(m) => m,
                Err(e) => return r + &e + "\n",
            };
            for a in [AMD_TCTL, 0x59954, 0x59958, 0x59B00, 0x59B04, 0x59B08, 0x59B0C] {
                let Some(_l) = BusLock::take(ring0::LOCK_PCI, 200) else {
                    r.push_str(&format!("SMN {a:#07X} : PCI bus busy (lock held by another program)\n"));
                    continue;
                };
                match m.call1("ioctl_read_smn", &[a]) {
                    Ok(v) => r.push_str(&format!("SMN {a:#07X} = {v:#010X}\n")),
                    Err(c) => r.push_str(&format!("SMN {a:#07X} : {}\n", ring0::err_text(c))),
                }
            }
            for reg in [AMD_PWR_UNIT, AMD_PKG_ENERGY] {
                match m.call1("ioctl_read_msr", &[reg]) {
                    Ok(v) => r.push_str(&format!("MSR {reg:#X} = {v:#018X}\n")),
                    Err(c) => r.push_str(&format!("MSR {reg:#X} : {}\n", ring0::err_text(c))),
                }
            }
        }
        Vendor::Other => {}
    }
    r
}

#[cfg(test)]
mod tests {

    /// Elevated, with PawnIO: the bus clock measured from APERF against the TSC on up to 8 cores.
    #[test]
    #[ignore]
    fn live_bclk_aperf() {
        // ten times in a row, to see how steady the result is
        for _ in 0..10 {
            println!("{:?}", super::measure_bclk());
        }
        println!("bus_mhz() now {:.4}", super::bus_mhz());
        // per core: the clock APERF gives against the TSC, and what clock.rs's add chain makes of the
        // same stretch by wall time and by the thread's own cycle time (interrupts excluded)
        use crate::clock;
        let m = super::ring0::module(super::Mod::IntelMsr).unwrap();
        let hz = clock::tsc_hz();
        let lps = super::first_lps();
        let base = m.call1("ioctl_read_msr", &[super::PLATFORM_INFO]).map(|v| (v >> 8 & 0xFF) as f64).unwrap_or(0.0);
        println!("TSC {:.4} MHz, base ratio {base}", hz / 1e6);
        std::thread::spawn(move || {
            let rd = |r: u64| m.call1("ioctl_read_msr", &[r]).unwrap();
            for round in 0..3 {
                for lp in &lps {
                    if !super::on(lp) {
                        continue;
                    }
                    let w = std::time::Instant::now();
                    while w.elapsed() < std::time::Duration::from_millis(5) {
                        std::hint::black_box(clock::chain(2000));
                    }
                    let iters = 1_000_000u64;
                    let (r0, m0, a0, c0, t0) = (rd(super::IA32_PERF_STATUS), rd(super::IA32_MPERF), rd(super::IA32_APERF), clock::thread_cycles(), clock::rdtsc());
                    std::hint::black_box(clock::chain(iters));
                    let (a1, m1, c1, t1, r1) = (rd(super::IA32_APERF), rd(super::IA32_MPERF), clock::thread_cycles(), clock::rdtsc(), rd(super::IA32_PERF_STATUS));
                    let adds = (iters * clock::ADDS_PER_ITER) as f64;
                    let secs = (t1 - t0) as f64 / hz;
                    let aperf = (a1 - a0) as f64 / secs / 1e6;
                    let wall = adds / secs / 1e6;
                    let cyc = adds / ((c1 - c0) as f64 / hz) / 1e6;
                    let (x0, x1) = (r0 >> 8 & 0xFF, r1 >> 8 & 0xFF);
                    // MPERF against the TSC: 1.0 if it counts at the TSC's rate, base × 100 MHz / TSC
                    // (1.00402 on the 13900KS) if at the nominal base clock; APERF / MPERF × base is the
                    // average multiplier while in C0 if MPERF runs from the same bus clock
                    let (dm, da, dt) = ((m1 - m0) as f64, (a1 - a0) as f64, (t1 - t0) as f64);
                    println!("r{round} core {:>2} {} ratio {x0}/{x1}: APERF {aperf:.1} MHz (bus {:.3}), M/T {:.6}, A/M×base {:.4}, A/M×TSC/ratio {:.3}, chain wall {:+.2} %, chain cycles {cyc:.1} ({:+.2} %)",
                        lp.core, lp.kind, aperf / x0.max(1) as f64, dm / dt, da / dm * base, da / dm * hz / 1e6 / x0.max(1) as f64,
                        (wall / aperf - 1.0) * 100.0, (cyc / aperf - 1.0) * 100.0);
                }
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bus_clock_from_aperf() {
        use super::{bclk_values, BclkRead};
        // 13900KS: TSC 3187.2 MHz from the crystal, base multiplier 32; 25 ms of TSC ticks on a core
        // reporting `ratio` before and `after` afterwards, running at multiplier `avg` on average
        // while it ran, and running `busy` of the time
        let hz = 3_187_200_000.0;
        let tsc = 79_680_000u64;
        let read = |ratio: f64, after: f64, avg: f64, bclk: f64, busy: f64| BclkRead {
            ratio,
            ratio_after: after,
            aperf: (avg * bclk * 1e6 * 0.025 * busy) as u64,
            mperf: (32.0 * bclk * 1e6 * 0.025 * busy) as u64,
            tsc,
        };
        let one = |r: BclkRead| bclk_values(&[r], 32.0, hz);
        let v = one(read(46.0, 46.0, 46.0, 100.0, 1.0));
        assert!(v.len() == 1 && (v[0] - 100.0).abs() < 0.001, "{v:?}");
        // down-spread spectrum: the average runs 0.25 % slow
        let v = one(read(46.0, 46.0, 46.0, 99.75, 1.0));
        assert!(v.len() == 1 && (v[0] - 99.75).abs() < 0.001, "{v:?}");
        // the multiplier differs before and after, or reads 0
        assert!(one(read(46.0, 45.0, 46.0, 100.0, 1.0)).is_empty());
        assert!(one(read(0.0, 0.0, 46.0, 100.0, 1.0)).is_empty());
        // 46 before and after but lower in between (the 13900KS's 99.71 MHz run), or 55 → 58 → 55
        assert!(one(read(46.0, 46.0, 45.87, 100.0, 1.0)).is_empty());
        assert!(one(read(55.0, 55.0, 55.33, 100.0, 1.0)).is_empty());
        // stopped for 0.2 % of the stretch: reads 99.8, left out against the cores that ran throughout
        let v = bclk_values(&[read(46.0, 46.0, 46.0, 100.0, 1.0), read(46.0, 46.0, 46.0, 100.0, 1.0), read(46.0, 46.0, 46.0, 100.0, 0.998)], 32.0, hz);
        assert!(v.len() == 2 && v.iter().all(|x| (x - 100.0).abs() < 0.001), "{v:?}");
        // the 13900KS (2026-12-17, elevated, TSC 3187.115 MHz): one pass over its cores as
        // live_bclk_aperf printed it, (multiplier before, after, MPERF / TSC, APERF / MPERF × 32)
        let real = |ratio: f64, after: f64, mt: f64, amb: f64| {
            let mperf = (mt * tsc as f64) as u64;
            BclkRead { ratio, ratio_after: after, aperf: (amb / 32.0 * mperf as f64) as u64, mperf, tsc }
        };
        let pass = [
            real(55.0, 54.0, 1.004304, 54.2526),
            real(54.0, 54.0, 1.004227, 54.1041), // went up in between
            real(54.0, 54.0, 1.004323, 54.2044),
            real(54.0, 55.0, 1.004258, 54.4912),
            real(55.0, 55.0, 1.004228, 54.9505),
            real(55.0, 55.0, 1.004221, 54.9617),
            real(55.0, 55.0, 1.004277, 54.9666),
            real(55.0, 55.0, 1.004238, 54.9000), // dropped in between
            real(46.0, 46.0, 1.004241, 45.9825),
            real(46.0, 46.0, 1.004283, 45.9700),
            real(46.0, 46.0, 1.004219, 45.9764),
            real(46.0, 46.0, 1.004225, 45.9763),
            real(46.0, 46.0, 1.004281, 45.9799),
            real(46.0, 46.0, 1.004229, 45.9825),
            real(46.0, 46.0, 1.004280, 45.9784),
            real(46.0, 46.0, 1.004227, 45.9800),
            real(46.0, 46.0, 1.004235, 45.9662),
            real(46.0, 46.0, 1.004250, 45.9807),
            real(46.0, 46.0, 1.004251, 45.9834),
            real(46.0, 46.0, 1.003910, 45.9768), // stopped for a moment
            real(46.0, 46.0, 1.004244, 45.9404),
            real(46.0, 46.0, 1.004299, 45.8775),
            real(46.0, 46.0, 1.004236, 45.9461),
            real(46.0, 46.0, 1.004199, 45.8829),
        ];
        let mut v = bclk_values(&pass, 32.0, 3_187_115_000.0);
        assert_eq!(v.len(), 14, "{v:?}");
        let s = super::settle_bclk(&mut v).unwrap();
        assert!(s.samples >= 10 && s.mhz > 99.96 && s.mhz < 99.98 && crate::hw::bclk_kind(s.mhz) == "", "{s:?}");
        // three E-cores of one cluster that agreed on 99.71 MHz: none of them held 46
        let stray = [real(46.0, 46.0, 1.00425, 45.87), real(46.0, 46.0, 1.00426, 45.871), real(46.0, 46.0, 1.00424, 45.869)];
        assert!(bclk_values(&stray, 32.0, 3_187_115_000.0).is_empty());
        // three of five agree; an outlier from a multiplier change in between is left out
        let mut v = vec![99.98, 100.01, 97.9, 100.00, 102.3];
        let s = super::settle_bclk(&mut v).unwrap();
        assert!(s.samples == 3 && (s.mhz - 99.9967).abs() < 0.001 && (s.spread - 0.03).abs() < 1e-9, "{s:?}");
        let mut v = vec![99.9, 97.0, 103.0];
        assert!(super::settle_bclk(&mut v).is_none(), "no three agree");
        // the 13900KS (2026-12-17, elevated): the P-cores that held their multiplier, then the E-cores
        let p = [99.804, 99.878, 100.606];
        let e = [99.989, 99.962, 99.937, 99.990, 99.999, 99.984, 99.901, 99.749, 99.879, 99.987, 99.634, 99.809, 99.994, 99.578, 99.801, 99.833];
        assert!(super::settle_bclk(&mut p.to_vec()).is_none(), "P-cores alone, as before");
        let mut v: Vec<f64> = p.iter().chain(&e).copied().collect();
        let s = super::settle_bclk(&mut v).unwrap();
        assert!(s.samples == 7 && (s.mhz - 99.986).abs() < 0.001 && (s.spread - 0.037).abs() < 1e-9, "{s:?}");
        assert_eq!(crate::hw::bclk_kind(s.mhz), "", "no spread spectrum, as HWiNFO says");
        // what the hardware read measures there: the first 6 P-cores and the first 6 E-cores
        let mut v: Vec<f64> = [99.804, 99.878].iter().chain(&e[..6]).copied().collect();
        let s = super::settle_bclk(&mut v).unwrap();
        assert!(s.samples == 5 && (s.mhz - 99.985).abs() < 0.001, "{s:?}");
        // a down-spread board: the band sits at 99.75 and the stray reads stay out
        let mut v = vec![99.751, 99.748, 99.62, 99.753, 99.40, 100.2];
        let s = super::settle_bclk(&mut v).unwrap();
        assert!(s.samples == 3 && (s.mhz - 99.7507).abs() < 0.001 && crate::hw::bclk_kind(s.mhz) == "spread", "{s:?}");
    }

    /// The i7-11800H (AERO 15, 2026-12-23, elevated): counts as read there, (multiplier before, after,
    /// APERF, MPERF, TSC). Its cores change their multiplier every few milliseconds.
    #[test]
    fn bus_clock_of_a_cpu_that_keeps_changing_its_multiplier() {
        use super::{BCLK_AGREE, BclkRead, bclk_values, settle_bclk, tsc_rate};
        let read = |l: &[(u8, u8, u64, u64, u64)]| -> Vec<BclkRead> {
            l.iter().map(|&(r0, r1, aperf, mperf, tsc)| BclkRead { ratio: r0 as f64, ratio_after: r1 as f64, aperf, mperf, tsc }).collect()
        };
        let hz = tsc_rate([2, 120, 38_400_000, 0], 2_303_804_219.0);
        assert_eq!(hz, 2.304e9, "from the crystal, not as measured");
        assert_eq!(tsc_rate([2, 166, 0, 0], 3.1871e9), 3.1871e9, "a CPU that doesn't name its crystal");
        assert_eq!(tsc_rate([0; 4], 3.1871e9), 3.1871e9);
        assert_eq!(tsc_rate([2, 120, 38_400_000, 0], 2.9e9), 2.9e9, "scaled by a hypervisor");
        // five stretches of 2.2 ms on each of the 8 cores
        #[rustfmt::skip]
        let short = [
            (46, 46, 10397058, 5198621, 5219689), (46, 46, 10415734, 5208373, 5229309),
            (46, 45, 10535090, 5331170, 5352483), (45, 46, 11006610, 7197574, 7226981),
            (46, 46, 10422128, 5210788, 5232310), (46, 46, 10468235, 5423446, 5446180),
            (46, 46, 10463912, 5315277, 5335129), (46, 46, 10373621, 5287309, 5310568),
            (46, 46, 10432611, 5427862, 5448501), (46, 46, 10452906, 5388210, 5409745),
            (42, 46, 10648315, 6686100, 6716943), (46, 46, 10378382, 5189145, 5209400),
            (46, 46, 10364168, 5182153, 5203820), (46, 46, 10550869, 5317232, 5338267),
            (46, 46, 10403636, 5201795, 5223489), (45, 46, 10406538, 5345361, 5368881),
            (46, 46, 10431865, 5827556, 5851049), (46, 46, 10407846, 5427402, 5449582),
            (46, 46, 10704768, 7193181, 7221986), (46, 46, 10400891, 5221092, 5242503),
            (46, 46, 10416448, 5222771, 5243756), (46, 45, 10600088, 5328341, 5349811),
            (45, 46, 10387462, 5233995, 5255472), (46, 46, 10428016, 5214284, 5235176),
            (46, 46, 10852279, 5438879, 5460480), (46, 46, 10418080, 5208925, 5230138),
            (46, 35, 10541048, 7423250, 7452566), (35, 46, 10380930, 6492578, 6519804),
            (46, 46, 10412008, 5207177, 5227139), (46, 46, 10403176, 5200392, 5222555),
            (45, 43, 10416108, 5940969, 5963636), (43, 46, 10361210, 5972019, 5997512),
            (46, 44, 10398282, 5591392, 5613985), (44, 43, 10534611, 5913254, 5937021),
            (43, 38, 10475409, 7929595, 7961512), (46, 46, 10432985, 5415189, 5437455),
            (46, 46, 10437876, 5319187, 5340069), (46, 46, 10362996, 5289379, 5311640),
            (46, 46, 10432126, 5390878, 5412209), (46, 35, 10434158, 7600166, 7629872),
        ];
        let s = settle_bclk(&mut bclk_values(&read(&short), 23.0, hz)).unwrap();
        assert!(s.samples >= BCLK_AGREE && (s.mhz - 99.77).abs() < 0.01 && crate::hw::bclk_kind(s.mhz) == "spread", "{s:?}");
        // one stretch of 27 ms on each: none of them held its multiplier, so nothing is shown
        #[rustfmt::skip]
        let long = [
            (46, 46, 131321294, 68191113, 68468152), (46, 46, 131225157, 70116052, 70401201),
            (8, 43, 130960133, 68657530, 68961808), (46, 45, 132590267, 73658788, 73958996),
            (46, 46, 132495810, 67955961, 68231044), (46, 46, 130359999, 69260636, 69541223),
            (46, 45, 130794896, 74130840, 74433412), (46, 46, 130330231, 69973912, 70258739),
        ];
        assert!(settle_bclk(&mut bclk_values(&read(&long), 23.0, hz)).is_none());
    }

    #[test]
    fn bclk_cores_take_both_types() {
        let lp = |core: u32, kind: &str| crate::clock::Lp { id: core, group: 0, bit: core as u8, core, kind: kind.into() };
        // 13900KS: 8 P-cores, then 16 E-cores
        let hybrid: Vec<_> = (0..24).map(|c| lp(c, if c < 8 { "P" } else { "E" })).collect();
        let picked: Vec<String> = super::bclk_cores(&hybrid).iter().map(|l| format!("{}{}", l.kind, l.core)).collect();
        assert_eq!(picked, ["P0", "P1", "P2", "P3", "P4", "P5", "E8", "E9", "E10", "E11", "E12", "E13"]);
        let plain: Vec<_> = (0..16).map(|c| lp(c, "")).collect();
        assert_eq!(super::bclk_cores(&plain).len(), 8);
    }
    /// Tctl and the CCD temperatures read 20 times a second (RIGWISE_CCD_SECS, default 60), one line
    /// per read: unix ms, Tctl, CCD temperatures. The CCD sensor follows short bursts of work within
    /// milliseconds, so this shows how much a once-a-second reading depends on its moment.
    #[test]
    #[ignore]
    fn live_ccd_rate() {
        let secs: u64 = std::env::var("RIGWISE_CCD_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        let mut m = super::CpuMon::new().expect("PawnIO and an AMD or Intel CPU");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        while std::time::Instant::now() < end {
            let n = m.sample();
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
            let ccds: Vec<String> = n.ccds.iter().map(|c| format!("{c:.3}")).collect();
            println!("{ms} {:.3} {}", n.tctl.unwrap_or(f64::NAN), ccds.join(" "));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn energy_wraps() {
        let mut e = super::Energy::new(0);
        e.last = Some((0xFFFF_FF00, std::time::Instant::now() - std::time::Duration::from_secs(1)));
        let w = e.watts(0x100, std::time::Instant::now(), 1.0 / 16384.0).unwrap();
        // 0x200 units in ~1 s
        assert!((w - 512.0 / 16384.0).abs() < 0.01, "{w}");
        // five minutes asleep, the counter back near 0: no reading, then a new start
        let t = std::time::Instant::now();
        e.last = Some((0x8000_0000, t));
        let woke = t + std::time::Duration::from_secs(300);
        assert_eq!(e.watts(0x100, woke, 1.0 / 16384.0), None);
        assert_eq!(e.watts(0x4100, woke + std::time::Duration::from_secs(1), 1.0 / 16384.0), Some(1.0));
    }

    #[test]
    fn tctl_ranges() {
        let raw = |t: f64| ((t / 0.125) as u64) << 21;
        assert_eq!(super::amd_tctl(raw(45.0)), 45.0);
        assert_eq!(super::amd_tctl(raw(94.0) | 0x80000), 45.0);
        assert_eq!(super::amd_tctl(raw(94.0) | 0x30000), 45.0);
        assert_eq!(super::amd_tctl(raw(45.0) | 0x10000), 45.0); // only one of the two bits
    }

    #[test]
    fn amd_models() {
        use super::{amd_ccd, amd_ddr5};
        assert_eq!(amd_ccd(0x17, 0x71), Some((0x59954, 8))); // Ryzen 3000
        assert_eq!(amd_ccd(0x17, 0x08), Some((0x59954, 4))); // Ryzen 2000
        assert_eq!(amd_ccd(0x17, 0xA0), Some((0x59B00, 8))); // Mendocino
        assert_eq!(amd_ccd(0x19, 0x75), Some((0x59B08, 8))); // Ryzen 8000G (Phoenix)
        assert_eq!(amd_ccd(0x19, 0x30), None); // not a model k10temp knows
        assert!(super::amd_single_die(0x19, 0x75) && super::amd_single_die(0x19, 0x50) && super::amd_single_die(0x17, 0x18));
        assert!(!super::amd_single_die(0x19, 0x61) && !super::amd_single_die(0x19, 0x21) && !super::amd_single_die(0x1A, 0x44));
        assert_eq!(amd_ccd(0x19, 0x21), Some((0x59954, 8))); // Ryzen 5000
        assert_eq!(amd_ccd(0x19, 0x61), Some((0x59B08, 8))); // Ryzen 7000
        assert_eq!(amd_ccd(0x19, 0x11), Some((0x59B00, 12))); // EPYC Genoa
        assert_eq!(amd_ccd(0x19, 0x44), Some((0x59B00, 8))); // Ryzen 6000 mobile
        assert_eq!(amd_ccd(0x1A, 0x44), Some((0x59B08, 8))); // Ryzen 9000
        assert_eq!(amd_ccd(0x1A, 0x24), None); // Strix Point: k10temp reads no CCD temps there
        assert!(!amd_ddr5(0x19, 0x21) && !amd_ddr5(0x19, 0x50) && !amd_ddr5(0x17, 0x71));
        assert!(amd_ddr5(0x19, 0x61) && amd_ddr5(0x19, 0x11) && amd_ddr5(0x19, 0x44) && amd_ddr5(0x19, 0xA0) && amd_ddr5(0x1A, 0x44));
    }

    #[test]
    fn mmio() {
        let pu = 0.125;
        assert_eq!(super::mmio_limits(0, pu), (None, None));
        assert_eq!(super::mmio_limits(1 << 63, pu), (None, None)); // lock bit only
        assert_eq!(super::mmio_limits(0x0042_FFF8_00DF_FFF8, pu), (Some(4095.0), Some(4095.0)));
        assert_eq!(super::mmio_limits(0x0000_07E8_0000_87E8, pu), (Some(253.0), None)); // PL2 not enabled
    }

    #[test]
    fn gt_temperature() {
        // AERO 15 (Tiger Lake-H, TjMax 100): MCHBAR 0x5980 read 0x2E idle and 0x3C under an iGPU load
        assert_eq!(super::gt_temp(0x2E, 100.0), Some(46.0));
        assert_eq!(super::gt_temp(0x3C, 100.0), Some(60.0));
        // graphics switched off or register not implemented
        assert_eq!(super::gt_temp(0, 100.0), None);
        assert_eq!(super::gt_temp(0xFF, 100.0), None);
        assert!(super::gt_temp_checked(6, 0x8D));
        // 13900KS: 0x2A–0x2C against HWiNFO's 42–46 °C
        assert!(super::gt_temp_checked(6, 0xB7));
        assert_eq!(super::gt_temp(0x2B, 100.0), Some(43.0));
        assert!(!super::gt_temp_checked(6, 0x97), "Alder Lake: not checked yet");
    }

    #[test]
    fn pch_temperature() {
        assert_eq!(super::pch_decode(0xDC, 1), Some(60.0)); // (60 + 50) × 2
        assert_eq!(super::pch_decode(0x3C, 2), Some(60.0));
        assert_eq!(super::pch_decode(0x23F, 2), Some(63.0)); // the 13900KS's Z690, bit 9 set
        assert_eq!(super::pch_decode(0, 2), None);
        assert_eq!(super::pch_decode(0x3C, 0), None);
        assert_eq!(super::pch_decode(0x1FF, 2), None);
    }

    #[test]
    #[ignore]
    fn live_pch_temp() {
        let p = match super::PchThermal::open() {
            Ok(p) => p,
            Err(e) => return println!("unavailable: {e}"),
        };
        for _ in 0..10 {
            let (raw, route) = p.raw().unwrap_or_default();
            println!("raw {raw:#010x} route {route} → bits 8:0 = {} (°C if PMC), legacy decode {:.1} °C, shown {:?}", raw & 0x1FF, (raw & 0x1FF) as f64 / 2.0 - 50.0, p.read());
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    }

    #[test]
    fn limits() {
        let v = (1 << 10) | (1 << 1) | (1 << 12);
        let n = super::limit_names(v);
        assert_eq!(n.len(), 2);
        assert!(n[0].contains("温度墙"));
        assert!(n[1].contains("PL1"));
        // the 13900KS warm and idle: 0x5000 = max turbo limit (hidden) + Thermal Velocity Boost
        assert_eq!(super::limit_names(0x5000), vec!["温度加速暂停（偏热时不给最高几档频率）".to_string()]);
        assert!(super::limit_names(0x1000).is_empty());
        assert!(super::limit_names(0).is_empty());
    }

    #[test]
    #[ignore]
    fn live_cpu_sensors() {
        let mut m = match super::CpuMon::new() {
            Ok(m) => m,
            Err(e) => return println!("unavailable: {e}"),
        };
        m.sample();
        std::thread::sleep(std::time::Duration::from_millis(1000));
        println!("{:#?}", m.sample());
        println!("{:#?}", super::power_info());
    }

    /// Read-only, idle: RIGWISE_TVB_SECS (default 30) seconds, twice a second, the package
    /// temperature, each P-core's ratio and temperature, the highest E-core ratio and the raw limit
    /// reasons (0x64F: bit 12 max turbo limit, bit 14 Thermal Velocity Boost, high word = log), then
    /// per package temperature the average highest P-core ratio. Written for the 13900KS on the
    /// "High performance" plan, whose P-cores sat at ratio 54 with the TVB bit at 62–73 °C.
    #[test]
    #[ignore]
    fn live_tvb_watch() {
        let mut m = match super::CpuMon::new() {
            Ok(m) => m,
            Err(e) => return println!("unavailable: {e}"),
        };
        let secs: u64 = std::env::var("RIGWISE_TVB_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
        // package °C → (samples, sum of the highest P-core ratio, samples with the TVB bit)
        let mut by_temp = std::collections::BTreeMap::<i64, (u32, u32, u32)>::new();
        for i in 0..secs * 2 {
            let s = m.sample();
            let raw = m.msr(super::PERF_LIMIT_REASONS).unwrap_or(0);
            let p: Vec<u32> = s.cores.iter().filter(|c| c.kind == "P").map(|c| c.ratio).collect();
            let pt: Vec<i64> = s.cores.iter().filter(|c| c.kind == "P").map(|c| c.temp as i64).collect();
            let e = s.cores.iter().filter(|c| c.kind == "E").map(|c| c.ratio).max();
            let pkg = s.package_temp.unwrap_or(0.0);
            println!(
                "{:>5.1}s pkg {pkg:>3.0} °C  P {p:?}  P °C {pt:?}  E max {e:?}  64F {:#06x} log {:#06x}  pkg {:?} W  VID {:?}",
                i as f64 / 2.0,
                raw & 0xFFFF,
                raw >> 16 & 0xFFFF,
                s.package_power.map(|w| w.round()),
                s.vid
            );
            let x = by_temp.entry(pkg as i64).or_default();
            x.0 += 1;
            x.1 += p.iter().max().copied().unwrap_or(0);
            x.2 += (raw >> 14 & 1) as u32;
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        for (t, (n, sum, tvb)) in by_temp {
            println!("pkg {t} °C: {n} samples, highest P-core ratio {:.1} on average, TVB bit in {tvb}", sum as f64 / n as f64);
        }
    }
}

#[cfg(test)]
mod ratio_tests {
    use super::*;

    /// The 13900KS test PC's registers as its elevated diagnostics file read them (2026-12-17,
    /// ASUS BIOS 4505): what its hardware page shows and HWiNFO agreed with.
    #[test]
    fn real_13900ks_registers() {
        let p = decode_power(&PowerRegs {
            units: 0x0000_0000_000A_0E03,
            temp_target: Some(0x0A64_1400),
            limit: Some(0x0042_FFF8_00DF_FFF8),
            info: Some(0x4B0),
            platform: Some(0x0808_0838_F181_2000),
            turbo: Some(0x3A3A_3A3B_3B3D_3D3D),
            e_turbo: Some(0x2B2B_2B2B_2D2E_2E2E),
            mmio: Some(0x1_0000),
        });
        assert_eq!((p.tjmax, p.tcc_offset), (Some(100.0), Some(10)));
        // the board's "no limit": PL1 = PL2 = 4095 W, both on, τ 56 s, not locked
        assert_eq!((p.pl1, p.pl1_on, p.pl2, p.pl2_on), (Some(4095.0), true, Some(4095.0), true));
        assert_eq!((p.tau, p.locked), (Some(56.0), false));
        // Intel's 13900KS base power, 150 W
        assert_eq!(p.tdp, Some(150.0));
        assert_eq!(p.base_ratio, Some(32));
        // above Intel's spec (6.0 GHz with TVB, E-cores 4.3 GHz): tip 4c6fcb3c
        assert_eq!(p.turbo_ratios, vec![61, 61, 61, 59, 59, 58, 58, 58]);
        assert_eq!(p.e_turbo_ratios, vec![46, 46, 46, 45, 43, 43, 43, 43]);
        // the memory-mapped copy has its enable bits clear: no second limit
        assert_eq!((p.mmio_pl1, p.mmio_pl2), (None, None));
        // limit reasons 0xD0001000 at idle: only "max turbo limit", which isn't throttling
        assert!(limit_names(0xD000_1000 & 0xFFFF).is_empty());
    }

    #[test]
    fn turbo_ratio_bytes() {
        // 13900KS-like: 60 60 58 58 57 57 56 56 (low byte = fewest busy cores)
        assert_eq!(ratio_bytes(0x3838_3939_3A3A_3C3C), vec![60, 60, 58, 58, 57, 57, 56, 56]);
        assert_eq!(ratio_bytes(0x0000_0000_0000_2B2B), vec![43, 43]);
    }
}
