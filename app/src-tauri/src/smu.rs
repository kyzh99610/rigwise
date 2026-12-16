//! AMD Ryzen "PM table" (the SMU's sensor table) through PawnIO's RyzenSMU module. **Read-only.**
//!
//! The SMU is the CPU's power-management firmware. It keeps a table of several hundred float32
//! values: package power and its limits, rail voltages and currents, fabric and memory clocks,
//! per-core power, voltage and clock. Reading it takes three module calls, each under the PCI bus
//! mutex that other monitoring tools share:
//! - `ioctl_resolve_pm_table`: SMU messages "get table version" and "get table address" (queries)
//! - `ioctl_update_pm_table`: SMU message "transfer table to DRAM", which copies the live values into
//!   that memory page. Every monitor (HWiNFO, ZenTimings, LibreHardwareMonitor …) refreshes the table
//!   this way; it changes no setting.
//! - `ioctl_read_pm_table`: read the page
//!
//! The module can also send arbitrary SMU commands and write SMU registers
//! (`ioctl_send_smu_command`, `ioctl_write_smu_register`). RigWise never calls them.
//!
//! Only AMD knows the real table layouts. The offsets below come from public reverse engineering:
//! - ryzen_monitor by Florian Huehn (hattedsquirrel), continued in ChrisDeadman/ryzen_monitor_ng and
//!   intelfx/ryzen_monitor (GPL-3.0): limits, values and per-core arrays of 0x540004 / 0x540104
//! - ZenStates-Core PowerTable.cs by Ivan Rusanov (irusanov, GPL-3.0): FCLK/UCLK/MCLK, the SVI3 rail
//!   block and VDDP of the 0x54xxxx tables
//! - LibreHardwareMonitor RyzenSMU.cs (MPL-2.0), itself ported from leogx9r/ryzen_smu and
//!   irusanov/SMUDebugTool: the 0x540004 entries
//! Each layout says which fields were checked against HWiNFO on real hardware. A table version that
//! is not listed is never decoded (a guessed offset would show plausible-looking wrong numbers); its
//! raw contents still go into the diagnostics file so a layout can be added.

use serde::Serialize;
use std::sync::Arc;

use crate::ring0::{self, BusLock, Mod, Module};

/// RyzenSMU.p `enum CodeName`, in its order (index = what `ioctl_get_code_name` returns).
const CODE_NAMES: [&str; 42] = [
    "Colfax", "Renoir", "Picasso", "Matisse", "Threadripper", "CastlePeak", "RavenRidge", "RavenRidge2", "SummitRidge", "PinnacleRidge", "Rembrandt", "Vermeer",
    "Vangogh", "Cezanne", "Milan", "Dali", "Raphael", "GraniteRidge", "Naples", "FireFlight", "Rome", "Chagall", "Lucienne", "Phoenix", "Phoenix2", "Mendocino",
    "Genoa", "StormPeak", "DragonRange", "Mero", "HawkPoint", "StrixPoint", "StrixHalo", "KrackanPoint", "KrackanPoint2", "Turin", "TurinD", "Bergamo",
    "ShimadaPeak", "Carrizo", "BristolRidge", "StoneyRidge",
];

pub fn code_name(n: i64) -> String {
    usize::try_from(n).ok().and_then(|i| CODE_NAMES.get(i)).map(|s| s.to_string()).unwrap_or_else(|| format!("#{n}"))
}

/// The whole page the module maps (it reads at most PAGE_SIZE / 8 cells).
const PAGE_CELLS: usize = 512;

