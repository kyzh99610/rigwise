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
//! - FlyGoat/RyzenAdj `lib/api.c` (LGPL): table size and the limit/value pairs of 0x4C0009 (Phoenix)
//! - 0x620105 (Granite Ridge, 1 CCD) and 0x540208 (Dragon Range) were mapped on this project's own
//!   hardware against HWiNFO
//!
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
    /// thermal limit and the value it is compared with
    pub thm_limit: Option<usize>,
    pub thm: Option<usize>,
    /// what that value is (tk!-marked): HWiNFO's "CPU Die (average)" on Raphael, "CPU Core" on Phoenix
    pub thm_label: &'static str,
    /// SVI3 telemetry blocks of 5 cells (VID, voltage, current, power, VRM temperature) for the
    /// VDDCR_VDD (cores), VDDCR_SOC and VDD_MISC rails: index of the voltage cell
    pub svi_vdd: Option<usize>,
    pub svi_soc: Option<usize>,
    pub svi_misc: Option<usize>,
    /// the fifth cell of the SVI3 blocks is a checked VRM temperature
    pub svi_vrm_temp: bool,
    pub vddp: Option<usize>,
    /// IO die hot spot
    pub iod_temp: Option<usize>,
    /// SoC temperature (APUs: the monolithic die's SoC part)
    pub soc_temp: Option<usize>,
    pub fclk: Option<usize>,
    pub uclk: Option<usize>,
    pub mclk: Option<usize>,
    /// first cell of each per-core array (`slots` cells each); clocks are in GHz
    pub core_power: Option<usize>,
    pub core_volt: Option<usize>,
    pub core_temp: Option<usize>,
    pub core_freq: Option<usize>,
    pub core_freq_eff: Option<usize>,
    /// 3: Zen 4 SVI3 blocks; 2: Zen 2/3 SVI2 telemetry (voltage, current, power only), averaged
    /// by the SMU over its sample window
    pub svi: u8,
    /// APU power limits (mobile and G-series): STAPM (long-term average tied to skin temperature),
    /// fast PPT (short peaks) and slow PPT (a few seconds to minutes)
    pub stapm_limit: Option<usize>,
    pub stapm: Option<usize>,
    pub ppt_fast_limit: Option<usize>,
    pub ppt_fast: Option<usize>,
    pub ppt_slow_limit: Option<usize>,
    pub ppt_slow: Option<usize>,
    pub gfx_temp: Option<usize>,
    pub l3_temp: Option<usize>,
    /// L3 cache clock (GHz)
    pub l3_clock: Option<usize>,
    /// the same two for the second CCD's L3 (2-CCD tables that keep one per CCD; `l3_temp` /
    /// `l3_clock` are then CCD 1's)
    pub l3_temp_ccd2: Option<usize>,
    pub l3_clock_ccd2: Option<usize>,
    /// DRAM read and write bandwidth of the whole chip (GB/s)
    pub dram_read: Option<usize>,
    pub dram_write: Option<usize>,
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
    thm_label: tk!("晶片平均温度"),
    svi_vdd: s(47),
    svi_soc: s(52),
    svi_misc: s(57),
    svi_vrm_temp: true,
    vddp: s(268),
    iod_temp: s(211),
    soc_temp: None,
    fclk: s(70),
    uclk: s(74),
    mclk: s(78),
    core_power: s(293),
    core_volt: s(309),
    core_temp: s(325),
    core_freq: s(341),
    core_freq_eff: s(357),
    svi: 3,
    stapm_limit: None,
    stapm: None,
    ppt_fast_limit: None,
    ppt_fast: None,
    ppt_slow_limit: None,
    ppt_slow: None,
    gfx_temp: None,
    l3_temp: None,
    l3_clock: None,
    l3_temp_ccd2: None,
    l3_clock_ccd2: None,
    dram_read: None,
    dram_write: None,
    skin_limit: None,
    skin_temp: None,
};

/// Zen 4 desktop (Raphael), 1 CCD (7800X3D, 7700X …). Per-core arrays from a 7800X3D dump in
/// ryzen_monitor, scalars as in the 2-CCD table (ZenStates-Core uses the same offsets for both).
///
/// Checked on a Ryzen 7 7700X (ROG STRIX B650E-I, SMU 84.3.0, 2026-12-21) against HWiNFO 8.54's shared
/// memory, both read once a second. Averages over 16 s with one busy thread: PPT 56.6 / 57.0 W, TDC
/// 24.5 / 24.7 A, die average 83.6 / 83.4 °C, VDD 1.385 V in both, 24.4 / 24.8 A, 33.8 / 34.3 W, SoC
/// 1.250 V / 9.61 / 9.63 A, MISC 1.110 V / 3.46 A in both, the three VRM temperatures and the IOD hot
/// spot within 0.1 °C, FCLK 2000, UCLK 3000 MHz, core power within 0.2 W, core temperatures within
/// 0.6 °C, the busy core's effective clock 4847 / 4818 MHz. The limits 88 W / 75 A / 150 A / 95 °C are
/// what HWiNFO's percentages divide by. At idle HWiNFO reads the core rail higher (12.7 against 7.1 A
/// on average, SoC and MISC still equal): the load comes in bursts and the two don't sample at the same
/// moment. Not compared: the core voltages (301), no HWiNFO counterpart as on the 2-CCD table; the core
/// frequencies (317); VDDP (268, 1.148 V), which HWiNFO doesn't list here.
const RAPHAEL_1CCD: Layout = Layout {
    version: 0x0054_0104,
    size: 0x950,
    checked: true,
    slots: 8,
    core_power: s(293),
    core_volt: s(301),
    core_temp: s(309),
    core_freq: s(317),
    core_freq_eff: s(325),
    ..RAPHAEL_2CCD
};

/// Zen 4 APU (Phoenix: Ryzen 8000G, 7040 / 8040 mobile), one CCX of 8 cores, table size 0xB00
/// (RyzenAdj `api.c`, LGPL). The limit/value pairs 2–17 are RyzenAdj's for 0x4C0006–0x4C0009 (fast
/// PPT 2/3, slow PPT 4/5, TDC VDD 8/9, TDC SoC 10/11, EDC VDD 12/13, EDC SoC 14/15, core thermal 16/17);
/// the rest was found here.
///
/// Checked on a Ryzen 7 8700G (MSI B850M POWER, SMU 76.103.0, 2026-12-15) against HWiNFO's shared
/// memory, read once a second side by side for 75 s (idle, then 1 and 4 busy threads). Averaged over
/// each phase these agree within 1–3 %: PPT 5 (HWiNFO "CPU PPT" and its limit 4 = 300 W; the fast
/// value 3 moves faster), TDC 9 (limit 200 A), EDC 13 (limit 480 A; unlike Raphael a cell tracks
/// HWiNFO's EDC here), thermal limit 16 (95 °C) and its value 17 = HWiNFO "CPU Core", SoC temperature
/// 21, the SVI3 blocks at 105/110 (VID, voltage, current, power: HWiNFO's VDDCR_VDD / VDDCR_SOC SVI3
/// TFN readings), FCLK/UCLK/MCLK 89/93/97, and the per-core arrays at 513 (power), 529
/// (temperature), 561 (effective clock, GHz) and 569 (C0 %), e.g. core 0 with a busy thread 15.5 W,
/// 68.6 °C, 4592 MHz, 99.9 % (HWiNFO 15.7 W, 68.6 °C, 4598 MHz, 100 %). 521 looks like per-core
/// voltage (0.82–1.25 V while HWiNFO polled too), but with RigWise alone it read 1.42–1.53 V while
/// the core rail was 1.22 V, and HWiNFO has no per-core voltage on this CPU to compare (its "Core n
/// VID" is the same rail VID for every core): not shown. The fifth cell of the
/// SVI3 blocks (109/114) stays at 52 / 48 and HWiNFO shows no VRM temperature to compare, so it is
/// not used. L3 temperature 691 = HWiNFO "L3 Cache" (phase averages above 43.8/44.2, 43.8/43.9,
/// 46.7/46.6, 43.4/43.4 °C; 39.5/39.6 °C over 90 s idle on 2026-12-17). Seen, not used: GFX
/// temperature 19 (= HWiNFO "APU GFX" just as closely, but the 780M's temperature already comes
/// through ADLX), L3 clock 694 (GHz). 0x4C0006–0x4C0008 have other sizes, so their later offsets
/// may differ: not decoded. When no tool had read the table for a while, the second read after
/// opening it has PPT 5 near 0 W (0.6 W and 0.0 W in two runs on 2026-12-16), climbing back over
/// ~6 s (8 → 17 → 23 W at a steady ~45 W) while TDC and the rails stay right: see `PPT_SETTLE`.
const PHOENIX: Layout = Layout {
    version: 0x004C_0009,
    size: 0xB00,
    checked: true,
    slots: 8,
    ppt_limit: s(4),
    ppt: s(5),
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(12),
    edc: s(13),
    thm_limit: s(16),
    thm: s(17),
    thm_label: tk!("核心区温度"),
    svi_vdd: s(106),
    svi_soc: s(111),
    svi_misc: None,
    svi_vrm_temp: false,
    vddp: None,
    iod_temp: None,
    soc_temp: s(21),
    fclk: s(89),
    uclk: s(93),
    mclk: s(97),
    core_power: s(513),
    core_volt: None,
    core_temp: s(529),
    core_freq: s(553),
    core_freq_eff: s(561),
    svi: 3,
    stapm_limit: None,
    stapm: None,
    ppt_fast_limit: None,
    ppt_fast: None,
    ppt_slow_limit: None,
    ppt_slow: None,
    gfx_temp: None,
    l3_temp: s(691),
    l3_clock: None,
    l3_temp_ccd2: None,
    l3_clock_ccd2: None,
    dram_read: None,
    dram_write: None,
    skin_limit: None,
    skin_temp: None,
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
    thm_label: tk!("CPU 核心温度"),
    svi_vdd: s(99),
    svi_soc: s(103),
    svi_misc: None,
    svi_vrm_temp: false,
    vddp: None,
    iod_temp: None,
    soc_temp: s(21),
    fclk: s(409),
    uclk: s(410),
    mclk: s(411),
    core_power: s(200),
    core_volt: None,
    core_temp: s(216),
    core_freq: s(240),
    core_freq_eff: s(248),
    svi: 2,
    stapm_limit: s(0),
    stapm: s(1),
    ppt_fast_limit: s(2),
    ppt_fast: s(3),
    ppt_slow_limit: s(4),
    ppt_slow: s(5),
    gfx_temp: s(19),
    l3_temp: s(386),
    l3_clock: None,
    l3_temp_ccd2: None,
    l3_clock_ccd2: None,
    dram_read: None,
    dram_write: None,
    skin_limit: s(22),
    skin_temp: s(23),
};

/// Zen 5 desktop (Granite Ridge), 1 CCD (9600X, 9700X, 9800X3D …), table size 0x724 (the cells
/// after 456 stay zero). Found here, cell by cell, against HWiNFO 8.60's shared memory.
///
/// Checked on a Ryzen 7 9700X (ASUS ROG CROSSHAIR X870E HERO, SMU 98.84.0, 2026-12-16): two
/// recordings of about 70 s, idle, one busy thread on core 3, then five; HWiNFO's values are about
/// one second behind the table. PPT 2/3 (limit 142 W = the 105 W TDP setting), TDC 8/9 (110 A),
/// EDC limit 63 (170 A), thermal limit 10 (95 °C) and the die average 11, the SVI3 blocks at
/// 48/53/58 (VID, voltage, current, power, VRM temperature for VDDCR_VDD, VDDCR_SOC, VDD_MISC; the
/// VRM temperatures 46 / 41.7 / 49 °C are identical to HWiNFO's), IOD hot spot 278, FCLK / UCLK /
/// MCLK 71/75/79 (2000 / 2600 / 2600 MHz), per-core power 301, temperature 317 and effective clock
/// 333 (GHz; core 3 under load 5.62 GHz, HWiNFO 5630 MHz), C0 residency 341 (%). As on Raphael no
/// cell tracks HWiNFO's EDC current, so the EDC value is not shown. 325 is each core's clock as
/// ratio × 100 MHz, which this board's 105 MHz reference clock makes 5 % low (HWiNFO's "Clock"
/// 5660 MHz, the cell 5.37 GHz): not used. 309 looks like per-core voltage but is a time average
/// (1.25–1.30 V while HWiNFO's per-core VID reads 1.32 V): not shown. A third recording (95 s:
/// idle, one busy thread, then a memory copy) found the L3 cache temperature 448 (within 0.3 °C of
/// HWiNFO's "L3 Cache (CCD1)"), the L3 clock 451 (GHz; 5.696 under load, HWiNFO 5695 MHz) and the
/// DRAM read / write bandwidth 96 / 97 (GB/s; 25.4 / 15.5 during the copy, HWiNFO 25.5 / 15.4;
/// 87 / 88 run about 0.6 / 0.05 GB/s lower, presumably without the display engine's reads, since the
/// integrated graphics drive the screen here). Also seen, not used: IOD average 106 (a steady 0.6 °C
/// above HWiNFO's "CPU IOD Average"), 274 (a frequency limit in GHz that never lined up with
/// HWiNFO's "Frequency Limit - Global"). 0x620205 (2 CCDs) has more per-core slots, so its offsets
/// after the scalars differ: `GRANITE_RIDGE_2CCD`.
const GRANITE_RIDGE_1CCD: Layout = Layout {
    version: 0x0062_0105,
    size: 0x724,
    checked: true,
    slots: 8,
    ppt_limit: s(2),
    ppt: s(3),
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(63),
    edc: None,
    thm_limit: s(10),
    thm: s(11),
    thm_label: tk!("晶片平均温度"),
    svi_vdd: s(49),
    svi_soc: s(54),
    svi_misc: s(59),
    svi_vrm_temp: true,
    vddp: None,
    iod_temp: s(278),
    soc_temp: None,
    fclk: s(71),
    uclk: s(75),
    mclk: s(79),
    core_power: s(301),
    core_volt: None,
    core_temp: s(317),
    core_freq: s(325),
    core_freq_eff: s(333),
    svi: 3,
    stapm_limit: None,
    stapm: None,
    ppt_fast_limit: None,
    ppt_fast: None,
    ppt_slow_limit: None,
    ppt_slow: None,
    gfx_temp: None,
    l3_temp: s(448),
    l3_clock: s(451),
    l3_temp_ccd2: None,
    l3_clock_ccd2: None,
    dram_read: s(96),
    dram_write: s(97),
    skin_limit: None,
    skin_temp: None,
};