/// Float indices (4-byte cells) of one table version. `None` = this layout has no checked offset.
#[derive(Debug)]
pub(crate) struct Layout {
    pub version: u32,
    /// table size in bytes
    pub size: usize,
    /// compared with HWiNFO on real hardware (otherwise the UI says it is unverified)
    pub checked: bool,
    /// per-core slots (8 per CCD; fused-off cores keep their slot, all zeros)
    pub slots: usize,
    pub ppt_limit: Option<usize>,
    pub ppt: Option<usize>,
    pub tdc_limit: Option<usize>,
    pub tdc: Option<usize>,
    pub edc_limit: Option<usize>,
    pub edc: Option<usize>,
    /// thermal limit and the value it is compared with (HWiNFO "CPU Die (average)")
    pub thm_limit: Option<usize>,
    pub thm: Option<usize>,
    /// SVI3 telemetry blocks of 5 cells (VID, voltage, current, power, VRM temperature) for the
    /// VDDCR_VDD (cores), VDDCR_SOC and VDD_MISC rails: index of the voltage cell
    pub svi_vdd: Option<usize>,
    pub svi_soc: Option<usize>,
    pub svi_misc: Option<usize>,
    pub vddp: Option<usize>,
    /// IO die hot spot
    pub iod_temp: Option<usize>,
    pub fclk: Option<usize>,
    pub uclk: Option<usize>,
    pub mclk: Option<usize>,
    /// first cell of each per-core array (`slots` cells each); clocks are in GHz
    pub core_power: Option<usize>,
    pub core_volt: Option<usize>,
    pub core_temp: Option<usize>,
    pub core_freq: Option<usize>,
    pub core_freq_eff: Option<usize>,
    /// 3: Zen 4 SVI3 blocks with the regulator temperature at +3; 2: Zen 2/3 SVI2 telemetry
    /// (voltage, current, power only), averaged by the SMU over its sample window
    pub svi: u8,
    /// what `thm` is (marked with tk!, translated where shown)
    pub thm_label: &'static str,
    /// APU power limits (mobile and G-series): STAPM (long-term average tied to skin temperature),
    /// fast PPT (short peaks) and slow PPT (a few seconds to minutes)
    pub stapm_limit: Option<usize>,
    pub stapm: Option<usize>,
    pub ppt_fast_limit: Option<usize>,
    pub ppt_fast: Option<usize>,
    pub ppt_slow_limit: Option<usize>,
    pub ppt_slow: Option<usize>,
    pub soc_temp: Option<usize>,
    pub gfx_temp: Option<usize>,
    pub l3_temp: Option<usize>,
    /// skin temperature tracking (STT): the SMU's estimate of the case surface temperature
    pub skin_limit: Option<usize>,
    pub skin_temp: Option<usize>,
}

const fn s(i: usize) -> Option<usize> {
    Some(i)
}

/// Zen 4 desktop (Raphael), 2 CCDs. Sources: ryzen_monitor (limits, values, per-core arrays),
/// ZenStates-Core (clocks at 0x118/0x128/0x138, SVI3 block at 0xB8, VDDP at 0x430), LHM.
///
/// Checked on a Ryzen 9 7950X3D (SMU 84.4.0, 2026-12-13) against HWiNFO 8.60: PPT 2/3 (limit 1000 W
/// = PBO "motherboard"), TDC 8/9 (210 A), EDC limit 61 (290 A), thermal limit 10/11 (89 °C and the
/// die average), the SVI3 blocks at 46/51/56 (VDD, SOC, MISC voltage, current, power, VRM temperature),
/// IOD hot spot 211, FCLK/UCLK/MCLK 70/74/78, per-core power 293, temperature 325 and effective clock
/// 357 (GHz); 373 is C0 residency (%). Per-core voltage (309) has no HWiNFO counterpart: it is averaged over time including
/// sleep, so idle cores read 0.83–0.9 V while the rail (and HWiNFO's per-core VID) is 1.06 V. ryzen_monitor's EDC value cell 49 is the VDD rail power here (equal to cell 20), and
/// no cell matched HWiNFO's EDC current, so the EDC value is not shown. The first read after a long
/// pause returns a long-term average (SoC 1.10 V instead of 1.24 V); later reads are live.
const RAPHAEL_2CCD: Layout = Layout {
    version: 0x0054_0004,
    size: 0x948,
    checked: true,
    slots: 16,
    ppt_limit: s(2),
    ppt: s(3),
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(61),
    edc: None,
    thm_limit: s(10),
    thm: s(11),
    svi_vdd: s(47),
    svi_soc: s(52),
    svi_misc: s(57),
    vddp: s(268),
    iod_temp: s(211),
    fclk: s(70),
    uclk: s(74),
    mclk: s(78),
    core_power: s(293),
    core_volt: s(309),
    core_temp: s(325),
    core_freq: s(341),
    core_freq_eff: s(357),
    svi: 3,
    thm_label: tk!("晶片平均温度"),
    stapm_limit: None,
    stapm: None,
    ppt_fast_limit: None,
    ppt_fast: None,
    ppt_slow_limit: None,
    ppt_slow: None,
    soc_temp: None,
    gfx_temp: None,
    l3_temp: None,
    skin_limit: None,
    skin_temp: None,
};