/// Zen 5 desktop (Granite Ridge), 2 CCDs (9900X, 9950X, 9950X3D …), table size 0x994 (cell 612 is
/// the last one that changes; what follows stays the same from read to read). Mapped on a Ryzen 9
/// 9950X / ASUS ROG CROSSHAIR X870E APEX (BIOS 2103, SMU 98.84.0, 2026-12-19) against HWiNFO 8.44's
/// shared memory, which trails the table by about a second: three recordings (100 s idle and
/// unpinned load; 130 s with one busy thread on core 3, 6, 9 and 12 in turn, 20 s each; 55 s with a
/// 38 GB/s memory copy), compared per HWiNFO poll and as phase averages. The scalars sit where the
/// 1-CCD table has them: PPT limit 2 (1000 W, PBO), TDC 8/9 (1000 A), EDC limit 63 (1000 A), thermal
/// limit 10/11 (95 °C and the die average), the SVI3 blocks at 48/53/58 (VRM temperatures 59 / 52 /
/// 58 °C identical to HWiNFO's, SoC and MISC voltage to the last digit), IOD hot spot 278, FCLK /
/// UCLK / MCLK 71/75/79 (2066.67 / 3100 / 3100 MHz, DDR5-6200), DRAM read / write bandwidth 96/97
/// (GB/s; 40.3 / 39.2 during the copy, HWiNFO 40.2 / 39.3). The per-core arrays have 16 slots: power
/// 301, a voltage averaged with sleep 317 (not used, as on the 1-CCD table), temperature 333 (the
/// busy core within 0.5–1.5 % of HWiNFO's "CoreN (CCDx)" over each recording), clock as ratio × 100
/// MHz 349, effective clock 365 (GHz), C0 residency 381, CC6 residency 397; the busy cores 3, 6, 9,
/// 12 moved exactly their own slot (power 304/307/310/313, temperature 336/339/342/345). L3 cache
/// temperature 595/596 and clock 601/602 (GHz) per CCD (within 0.2–0.5 % of HWiNFO's two "L3 Cache"
/// rows); 599/600 are the L3 clocks as ratio × 100 MHz. PPT is 3, the cell beside the limit, as on
/// the 1-CCD table: against the package energy counter (RAPL, `live_smu_others`, 20 paired seconds)
/// it reads +0.01 W at idle and −0.76 W with core 3 busy (97.2 / 102.2 W). HWiNFO's "CPU PPT" and
/// "CPU Package Power" show 277 instead (phase averages 91.5 / 97.9 / 98.7 / 102.2 / 100.8 W against
/// 92.9 / 98.0 / 100.3 / 103.3 / 101.5 for 277 and 93.4 / 102.5 / 103.5 / 102.5 / 100.8 for 3, which
/// runs up to 4.5 W above HWiNFO while a CCD 1 core is busy); 277 against RAPL: −0.73 W idle, +1.23 W
/// with core 3 busy, so the two differ by about 1 % and 3 is kept. HWiNFO's "CPU TDC" likewise reads
/// 1–3 A below 9 (and below the VDD rail's current 50, which 9 follows within 0.5 A) while a CCD 1
/// core is busy: 9 kept. No cell tracks
/// HWiNFO's "CPU EDC". Seen, not used: IOD average 106 (1.3 °C above HWiNFO's), 274 (a frequency
/// limit in GHz, within 0.35 % of HWiNFO's "Frequency Limit - Global" here), 609/610 (5.9 / 5.65
/// GHz, presumably each CCD's top clock), 589–594, 603–606, 611/612 unknown.
const GRANITE_RIDGE_2CCD: Layout = Layout {
    version: 0x0062_0205,
    size: 0x994,
    checked: true,
    slots: 16,
    ppt_limit: s(2),
    ppt: s(3),
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(63),
    edc: None,
    thm_limit: s(10),
    thm: s(11),
    thm_label: tk!("晶片平均温度"),
    svi_vdd: s(49),
    svi_soc: s(54),
    svi_misc: s(59),
    svi_vrm_temp: true,
    vddp: None,
    iod_temp: s(278),
    soc_temp: None,
    fclk: s(71),
    uclk: s(75),
    mclk: s(79),
    core_power: s(301),
    core_volt: None,
    core_temp: s(333),
    core_freq: s(349),
    core_freq_eff: s(365),
    svi: 3,
    stapm_limit: None,
    stapm: None,
    ppt_fast_limit: None,
    ppt_fast: None,
    ppt_slow_limit: None,
    ppt_slow: None,
    gfx_temp: None,
    l3_temp: s(595),
    l3_clock: s(601),
    l3_temp_ccd2: s(596),
    l3_clock_ccd2: s(602),
    dram_read: s(96),
    dram_write: s(97),
    skin_limit: None,
    skin_temp: None,
};

/// Zen 4 mobile with 2 CCDs (Dragon Range: Ryzen 9 7945HX / 7940HX / 7845HX …), table size 0x8D0
/// (every cell after 563 stays the same from read to read). Mapped on a Ryzen 9 7945HX /
/// Minisforum BD790i (SMU 84.108.50, 2026-12-18) against HWiNFO 8.60's shared memory: two
/// recordings (80 s: idle, one busy thread, four; 95 s: one busy thread on core 9, 14 and 5 in turn,
/// then a memory copy), compared per HWiNFO poll and as phase averages. From the EDC limit on the
/// scalars sit one cell after Raphael's 0x540004, the per-core arrays five cells after. Like a laptop chip it reports
/// STAPM 0/1 (limit 100 W; HWiNFO's "APU STAPM Limit" percentage within 0.01), fast PPT 2/3 and slow
/// PPT 4/5 (98 W each; phase averages of HWiNFO's percentages within 0.1 and 0.2) and no plain PPT:
/// HWiNFO shows these three, so `ppt` stays empty. Also matched: TDC 8/9 (108 A), EDC limit 62
/// (160 A), thermal limit 10/11 (100 °C and the die average), the SVI3 blocks at 48/53/58 (VDD, SOC,
/// MISC voltage, current, power, VRM temperature; SoC and MISC to the last digit, VDD current and
/// power within 3 % on average, the two programs refreshing the table at different moments), IOD hot
/// spot 212, FCLK/UCLK/MCLK 71/75/79 (nominal 2000/3000/3000 MHz; HWiNFO's 1996.4/2994.6 use its
/// measured 99.82 MHz reference clock), the L3 temperatures 544/545 (CCD 1/2, within 0.05 °C) and
/// clocks 548/549 (GHz, within 0.3 %), DRAM read / write bandwidth 96/97 (GB/s; 11.5 / 20 during the
/// copy, as HWiNFO; 87/88 read within 0.1 of them), per-core power 298, temperature 330 and
/// effective clock 362 (GHz; core 9 under load 5.08 GHz, HWiNFO's busy thread 5063 MHz); 378 is C0
/// residency (%). Not used: 6 (98, its value cell 7 always 0); the EDC value (63 moves in HWiNFO's
/// 0.25 A steps but doesn't follow its "CPU EDC": phase averages 56–70 A against 66–73 A); 314
/// (per-core voltage averaged with sleep: 0.85–0.9 V for idle cores whose VID is 1.25 V); 346
/// (per-core clock while active, used only to tell fused-off slots); 269 (a steady 0.947 V, perhaps
/// VDDP, which HWiNFO doesn't show here); 99 (3 °C above HWiNFO's "CPU IOD Average"); 546/547
/// (within 10 MHz of 548/549). HWiNFO's "CPU Package Power" reads about 2 W above the fast PPT
/// value. The 1-CCD Dragon Range chips (7645HX, 7745HX) presumably use another table version: not
/// decoded.
const DRAGON_RANGE: Layout = Layout {
    version: 0x0054_0208,
    size: 0x8D0,
    checked: true,
    slots: 16,
    ppt_limit: None,
    ppt: None,
    tdc_limit: s(8),
    tdc: s(9),
    edc_limit: s(62),
    edc: None,
    thm_limit: s(10),
    thm: s(11),
    thm_label: tk!("晶片平均温度"),
    svi_vdd: s(48),
    svi_soc: s(53),
    svi_misc: s(58),
    svi_vrm_temp: true,
    vddp: None,
    iod_temp: s(212),
    soc_temp: None,
    fclk: s(71),
    uclk: s(75),
    mclk: s(79),
    core_power: s(298),
    core_volt: None,
    core_temp: s(330),
    core_freq: s(346),
    core_freq_eff: s(362),
    svi: 3,
    stapm_limit: s(0),
    stapm: s(1),
    ppt_fast_limit: s(2),
    ppt_fast: s(3),
    ppt_slow_limit: s(4),
    ppt_slow: s(5),
    gfx_temp: None,
    l3_temp: s(544),
    l3_clock: s(548),
    l3_temp_ccd2: s(545),
    l3_clock_ccd2: s(549),
    dram_read: s(96),
    dram_write: s(97),
    skin_limit: None,
    skin_temp: None,
};

pub(crate) const LAYOUTS: &[&Layout] = &[&RAPHAEL_2CCD, &RAPHAEL_1CCD, &PHOENIX, &CEZANNE, &GRANITE_RIDGE_1CCD, &GRANITE_RIDGE_2CCD, &DRAGON_RANGE];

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
    /// what `thm` is (tk!-marked, translate where shown)
    pub thm_label: &'static str,
    pub vdd: Rail,
    pub soc: Rail,
    pub misc: Rail,
    pub vddp: Option<f64>,
    pub iod_temp: Option<f64>,
    pub soc_temp: Option<f64>,
    pub fclk: Option<f64>,
    pub uclk: Option<f64>,
    pub mclk: Option<f64>,
    pub cores: Vec<PmCore>,
    /// SVI telemetry generation of the rails (2 or 3)
    pub svi: u8,
    pub stapm: Option<f64>,
    pub stapm_limit: Option<f64>,
    pub ppt_fast: Option<f64>,
    pub ppt_fast_limit: Option<f64>,
    pub ppt_slow: Option<f64>,
    pub ppt_slow_limit: Option<f64>,
    pub gfx_temp: Option<f64>,
    pub l3_temp: Option<f64>,
    /// L3 cache clock in MHz
    pub l3_clock: Option<f64>,
    /// the second CCD's L3 (2-CCD tables that keep one per CCD; the two above are then CCD 1's)
    pub l3_temp_ccd2: Option<f64>,
    pub l3_clock_ccd2: Option<f64>,
    /// DRAM read and write bandwidth in GB/s
    pub dram_read: Option<f64>,
    pub dram_write: Option<f64>,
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