/// Zen 4 desktop (Raphael), 1 CCD (7800X3D, 7700X …). Per-core arrays from a 7800X3D dump in
/// ryzen_monitor, scalars as in the 2-CCD table (ZenStates-Core uses the same offsets for both);
/// not checked on this project's hardware.
const RAPHAEL_1CCD: Layout = Layout {
    version: 0x0054_0104,
    size: 0x950,
    checked: false,
    slots: 8,
    core_power: s(293),
    core_volt: s(301),
    core_temp: s(309),
    core_freq: s(317),
    core_freq_eff: s(325),
    ..RAPHAEL_2CCD
};

/// Zen 3 APU (Cezanne: Ryzen 5000 mobile H/U and 5000G desktop), 8 cores, one L3. Source:
/// ryzen_monitor's pm_table_0x400005 (mapped on a 5700G by PJVol).
///
/// Checked on a Ryzen 9 5980HX / ASUS ROG Strix G513QY (SMU 64.45.0, 2026-12-16) against HWiNFO
/// 8.60's shared memory, 56 samples paired within 0.6 s while one thread ran on core 2, then core 5:
/// per-core temperature 216 (core 2: 58 → 81 °C under load), power 200, effective clock 248 (GHz);
/// APU PPT 7 / limit 6 (HWiNFO "CPU PPT", rms 0.5 W), STAPM 1/0, fast PPT 3/2, slow PPT 5/4,
/// TDC 9/8, EDC 13/12 (HWiNFO's limit percentages are exactly value / limit), "CPU Core" thermal
/// 17/16, GFX 19, SoC 21, L3 386, skin temperature 23 (identical to 0.01 °C) / limit 22, SVI2 core
/// current and power 100/101, SoC voltage / current / power 103–105 (voltage within 3 mV),
/// FCLK / UCLK / MCLK 409–411. The core rail voltage 99 equals HWiNFO's SVI2 TFN under load
/// (1.425 V) but is a time average: 1.25 V at idle, where HWiNFO's instant reading is 1.43 V (the UI
/// says so). Not used: per-core voltage 208 (also averaged over sleep: 1.0 V at idle against a VID
/// of 1.38 V), GFX clock 402 (770 MHz where HWiNFO's iGPU clock reads 400 / 2100 MHz), VDDP 565
/// (no HWiNFO counterpart). The STAPM, fast and slow PPT values run about 7 W above APU PPT and
/// HWiNFO's package power on this laptop; HWiNFO shows the same.
const CEZANNE: Layout = Layout {
    version: 0x0040_0005,
    size: 0x944,
    checked: true,
    slots: 8,
    ppt_limit: s(6),
    ppt: s(7),
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(12),
    edc: s(13),
    thm_limit: s(16),
    thm: s(17),
    svi_vdd: s(99),
    svi_soc: s(103),
    svi_misc: None,
    vddp: None,
    iod_temp: None,
    fclk: s(409),
    uclk: s(410),
    mclk: s(411),
    core_power: s(200),
    core_volt: None,
    core_temp: s(216),
    core_freq: s(240),
    core_freq_eff: s(248),
    svi: 2,
    thm_label: tk!("CPU 核心温度"),
    stapm_limit: s(0),
    stapm: s(1),
    ppt_fast_limit: s(2),
    ppt_fast: s(3),
    ppt_slow_limit: s(4),
    ppt_slow: s(5),
    soc_temp: s(21),
    gfx_temp: s(19),
    l3_temp: s(386),
    skin_limit: s(22),
    skin_temp: s(23),
};

pub(crate) const LAYOUTS: &[&Layout] = &[&RAPHAEL_2CCD, &RAPHAEL_1CCD, &CEZANNE];

pub(crate) fn layout(version: u32) -> Option<&'static Layout> {
    LAYOUTS.iter().copied().find(|l| l.version == version)
}

// ------------------------------------------------------------------ decoded values