fn rail(t: &[f32], v: Option<usize>, vrm_temp: bool) -> Rail {
    let at = |k: usize| cell(t, v.map(|i| i + k));
    Rail {
        volts: within(at(0), 0.2, 2.0),
        amps: within(at(1), 0.0, 1000.0),
        watts: within(at(2), 0.0, 1000.0),
        vrm_temp: if vrm_temp { within(at(3), 1.0, 150.0) } else { None },
    }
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
        thm_label: l.thm_label,
        vdd: rail(t, l.svi_vdd, l.svi_vrm_temp),
        soc: rail(t, l.svi_soc, l.svi_vrm_temp),
        misc: rail(t, l.svi_misc, l.svi_vrm_temp),
        vddp: within(c(l.vddp), 0.3, 2.0),
        iod_temp: within(c(l.iod_temp), 1.0, 125.0),
        soc_temp: within(c(l.soc_temp), 1.0, 125.0),
        fclk: within(c(l.fclk), 300.0, 4000.0),
        uclk: within(c(l.uclk), 300.0, 5000.0),
        mclk: within(c(l.mclk), 300.0, 5000.0),
        cores: vec![],
        svi: l.svi,
        stapm: within(c(l.stapm), 0.0, 1000.0),
        stapm_limit: within(c(l.stapm_limit), 1.0, 5000.0),
        ppt_fast: within(c(l.ppt_fast), 0.0, 1000.0),
        ppt_fast_limit: within(c(l.ppt_fast_limit), 1.0, 5000.0),
        ppt_slow: within(c(l.ppt_slow), 0.0, 1000.0),
        ppt_slow_limit: within(c(l.ppt_slow_limit), 1.0, 5000.0),
        gfx_temp: within(c(l.gfx_temp), 1.0, 125.0),
        l3_temp: within(c(l.l3_temp), 1.0, 125.0),
        l3_clock: within(c(l.l3_clock).map(|g| (g * 1000.0).round()), 100.0, 8000.0),
        l3_temp_ccd2: within(c(l.l3_temp_ccd2), 1.0, 125.0),
        l3_clock_ccd2: within(c(l.l3_clock_ccd2).map(|g| (g * 1000.0).round()), 100.0, 8000.0),
        dram_read: within(c(l.dram_read), 0.0, 1000.0),
        dram_write: within(c(l.dram_write), 0.0, 1000.0),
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
    read_table_typed(m, cells, wait_ms).map_err(|e| e.text)
}

fn read_table_typed(m: &Module, cells: usize, wait_ms: u32) -> Result<Vec<f32>, OpenErr> {
    let _l = BusLock::take(ring0::LOCK_PCI, wait_ms).ok_or_else(OpenErr::busy)?;
    m.call("ioctl_update_pm_table", &[], 0).map_err(|c| OpenErr::retry(ring0::err_text(c)))?;
    let v = m.call("ioctl_read_pm_table", &[], cells.clamp(1, PAGE_CELLS)).map_err(|c| OpenErr::retry(ring0::err_text(c)))?;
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
    opened: std::time::Instant,
}

/// PPT is a filtered value. When the SMU starts sending the table again after nobody read it for a
/// while (seen on Phoenix 0x4C0009, the 8700G), the filter starts from 0 W and takes several seconds
/// to reach the real package power, so the live monitor leaves PPT out for this long after opening.
const PPT_SETTLE: std::time::Duration = std::time::Duration::from_secs(8);

/// Why the table couldn't be opened.
#[derive(Debug)]
pub struct OpenErr {
    pub text: String,
    /// another program holds the PCI lock right now
    pub busy: bool,
    /// a request the driver or the SMU refused this time: worth another try later. The 9800X3D PC
    /// got "error code 1359" from such a request at two of three starts on 2026-12-20 while the same
    /// table read fine at the third and in the diagnostics file.
    pub retry: bool,
}

impl OpenErr {
    fn fixed(text: String) -> OpenErr {
        OpenErr { text, busy: false, retry: false }
    }
    fn retry(text: String) -> OpenErr {
        OpenErr { text, busy: false, retry: true }
    }
    fn busy() -> OpenErr {
        OpenErr { text: tr!("PCI 总线正被其他程序占用"), busy: true, retry: true }
    }
}

/// Open the module and find the table. AMD Zen only.
fn open_raw() -> Result<(Arc<Module>, i64, u32, u64, u32), OpenErr> {
    let (vendor, family, _) = crate::msr::ident();
    if vendor != crate::msr::Vendor::Amd || !(0x17..=0x1A).contains(&family) {
        return Err(OpenErr::fixed(tr!("只有锐龙（Zen）处理器有 SMU 传感器表")));
    }
    let m = ring0::module(Mod::RyzenSmu).map_err(OpenErr::fixed)?;
    let code = m.call1("ioctl_get_code_name", &[]).map(|v| v as i64).map_err(|c| OpenErr::retry(ring0::err_text(c)))?;
    let _l = BusLock::take(ring0::LOCK_PCI, 2000).ok_or_else(OpenErr::busy)?;
    let fw = m.call1("ioctl_get_smu_version", &[]).map(|v| v as u32).unwrap_or(0);
    let r = m.call("ioctl_resolve_pm_table", &[], 2).map_err(|c| OpenErr::retry(tr!("找不到 SMU 传感器表：{e}", e = ring0::err_text(c))))?;
    Ok((m.clone(), code, r[0] as u32, r[1], fw))
}

impl SmuMon {
    pub fn open() -> Result<SmuMon, OpenErr> {
        let (m, code, version, base, fw) = open_raw()?;
        if base == 0 {
            return Err(OpenErr::retry(tr!("SMU 没有给出传感器表的地址")));
        }
        let Some(layout) = layout(version) else {
            return Err(OpenErr::fixed(tr!("这颗处理器的 SMU 传感器表（版本 {v}）还没有核对过布局，为免显示错误的数值，先不解码；原始数据已写进底层诊断文件", v = format!("0x{version:06X}"))));
        };
        let mon = SmuMon { m, code: code_name(code), version, smu_fw: smu_version_text(fw), layout, cores: physical_cores(), opened: std::time::Instant::now() };
        // one read now: a layout that doesn't fit this CPU is refused here, not shown as numbers. A
        // refused request is asked once more: the hardware read may have fetched the table just before.
        let cells = layout.size.div_ceil(8);
        let t = match read_table_typed(&mon.m, cells, 2000) {
            Ok(t) => t,
            Err(e) if e.busy => return Err(e),
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(300));
                read_table_typed(&mon.m, cells, 2000)?
            }
        };
        decode(layout, &t, mon.cores).map_err(OpenErr::fixed)?;
        Ok(mon)
    }

    pub fn sample(&self) -> Result<PmNow, String> {
        let t = read_table(&self.m, self.layout.size.div_ceil(8), 300)?;
        let mut n = decode(self.layout, &t, self.cores)?;
        if self.opened.elapsed() < PPT_SETTLE {
            n.ppt = None;
        }
        Ok(n)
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
    let m = SmuMon::open().map_err(|e| e.text)?;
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
        Err(e) => return e.text + "\n",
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
            let scalars = [l.ppt, l.fclk, l.mclk, l.vddp, l.iod_temp, rail_end(l.svi_vdd), rail_end(l.svi_soc), rail_end(l.svi_misc), l.l3_temp, l.l3_clock, l.l3_temp_ccd2, l.l3_clock_ccd2, l.dram_read, l.dram_write, l.skin_temp]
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

    /// Ryzen 7 7700X with one busy thread. HWiNFO 8.54's sample nearest to it: PPT 55.5 W (63.0 % of 88 W),
    /// TDC 23.6 A (31.5 % of 75 A), die average 83.1 °C, VDD 1.383 V / 32.7 W, IOD hot spot 55.5 °C, core 0
    /// 11.2 W at 81.4 °C (see RAPHAEL_1CCD for the averaged comparison).
    #[test]
    fn raphael_7700x() {
        let t = cells(include_str!("testdata/pm_540104_7700x.txt"));
        assert_eq!(t.len(), 596);
        let l = layout(0x0054_0104).unwrap();
        let n = decode(l, &t, 8).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((r1(n.ppt), r1(n.ppt_limit), r1(n.tdc), r1(n.tdc_limit)), (Some(56.2), Some(88.0), Some(24.1), Some(75.0)));
        assert_eq!((n.edc, r1(n.edc_limit), r1(n.thm), r1(n.thm_limit)), (None, Some(150.0), Some(83.6), Some(95.0)));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.watts), r1(n.vdd.vrm_temp)), (Some(1.385), Some(33.4), Some(54.0)));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r3(n.misc.volts), r1(n.misc.vrm_temp)), (Some(1.25), Some(9.6), Some(1.11), Some(56.1)));
        assert_eq!((n.fclk, n.uclk, n.mclk, r1(n.iod_temp)), (Some(2000.0), Some(3000.0), Some(3000.0), Some(55.5)));
        assert_eq!(n.cores.len(), 8);
        assert_eq!((r1(n.cores[0].power), r1(n.cores[0].temp), r1(n.cores[7].power), r1(n.cores[7].temp)), (Some(11.9), Some(83.6), Some(1.8), Some(52.7)));
    }

    /// Ryzen 7 8700G, first read of a live_smu run. HWiNFO's shared memory 0.2 s later: PPT 60.5 W,
    /// EDC 119.3 A, "CPU Core" 69.1 °C, SoC 50.7 °C, VDDCR_SOC 1.220 V / 7.68 A / 9.36 W, core 0 3.75 W
    /// at 53.6 °C, core 7 44.3 °C (current and power move within the second; see PHOENIX for the
    /// averaged comparison).
    #[test]
    fn phoenix_8700g() {
        let t = cells(include_str!("testdata/pm_4c0009_8700g.txt"));
        assert_eq!(t.len(), 704);
        let l = layout(0x004C_0009).unwrap();
        let n = decode(l, &t, 8).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((r1(n.ppt), r1(n.ppt_limit)), (Some(60.0), Some(300.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(33.2), Some(200.0)));
        assert_eq!((r1(n.edc), r1(n.edc_limit)), (Some(121.7), Some(480.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit), n.thm_label), (Some(70.2), Some(95.0), "核心区温度"));
        assert_eq!(r1(n.soc_temp), Some(50.8));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), n.vdd.vrm_temp), (Some(1.309), Some(33.3), Some(43.6), None));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), n.soc.vrm_temp), (Some(1.22), Some(7.3), Some(8.9), None));
        assert_eq!((n.misc.volts, n.vddp, n.iod_temp), (None, None, None));
        assert_eq!((n.fclk, n.uclk, n.mclk), (Some(2200.0), Some(3000.0), Some(3000.0)));
        assert_eq!(n.cores.len(), 8);
        let c0 = &n.cores[0];
        assert_eq!((r3(c0.power), r3(c0.voltage), c0.mhz, r1(c0.temp)), (Some(3.808), None, Some(1157.0), Some(53.2)));
        assert_eq!(r1(n.cores[7].temp), Some(47.8));
        assert_eq!((n.gfx_temp, r1(n.l3_temp)), (None, Some(48.1)));
        // the Raphael layouts don't fit this table
        assert!(decode(&RAPHAEL_2CCD, &t, 8).is_err());
    }

    /// Ryzen 7 9700X / ASUS ROG CROSSHAIR X870E HERO, one thread busy on core 3. HWiNFO 8.60, one
    /// second later (it trails the table by about that much): CPU PPT 79.3 W, TDC 36.5 A, die
    /// average 72.7 °C, VDDCR_VDD 1.345 V / 36.4 A / 49.0 W / VRM 46 °C, VDDCR_SOC 1.25 V / 16.6 W /
    /// VRM 41.4 °C, MISC 7.2 A / VRM 49 °C, IOD hot spot 48.5 °C, core 3 13.5 W / 72.6 °C / 5629 MHz
    /// effective, core 0 8.9 W / 61.3 °C.
    #[test]
    fn granite_ridge_9700x() {
        let t = cells(include_str!("testdata/pm_620105_9700x.txt"));
        assert_eq!(t.len(), 457);
        let l = layout(0x0062_0105).unwrap();
        let n = decode(l, &t, 8).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((r1(n.ppt), r1(n.ppt_limit)), (Some(76.8), Some(142.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(34.6), Some(110.0)));
        assert_eq!((n.edc, r1(n.edc_limit)), (None, Some(170.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit), n.thm_label), (Some(72.1), Some(95.0), "晶片平均温度"));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), r1(n.vdd.vrm_temp)), (Some(1.346), Some(34.7), Some(46.7), Some(46.0)));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), r1(n.soc.vrm_temp)), (Some(1.25), Some(13.4), Some(16.8), Some(41.0)));
        assert_eq!((r3(n.misc.volts), r1(n.misc.amps), r1(n.misc.vrm_temp)), (Some(1.1), Some(7.2), Some(49.0)));
        assert_eq!((r1(n.iod_temp), n.vddp, n.soc_temp), (Some(48.3), None, None));
        assert_eq!((n.fclk, n.uclk, n.mclk), (Some(2000.0), Some(2600.0), Some(2600.0)));
        assert_eq!((r1(n.l3_temp), n.l3_clock), (Some(44.2), Some(5645.0)));
        assert_eq!((r3(n.dram_read), r3(n.dram_write)), (Some(1.312), Some(0.269)));
        assert_eq!(n.cores.len(), 8);
        let c3 = &n.cores[3];
        assert_eq!((r1(c3.power), c3.voltage, c3.mhz, r1(c3.temp)), (Some(13.3), None, Some(5645.0), Some(72.1)));
        assert_eq!((r1(n.cores[0].power), r1(n.cores[0].temp)), (Some(9.0), Some(61.3)));
        // neither Raphael layout fits this table
        assert!(decode(&RAPHAEL_1CCD, &t, 8).is_err());
    }

    /// Ryzen 9 9950X / ASUS ROG CROSSHAIR X870E APEX, one thread busy on core 3. HWiNFO 8.44, one
    /// second later: CPU PPT 97.7 W and CPU Package Power 96.0 W (both follow cell 277, 95.8 W here;
    /// see the layout), TDC 50.3 A, die average 88.9 °C,
    /// VDDCR_VDD 1.320 V / VRM 59 °C, VDDCR_SOC 1.200 V / 13.36 A / 16.03 W / VRM 52 °C, MISC 1.100 V
    /// / 7.66 A / VRM 58 °C, IOD hot spot 63.25 °C, L3 58.2 / 53.8 °C at 5433 / 5241 MHz, DRAM 2.56 /
    /// 1.49 GB/s, core 3 15.28 W / 88.9 °C / 5427 MHz effective (busy thread), core 0 4.49 W / 61.0 °C,
    /// core 15 2.46 W / 53.9 °C.
    #[test]
    fn granite_ridge_9950x() {
        let t = cells(include_str!("testdata/pm_620205_9950x.txt"));
        assert_eq!(t.len(), 613);
        let l = layout(0x0062_0205).unwrap();
        let n = decode(l, &t, 16).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((r1(n.ppt), r1(n.ppt_limit)), (Some(102.0), Some(1000.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(53.2), Some(1000.0)));
        assert_eq!((n.edc, r1(n.edc_limit)), (None, Some(1000.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit), n.thm_label), (Some(88.5), Some(95.0), "晶片平均温度"));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), r1(n.vdd.vrm_temp)), (Some(1.319), Some(52.2), Some(68.8), Some(59.0)));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), r1(n.soc.vrm_temp)), (Some(1.2), Some(13.6), Some(16.4), Some(52.0)));
        assert_eq!((r3(n.misc.volts), r1(n.misc.amps), r1(n.misc.vrm_temp)), (Some(1.1), Some(7.7), Some(58.0)));
        assert_eq!((r1(n.iod_temp), n.vddp, n.soc_temp), (Some(63.2), None, None));
        assert_eq!((n.fclk.map(f64::round), n.uclk, n.mclk), (Some(2067.0), Some(3100.0), Some(3100.0)));
        assert_eq!((r1(n.l3_temp), n.l3_clock), (Some(57.8), Some(5431.0)));
        assert_eq!((r1(n.l3_temp_ccd2), n.l3_clock_ccd2), (Some(53.6), Some(5245.0)));
        assert_eq!((r3(n.dram_read), r3(n.dram_write)), (Some(3.255), Some(2.627)));
        assert_eq!(n.cores.len(), 16);
        let c3 = &n.cores[3];
        assert_eq!((r1(c3.power), c3.voltage, c3.mhz, r1(c3.temp)), (Some(15.3), None, Some(5431.0), Some(88.6)));
        assert_eq!((r1(n.cores[0].power), r1(n.cores[0].temp)), (Some(5.1), Some(61.9)));
        assert_eq!((r1(n.cores[15].power), r1(n.cores[15].temp)), (Some(2.4), Some(53.8)));
        // the 1-CCD layout (8 slots) gives 16 cores no per-core values, and 8 cores don't fit 16 slots
        assert!(decode(&GRANITE_RIDGE_1CCD, &t, 16).unwrap().cores.is_empty());
        assert!(decode(l, &t, 8).unwrap().cores.is_empty());
        // the shorter tables are refused for length, not decoded
        assert!(decode(l, &t[..457], 16).is_err());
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

    /// Ryzen 9 7945HX / Minisforum BD790i, one thread busy on core 9. HWiNFO 8.60 in the same second:
    /// APU STAPM 86.25 % of 100 W, PPT FAST 87.4 % and PPT SLOW 88.0 % of 98 W, TDC 42.0 A, EDC
    /// limit 160 A, die average 79.3 °C, VDDCR_VDD 1.285 V / 42.0 A / 54.0 W / VRM 53.0 °C, VDDCR_SOC
    /// 1.180 V / 14.37 A / 16.96 W / VRM 48.3 °C, MISC 1.100 V / 8.43 A / VRM 51.0 °C, IOD hot spot
    /// 64.5 °C, L3 55.3 / 53.9 °C at 5525 / 5084 MHz, DRAM 1.05 / 0.48 GB/s, core 9 9.09 W / 79.3 °C /
    /// 5063 MHz effective (busy thread), core 0 4.04 W / 62.8 °C, core 15 1.40 W / 56.7 °C.
    #[test]
    fn dragon_range_7945hx() {
        let t = cells(include_str!("testdata/pm_540208_7945hx.txt"));
        assert_eq!(t.len(), 564);
        let l = layout(0x0054_0208).unwrap();
        let n = decode(l, &t, 16).unwrap();
        let r1 = |v: Option<f64>| v.map(|x| (x * 10.0).round() / 10.0);
        let r3 = |v: Option<f64>| v.map(|x| (x * 1000.0).round() / 1000.0);
        assert!(n.checked);
        assert_eq!((n.ppt, n.ppt_limit), (None, None));
        assert_eq!((r1(n.stapm), r1(n.stapm_limit)), (Some(86.3), Some(100.0)));
        assert_eq!((r1(n.ppt_fast), r1(n.ppt_fast_limit)), (Some(85.7), Some(98.0)));
        assert_eq!((r1(n.ppt_slow), r1(n.ppt_slow_limit)), (Some(86.2), Some(98.0)));
        assert_eq!((r1(n.tdc), r1(n.tdc_limit)), (Some(42.0), Some(108.0)));
        assert_eq!((n.edc, r1(n.edc_limit)), (None, Some(160.0)));
        assert_eq!((r1(n.thm), r1(n.thm_limit), n.thm_label), (Some(79.2), Some(100.0), "晶片平均温度"));
        assert_eq!((r3(n.vdd.volts), r1(n.vdd.amps), r1(n.vdd.watts), r1(n.vdd.vrm_temp)), (Some(1.288), Some(42.9), Some(55.2), Some(53.0)));
        assert_eq!((r3(n.soc.volts), r1(n.soc.amps), r1(n.soc.watts), r1(n.soc.vrm_temp)), (Some(1.18), Some(14.4), Some(17.0), Some(48.4)));
        assert_eq!((r3(n.misc.volts), r1(n.misc.amps), r1(n.misc.vrm_temp)), (Some(1.1), Some(8.4), Some(51.0)));
        assert_eq!((r1(n.iod_temp), n.vddp, n.soc_temp), (Some(63.7), None, None));
        assert_eq!((n.fclk, n.uclk, n.mclk), (Some(2000.0), Some(3000.0), Some(3000.0)));
        assert_eq!((r1(n.l3_temp), n.l3_clock), (Some(55.1), Some(5531.0)));
        assert_eq!((r1(n.l3_temp_ccd2), n.l3_clock_ccd2), (Some(53.8), Some(5084.0)));
        assert_eq!((r3(n.dram_read), r3(n.dram_write)), (Some(1.619), Some(0.811)));
        assert_eq!(n.cores.len(), 16);
        let c9 = &n.cores[9];
        assert_eq!((r1(c9.power), c9.voltage, c9.mhz, r1(c9.temp)), (Some(9.1), None, Some(5082.0), Some(79.2)));
        assert_eq!((r1(n.cores[0].power), r1(n.cores[0].temp)), (Some(4.0), Some(61.5)));
        assert_eq!((r1(n.cores[15].power), r1(n.cores[15].temp)), (Some(1.7), Some(56.9)));
        // the Raphael table is longer, and Granite Ridge's SoC voltage cell (54) holds the SoC current here
        assert!(decode(&RAPHAEL_2CCD, &t, 16).is_err());
        assert!(decode(&GRANITE_RIDGE_1CCD, &t, 16).is_err());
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
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
            let t = match read_table(&m, PAGE_CELLS, 2000) {
                Ok(t) => t,
                Err(e) => {
                    // a busy bus or a slow SMU under load: note it and keep recording
                    writeln!(f, "# {ms} read failed: {e}").unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    continue;
                }
            };
            let hex: Vec<String> = t.iter().map(|v| format!("{:08X}", v.to_bits())).collect();
            writeln!(f, "{ms} {}", hex.join(" ")).unwrap();
            f.flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
        ring0::clean_exit();
    }

    /// Does another program have the SMU copy the table? First reads the page 4 times a second
    /// without asking for a fresh copy (RIGWISE_SMU_SECS, default 30): every change then came from
    /// someone else's "transfer table to DRAM". Then refreshes it ourselves once a second for as
    /// long and compares PPT with the RAPL energy counter over the same seconds (fast PPT where the
    /// table has no plain PPT, as on Dragon Range), printing the first 10 s one by one: after a pause
    /// Phoenix's PPT climbs from near 0 (`PPT_SETTLE`).
    /// Elevated prompt and PawnIO: cargo test --lib live_smu_others -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_smu_others() {
        use std::time::{Duration, Instant};
        let (m, code, version, _, _) = open_raw().expect("open the SMU table");
        let l = layout(version).expect("a known table version");
        let secs: u64 = std::env::var("RIGWISE_SMU_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
        let cells = l.size.div_ceil(8);
        let cores = physical_cores();
        let read = || {
            let _l = BusLock::take(ring0::LOCK_PCI, 2000).expect("PCI mutex");
            floats(&m.call("ioctl_read_pm_table", &[], cells).expect("read the table"))
        };
        println!("code={} version={version:#08X}", code_name(code));
        let t0 = Instant::now();
        let mut last = read();
        let mut changes: Vec<(u128, Option<f64>)> = vec![];
        while t0.elapsed() < Duration::from_secs(secs) {
            std::thread::sleep(Duration::from_millis(250));
            let v = read();
            if v != last {
                changes.push((t0.elapsed().as_millis(), decode(l, &v, cores).ok().and_then(|n| n.ppt.or(n.ppt_fast))));
                last = v;
            }
        }
        let gaps: Vec<u128> = changes.windows(2).map(|w| w[1].0 - w[0].0).collect();
        println!("without our refresh: {} changes in {secs} s, gaps (ms) {:?}", changes.len(), gaps);
        println!("PPT at those changes (W): {:?}", changes.iter().map(|c| c.1.map(|p| (p * 10.0).round() / 10.0)).collect::<Vec<_>>());
        let mut cpu = crate::msr::CpuMon::new().expect("MSR module");
        let _ = cpu.sample();
        let (mut ppt, mut rapl) = (vec![], vec![]);
        let r1 = |x: Option<f64>| x.map(|v| (v * 10.0).round() / 10.0);
        for i in 0..secs {
            std::thread::sleep(Duration::from_millis(1000));
            let t = read_table(&m, cells, 2000).expect("refresh and read");
            let now = cpu.sample();
            let n = decode(l, &t, cores).ok();
            if i < 10 {
                if let Some(n) = &n {
                    println!("  {:2} s: PPT {:?} STAPM {:?} fast {:?} slow {:?} TDC {:?} A, RAPL {:?} W", i + 1, r1(n.ppt), r1(n.stapm), r1(n.ppt_fast), r1(n.ppt_slow), r1(n.tdc), r1(now.package_power));
                }
            }
            if let (Some(p), Some(r)) = (n.and_then(|n| n.ppt.or(n.ppt_fast)), now.package_power) {
                ppt.push(p);
                rapl.push(r);
            }
        }
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        println!("our refresh once a second: {} pairs, PPT {:.2} W, RAPL {:.2} W, PPT - RAPL {:+.2} W", ppt.len(), mean(&ppt), mean(&rapl), mean(&ppt) - mean(&rapl));
        ring0::clean_exit();
    }

    /// Needs an elevated prompt and PawnIO: cargo test --lib live_smu -- --ignored --nocapture
    /// Reads the table once a second (RIGWISE_SMU_READS times, default 8) and prints every non-zero
    /// cell with a timestamp, decoded too when the layout is known, so the cells of a new table
    /// version can be lined up with another monitor's log.
    #[test]
    #[ignore]
    fn live_smu() {
        println!("{}", dump());
        let reads: usize = std::env::var("RIGWISE_SMU_READS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        match open_raw() {
            Ok((m, _, version, _, _)) => {
                let known = layout(version);
                let n = known.map(|l| l.size.div_ceil(8)).unwrap_or(PAGE_CELLS);
                for _ in 0..reads {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    let t = match read_table(&m, n, 2000) {
                        Ok(t) => t,
                        Err(e) => {
                            println!("read: {e}");
                            continue;
                        }
                    };
                    let cells: Vec<String> = t.iter().enumerate().filter(|(_, v)| **v != 0.0).map(|(i, v)| format!("{i}={v:.4}")).collect();
                    println!("t={} cells {}", chrono::Local::now().format("%H:%M:%S%.3f"), cells.join(" "));
                    if let Some(l) = known {
                        println!("  decoded {:?}", decode(l, &t, physical_cores()));
                    }
                }
            }
            Err(e) => println!("open: {}", e.text),
        }
        ring0::clean_exit();
    }
}