#[derive(Serialize, Clone, Debug, Default)]
pub struct PmCore {
    /// physical core number (enabled cores in table order, as Windows numbers them)
    pub core: u32,
    pub power: Option<f64>,
    pub voltage: Option<f64>,
    /// effective clock (time-averaged over sleep), MHz
    pub mhz: Option<f64>,
    pub temp: Option<f64>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Rail {
    pub volts: Option<f64>,
    pub amps: Option<f64>,
    pub watts: Option<f64>,
    /// the rail's voltage regulator temperature
    pub vrm_temp: Option<f64>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct PmNow {
    /// false: layout taken from public sources, not compared with HWiNFO on real hardware
    pub checked: bool,
    pub ppt: Option<f64>,
    pub ppt_limit: Option<f64>,
    pub tdc: Option<f64>,
    pub tdc_limit: Option<f64>,
    pub edc: Option<f64>,
    pub edc_limit: Option<f64>,
    pub thm: Option<f64>,
    pub thm_limit: Option<f64>,
    pub vdd: Rail,
    pub soc: Rail,
    pub misc: Rail,
    pub vddp: Option<f64>,
    pub iod_temp: Option<f64>,
    pub fclk: Option<f64>,
    pub uclk: Option<f64>,
    pub mclk: Option<f64>,
    pub cores: Vec<PmCore>,
    /// SVI telemetry generation of the rails (2 or 3)
    pub svi: u8,
    /// untranslated label of `thm` (translate with i18n::t / t())
    pub thm_label: &'static str,
    pub stapm: Option<f64>,
    pub stapm_limit: Option<f64>,
    pub ppt_fast: Option<f64>,
    pub ppt_fast_limit: Option<f64>,
    pub ppt_slow: Option<f64>,
    pub ppt_slow_limit: Option<f64>,
    pub soc_temp: Option<f64>,
    pub gfx_temp: Option<f64>,
    pub l3_temp: Option<f64>,
    pub skin_temp: Option<f64>,
    pub skin_limit: Option<f64>,
}

fn cell(t: &[f32], i: Option<usize>) -> Option<f64> {
    let v = *t.get(i?)? as f64;
    v.is_finite().then_some(v)
}

/// `v` if it lies in `lo..=hi`.
fn within(v: Option<f64>, lo: f64, hi: f64) -> Option<f64> {
    v.filter(|x| (lo..=hi).contains(x))
}

/// `svi`: 3 = the block has the regulator temperature at +3; 2 = voltage, current and power only
fn rail(t: &[f32], v: Option<usize>, svi: u8) -> Rail {
    let at = |k: usize| cell(t, v.map(|i| i + k));
    let vrm_temp = if svi >= 3 { within(at(3), 1.0, 150.0) } else { None };
    Rail { volts: within(at(0), 0.2, 2.0), amps: within(at(1), 0.0, 1000.0), watts: within(at(2), 0.0, 1000.0), vrm_temp }
}

/// Decode a table read with layout `l`. `cores` = physical cores Windows sees (0 = unknown): the
/// per-core arrays are used only if exactly that many slots are in use. Errors when the contents
/// don't look like this layout at all (then nothing of it is shown).
pub(crate) fn decode(l: &Layout, t: &[f32], cores: usize) -> Result<PmNow, String> {
    if t.len() * 4 < l.size {
        return Err(tr!("PM 表只读到 {got} 字节，应为 {want} 字节", got = t.len() * 4, want = l.size));
    }
    let c = |i| cell(t, i);
    let mut n = PmNow {
        checked: l.checked,
        ppt_limit: within(c(l.ppt_limit), 1.0, 5000.0),
        ppt: within(c(l.ppt), 0.0, 1000.0),
        tdc_limit: within(c(l.tdc_limit), 1.0, 5000.0),
        tdc: within(c(l.tdc), 0.0, 1000.0),
        edc_limit: within(c(l.edc_limit), 1.0, 5000.0),
        edc: within(c(l.edc), 0.0, 1000.0),
        thm_limit: within(c(l.thm_limit), 40.0, 125.0),
        thm: within(c(l.thm), 1.0, 125.0),
        vdd: rail(t, l.svi_vdd, l.svi),
        soc: rail(t, l.svi_soc, l.svi),
        misc: rail(t, l.svi_misc, l.svi),
        vddp: within(c(l.vddp), 0.3, 2.0),
        iod_temp: within(c(l.iod_temp), 1.0, 125.0),
        fclk: within(c(l.fclk), 300.0, 4000.0),
        uclk: within(c(l.uclk), 300.0, 5000.0),
        mclk: within(c(l.mclk), 300.0, 5000.0),
        cores: vec![],
        svi: l.svi,
        thm_label: l.thm_label,
        stapm: within(c(l.stapm), 0.0, 1000.0),
        stapm_limit: within(c(l.stapm_limit), 1.0, 5000.0),
        ppt_fast: within(c(l.ppt_fast), 0.0, 1000.0),
        ppt_fast_limit: within(c(l.ppt_fast_limit), 1.0, 5000.0),
        ppt_slow: within(c(l.ppt_slow), 0.0, 1000.0),
        ppt_slow_limit: within(c(l.ppt_slow_limit), 1.0, 5000.0),
        soc_temp: within(c(l.soc_temp), 1.0, 125.0),
        gfx_temp: within(c(l.gfx_temp), 1.0, 125.0),
        l3_temp: within(c(l.l3_temp), 1.0, 125.0),
        skin_temp: within(c(l.skin_temp), 1.0, 100.0),
        skin_limit: within(c(l.skin_limit), 20.0, 100.0),
    };
    // Every table this decoder knows carries the fabric clock and the SoC voltage, and they are
    // never zero while the CPU runs: without them the layout is wrong for this CPU.
    if n.fclk.is_none() || n.soc.volts.is_none() {
        return Err(tr!("PM 表内容和已知布局对不上，不解码"));
    }
    let arr = |base: Option<usize>, slot: usize| base.and_then(|b| t.get(b + slot)).map(|v| *v as f64).filter(|v| v.is_finite());
    let mut used = vec![];
    for slot in 0..l.slots {
        let vals = [l.core_power, l.core_volt, l.core_temp, l.core_freq, l.core_freq_eff].map(|b| arr(b, slot).unwrap_or(0.0));
        // a fused-off core's slot stays all zeros; a sleeping core still reports temperature and clocks
        if vals.iter().any(|v| *v != 0.0) {
            used.push(slot);
        }
    }
    if l.core_power.is_some() && (cores == 0 || used.len() == cores) {
        for (i, slot) in used.iter().enumerate() {
            n.cores.push(PmCore {
                core: i as u32,
                power: within(arr(l.core_power, *slot), 0.0, 100.0),
                voltage: within(arr(l.core_volt, *slot), 0.0, 2.0),
                mhz: within(arr(l.core_freq_eff, *slot).map(|g| (g * 1000.0).round()), 0.0, 7000.0),
                temp: within(arr(l.core_temp, *slot), 1.0, 125.0),
            });
        }
    }
    Ok(n)
}

// ------------------------------------------------------------------ reading

fn floats(cells: &[u64]) -> Vec<f32> {
    cells.iter().flat_map(|c| [f32::from_bits(*c as u32), f32::from_bits((*c >> 32) as u32)]).collect()
}

/// Ask the SMU for a fresh copy of the table, then read `cells` 8-byte cells of it. The PCI mutex is
/// held for both: the SMU mailbox sits behind the same PCI index/data pair other tools use.
fn read_table(m: &Module, cells: usize, wait_ms: u32) -> Result<Vec<f32>, String> {
    let _l = BusLock::take(ring0::LOCK_PCI, wait_ms).ok_or_else(|| tr!("PCI 总线正被其他程序占用"))?;
    m.call("ioctl_update_pm_table", &[], 0).map_err(ring0::err_text)?;
    let v = m.call("ioctl_read_pm_table", &[], cells.clamp(1, PAGE_CELLS)).map_err(ring0::err_text)?;
    Ok(floats(&v))
}

/// SMU firmware version as ZenTimings and HWiNFO write it (e.g. 84.79.204). The top byte is the
/// SMU "program" number (4 on Raphael), which they leave out.
fn smu_version_text(v: u32) -> String {
    format!("{}.{}.{}", v >> 16 & 0xFF, v >> 8 & 0xFF, v & 0xFF)
}

pub struct SmuMon {
    m: Arc<Module>,
    pub code: String,
    pub version: u32,
    pub smu_fw: String,
    layout: &'static Layout,
    cores: usize,
}

/// Open the module and find the table. AMD Zen only.
fn open_raw() -> Result<(Arc<Module>, i64, u32, u64, u32), String> {
    let (vendor, family, _) = crate::msr::ident();
    if vendor != crate::msr::Vendor::Amd || !(0x17..=0x1A).contains(&family) {
        return Err(tr!("只有锐龙（Zen）处理器有 SMU 传感器表"));
    }
    let m = ring0::module(Mod::RyzenSmu)?;
    let code = m.call1("ioctl_get_code_name", &[]).map(|v| v as i64).map_err(ring0::err_text)?;
    let _l = BusLock::take(ring0::LOCK_PCI, 2000).ok_or_else(|| tr!("PCI 总线正被其他程序占用"))?;
    let fw = m.call1("ioctl_get_smu_version", &[]).map(|v| v as u32).unwrap_or(0);
    let r = m.call("ioctl_resolve_pm_table", &[], 2).map_err(|c| tr!("找不到 SMU 传感器表：{e}", e = ring0::err_text(c)))?;
    Ok((m.clone(), code, r[0] as u32, r[1], fw))
}

impl SmuMon {
    pub fn open() -> Result<SmuMon, String> {
        let (m, code, version, base, fw) = open_raw()?;
        if base == 0 {
            return Err(tr!("SMU 没有给出传感器表的地址"));
        }
        let Some(layout) = layout(version) else {
            return Err(tr!("这颗处理器的 SMU 传感器表（版本 {v}）还没有核对过布局，为免显示错误的数值，先不解码；原始数据已写进底层诊断文件", v = format!("0x{version:06X}")));
        };
        let mon = SmuMon { m, code: code_name(code), version, smu_fw: smu_version_text(fw), layout, cores: physical_cores() };
        // one read now: a layout that doesn't fit this CPU is refused here, not shown as numbers
        mon.sample()?;
        Ok(mon)
    }

    pub fn sample(&self) -> Result<PmNow, String> {
        let t = read_table(&self.m, self.layout.size.div_ceil(8), 300)?;
        decode(self.layout, &t, self.cores)
    }
}

fn physical_cores() -> usize {
    let mut v: Vec<u32> = crate::clock::logical().iter().map(|l| l.core).collect();
    v.sort_unstable();
    v.dedup();
    v.len()
}

// ------------------------------------------------------------------ hardware page

#[derive(Serialize, Clone, Debug, Default)]
pub struct PmInfo {
    pub code: String,
    pub table_version: String,
    pub smu_fw: String,
    pub now: PmNow,
}

/// One reading for 硬件信息 (limits, clocks, rail voltages).
pub fn info() -> Result<PmInfo, String> {
    let m = SmuMon::open()?;
    // open() already read once; that first copy after a pause is a long-term average
    std::thread::sleep(std::time::Duration::from_millis(250));
    let now = m.sample()?;
    Ok(PmInfo { code: m.code.clone(), table_version: format!("0x{:06X}", m.version), smu_fw: m.smu_fw.clone(), now })
}

// ------------------------------------------------------------------ diagnostics

/// Raw table for the diagnostics file: hex cells (exact, for unit tests) and floats.
pub fn dump() -> String {
    let (vendor, _, _) = crate::msr::ident();
    if vendor != crate::msr::Vendor::Amd {
        return "not an AMD CPU\n".into();
    }
    let (m, code, version, base, fw) = match open_raw() {
        Ok(x) => x,
        Err(e) => return e + "\n",
    };
    let mut r = format!("code_name={} ({}) smu_fw={} table_version={version:#08X} base={base:#X}\n", code, code_name(code), smu_version_text(fw));
    let known = layout(version);
    r.push_str(&match known {
        Some(l) => format!("layout: known, size {:#X}\n", l.size),
        None => "layout: unknown (not decoded); dumping the whole page\n".into(),
    });
    let cells = known.map(|l| l.size.div_ceil(8)).unwrap_or(PAGE_CELLS);
    let t = match read_table(&m, cells, 2000) {
        Ok(t) => t,
        Err(e) => return r + &e + "\n",
    };
    r.push_str("raw u32 cells (index: 8 per line)\n");
    for (i, ch) in t.chunks(8).enumerate() {
        let hex: Vec<String> = ch.iter().map(|f| format!("{:08X}", f.to_bits())).collect();
        r.push_str(&format!("{:03}: {}\n", i * 8, hex.join(" ")));
    }
    r.push_str("as float32 (non-zero only)\n");
    let mut line = vec![];
    for (i, f) in t.iter().enumerate() {
        if *f != 0.0 {
            line.push(format!("{i}={f}"));
        }
        if line.len() == 8 || (i + 1 == t.len() && !line.is_empty()) {
            r.push_str(&format!("{}\n", line.join(" ")));
            line.clear();
        }
    }
    if let Some(l) = known {
        match decode(l, &t, physical_cores()) {
            Ok(n) => r.push_str(&format!("decoded: {n:?}\n")),
            Err(e) => r.push_str(&format!("decode refused: {e}\n")),
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_names() {
        assert_eq!(code_name(16), "Raphael");
        assert_eq!(code_name(17), "GraniteRidge");
        assert_eq!(code_name(41), "StoneyRidge");
        assert_eq!(code_name(-1), "#-1");
        assert_eq!(smu_version_text(0x0054_4F00), "84.79.0");
        assert_eq!(smu_version_text(0x0454_0400), "84.4.0");
    }

    #[test]
    fn layouts_fit_their_size() {
        for l in LAYOUTS {
            let last = [l.core_power, l.core_volt, l.core_temp, l.core_freq, l.core_freq_eff].iter().flatten().map(|b| b + l.slots).max().unwrap_or(0);
            let rail_end = |v: Option<usize>| v.map(|i| i + if l.svi >= 3 { 3 } else { 2 });
            let scalars = [l.ppt, l.fclk, l.mclk, l.vddp, l.iod_temp, rail_end(l.svi_vdd), rail_end(l.svi_soc), rail_end(l.svi_misc), l.l3_temp, l.skin_temp]
                .iter()
                .flatten()
                .max()
                .copied()
                .unwrap_or(0);
            assert!(last.max(scalars + 1) * 4 <= l.size, "{:#X}", l.version);
            assert!(l.size <= PAGE_CELLS * 8);
        }
        assert!(layout(0x0054_0004).is_some());
        assert!(layout(0x0038_0805).is_none(), "Zen 3 desktop (Vermeer) is not decoded");
        assert!(layout(0x0040_0005).is_some(), "Zen 3 APU (Cezanne)");
    }

    #[test]
    fn floats_from_cells() {
        let one = 1.0f32.to_bits() as u64;
        let two = 2.5f32.to_bits() as u64;
        assert_eq!(floats(&[one | two << 32]), vec![1.0, 2.5]);
    }

    /// The raw cells of a ring0-diag dump.
    fn cells(text: &str) -> Vec<f32> {
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(": "))
            .flat_map(|(_, rest)| rest.split_whitespace().map(|h| f32::from_bits(u32::from_str_radix(h, 16).unwrap())).collect::<Vec<_>>())
            .collect()
    }

    /// Ryzen 9 7950X3D, first read after start (so the rail values are long-term averages).
    /// HWiNFO 8.60 three minutes later: PPT 63.6 W of 1000 W, TDC 27.3 A of 210 A, EDC limit 290 A,
    /// thermal limit 89 °C, Core / SoC power (SVI3) 29.7 / 17.0 W, VRM temperatures 54 / 56 / 54 °C,
    /// IOD hot spot 60.3 °C, FCLK 2000, UCLK 3000, MCLK 3000 MHz, core 0 power 0.9–5.0 W.
    #[test]
    fn raphael_7950x3d() {
        let t = cells(include_str!("testdata/pm_540004_7950x3d.txt"));
        assert_eq!(t.len(), 594);
        let n = decode(&RAPHAEL_2CCD, &t, 16).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((r1(n.ppt), r1(n.ppt_limit)), (Some(64.4), Some(1000.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(27.7), Some(210.0)));
        assert_eq!((n.edc, r1(n.edc_limit)), (None, Some(290.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit)), (Some(65.1), Some(89.0)));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), r1(n.vdd.vrm_temp)), (Some(1.022), Some(27.5), Some(29.8), Some(53.6)));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), r1(n.soc.vrm_temp)), (Some(1.098), Some(14.3), Some(16.2), Some(58.3)));
        assert_eq!((r3(n.misc.volts), r1(n.misc.amps), r1(n.misc.watts), r1(n.misc.vrm_temp)), (Some(1.026), Some(8.4), Some(9.5), Some(53.6)));
        assert_eq!((n.fclk, n.uclk, n.mclk), (Some(2000.0), Some(3000.0), Some(3000.0)));
        assert_eq!((r3(n.vddp), r1(n.iod_temp)), (Some(1.148), Some(61.8)));
        assert_eq!(n.cores.len(), 16);
        let c0 = &n.cores[0];
        assert_eq!((r3(c0.power), r3(c0.voltage), c0.mhz, r1(c0.temp)), (Some(3.628), Some(1.008), Some(3017.0), Some(60.6)));
        let c15 = &n.cores[15];
        assert_eq!((r3(c15.power), c15.mhz, r1(c15.temp)), (Some(1.001), Some(85.0), Some(44.3)));
        // 8 enabled cores reported by Windows don't fit 16 used slots: per-core values are dropped
        assert!(decode(&RAPHAEL_2CCD, &t, 8).unwrap().cores.is_empty());
    }

    /// Ryzen 9 5980HX / ASUS ROG Strix G513QY, one thread busy on core 2. HWiNFO 8.60, 0.3 s
    /// earlier: CPU PPT 31.7 W (APU PPT; limit 90 W), APU STAPM 46.0 W (21.3 % of 216 W), TDC 23.0 A,
    /// EDC 126.7 A, CPU Core 80.9 °C, SoC 59.4 °C, APU GFX 58.0 °C, L3 63.1 °C, skin 35.56 °C, SVI2 core
    /// 1.438 V / 23.7 A / 33.8 W, SoC 0.913 V / 2.39 W, core 2 80.6 °C / 8.6 W, core 5 64.6 °C / 3.3 W.
    #[test]
    fn cezanne_5980hx() {
        let t = cells(include_str!("testdata/pm_400005_5980hx.txt"));
        assert_eq!(t.len(), 594);
        let n = decode(&CEZANNE, &t, 8).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((n.svi, n.thm_label), (2, "CPU 核心温度"));
        assert_eq!((r1(n.ppt), r1(n.ppt_limit)), (Some(32.7), Some(90.0)));
        assert_eq!((r1(n.stapm), r1(n.stapm_limit)), (Some(46.9), Some(216.0)));
        assert_eq!((r1(n.ppt_fast), r1(n.ppt_fast_limit)), (Some(46.9), Some(216.0)));
        assert_eq!((r1(n.ppt_slow), r1(n.ppt_slow_limit)), (Some(39.4), Some(180.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(23.6), Some(74.0)));
        assert_eq!((r1(n.edc), r1(n.edc_limit)), (Some(126.6), Some(127.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit)), (Some(80.8), Some(95.0)));
        assert_eq!((r1(n.soc_temp), r1(n.gfx_temp), r1(n.l3_temp)), (Some(59.5), Some(58.3), Some(63.3)));
        assert_eq!((r1(n.skin_temp), r1(n.skin_limit)), (Some(35.6), Some(53.0)));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), n.vdd.vrm_temp), (Some(1.426), Some(23.4), Some(33.3), None));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), n.soc.vrm_temp), (Some(0.916), Some(2.7), Some(2.4), None));
        assert!(n.misc.volts.is_none() && n.vddp.is_none() && n.iod_temp.is_none());
        assert_eq!((n.fclk, n.uclk, n.mclk), (Some(1600.0), Some(1600.0), Some(1600.0)));
        assert_eq!(n.cores.len(), 8);
        let c2 = &n.cores[2];
        assert_eq!((r1(c2.power), c2.voltage, c2.mhz, r1(c2.temp)), (Some(11.2), None, Some(4491.0), Some(80.7)));
        let c5 = &n.cores[5];
        assert_eq!((r1(c5.power), r1(c5.temp)), (Some(3.1), Some(66.1)));
        // the Raphael layout doesn't fit this table: no fabric clock at its offset
        assert!(decode(&RAPHAEL_2CCD, &t, 8).is_err());
    }

    #[test]
    fn refuses_garbage() {
        let t = vec![0.0f32; 0x948 / 4];
        assert!(decode(&RAPHAEL_2CCD, &t, 16).is_err());
        assert!(decode(&RAPHAEL_2CCD, &t[..10], 16).is_err());
    }

    /// Whole-page samples for matching a new table version against HWiNFO's shared memory: one line
    /// per read, "<unix ms> <cell hex> …" (every 4-byte cell of the page, bit-exact). Writes to the
    /// file in RIGWISE_SMU_OUT, RIGWISE_SMU_SAMPLES reads one second apart (default 60).
    /// Elevated prompt and PawnIO: cargo test --lib live_smu_page -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_smu_page() {
        use std::io::Write;
        let (m, code, version, base, fw) = open_raw().expect("open the SMU table");
        let n: usize = std::env::var("RIGWISE_SMU_SAMPLES").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        let path = std::env::var("RIGWISE_SMU_OUT").expect("RIGWISE_SMU_OUT");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(f, "# code={} version={version:#08X} base={base:#X} smu_fw={}", code_name(code), smu_version_text(fw)).unwrap();
        for _ in 0..n {
            let t = read_table(&m, PAGE_CELLS, 2000).unwrap();
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
            let hex: Vec<String> = t.iter().map(|v| format!("{:08X}", v.to_bits())).collect();
            writeln!(f, "{ms} {}", hex.join(" ")).unwrap();
            f.flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
        ring0::clean_exit();
    }

    /// Needs an elevated prompt and PawnIO: cargo test --lib live_smu -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_smu() {
        println!("{}", dump());
        match SmuMon::open() {
            Ok(m) => {
                for _ in 0..8 {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    let t = read_table(&m.m, m.layout.size.div_ceil(8), 2000).unwrap();
                    let cells: Vec<String> = t.iter().enumerate().filter(|(_, v)| **v != 0.0).map(|(i, v)| format!("{i}={v:.4}")).collect();
                    println!("t={} cells {}", chrono::Local::now().format("%H:%M:%S%.3f"), cells.join(" "));
                    println!("  decoded {:?}", decode(m.layout, &t, m.cores));
                }
            }
            Err(e) => println!("open: {e}"),
        }
        ring0::clean_exit();
    }
}
