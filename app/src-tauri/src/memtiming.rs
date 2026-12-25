//! The memory timings the memory controller is really running right now (not what the SPD
//! suggests), read through PawnIO. Read-only.
//!
//! Intel 12th–14th gen (Alder Lake / Raptor Lake): MCHBAR registers as documented in Intel's
//! 12th/13th Gen Core datasheet volume 2 (memory controller MC0 at 0xE000, channel 1 +0x800, MC1
//! +0x10000). Intel 11th gen mobile (Tiger Lake): the same registers with other field positions,
//! worked out on an i7-11800H against HWiNFO (see `tgl_channel`); its memory controller changes
//! speed and timings with the load (SAGV), so `tgl` reads under a short memory load. AMD Zen: the
//! UMC registers over SMN (layout as used by open-source tools). Zen 4
//! desktop (Raphael) was checked on a 7950X3D, Zen 4 APU (Phoenix) on an 8700G, Zen 3 mobile
//! (Cezanne) on a 5980HX and Zen 5 desktop (Granite Ridge) on a 9700X and a 9950X; other AMD generations are
//! marked unverified in the UI.

use serde::Serialize;

use crate::msr::{Vendor, ident};
use crate::ring0::{self, BusLock, Mod, Module};

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Timings {
    pub cl: u32,
    pub rcd: u32,
    /// write RCD, only shown when the controller uses a different value
    pub rcd_wr: Option<u32>,
    pub rp: u32,
    pub ras: u32,
    pub rc: u32,
    pub cwl: Option<u32>,
    pub wr: Option<u32>,
    pub rtp: Option<u32>,
    pub faw: Option<u32>,
    pub rrd_s: Option<u32>,
    pub rrd_l: Option<u32>,
    pub wtr_s: Option<u32>,
    pub wtr_l: Option<u32>,
    pub rfc: Option<u32>,
    pub rfc_ns: Option<f64>,
    pub refi: Option<u32>,
    pub cke: Option<u32>,
    pub xp: Option<u32>,
    /// AMD: refresh cycle time in the 2× fine-granularity mode (DDR4 also 4×) and of a same-bank
    /// refresh (DDR5), and the command-pass-disable delay after power-down entry
    pub rfc2: Option<u32>,
    pub rfc4: Option<u32>,
    pub rfcsb: Option<u32>,
    pub cpded: Option<u32>,
    /// turnarounds: [same bank group, different bank group, different rank, different DIMM]
    pub rdrd: Option<[u32; 4]>,
    pub rdwr: Option<[u32; 4]>,
    pub wrrd: Option<[u32; 4]>,
    pub wrwr: Option<[u32; 4]>,
    /// AMD's turnarounds, which count differently from Intel's (so they get a table of their own)
    pub amd_turn: Option<AmdTurn>,
}

/// AMD UMC turnarounds as ZenStates-Core / ZenTimings read them (UMC 0x220 / 0x224 / 0x228):
/// read→read and write→write as [same bank group (SCL), other bank group (SC), other rank of the
/// same DIMM (SD), other DIMM (DD)]; read→write and write→read are one value each.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct AmdTurn {
    pub rdrd: [u32; 4],
    pub wrwr: [u32; 4],
    pub rdwr: u32,
    pub wrrd: u32,
}

impl Timings {
    pub fn short(&self) -> String {
        format!("{}-{}-{}-{}", self.cl, self.rcd, self.rp, self.ras)
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Channel {
    /// "控制器 0 · 通道 A"
    pub label: String,
    /// DIMM sizes on this channel, GB (0 = empty)
    pub dimms: Vec<f64>,
    pub ranks: Vec<u32>,
    pub t: Timings,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Live {
    /// where the numbers come from
    pub source: String,
    pub ddr: String,
    /// data rate the controller runs at, MT/s
    pub speed: Option<f64>,
    /// "Gear 1" / "Gear 2" / "Gear 4" (Intel) or "GDM 开" (AMD)
    pub gear: String,
    /// command rate "1T" / "2T" / "3T" / "N:1"; empty where the register isn't known
    pub cmd_rate: String,
    pub bclk: Option<f64>,
    pub channels: Vec<Channel>,
    /// populated memory channels (Intel: controllers with DIMMs; AMD: UMCs), for "单通道 / 双通道"
    pub controllers: u32,
    /// true when every populated channel runs the same timings (then the UI shows one table)
    pub uniform: bool,
    pub verified: bool,
    pub note: String,
    /// AMD DDR5: the memory P-state whose timing registers were read, when not 0
    pub pstate: Option<u64>,
}

fn bits(v: u64, lo: u32, hi: u32) -> u32 {
    ((v >> lo) & ((1u64 << (hi - lo + 1)) - 1)) as u32
}

pub fn read() -> Result<Live, String> {
    let (vendor, family, model) = ident();
    match vendor {
        Vendor::Intel if family == 6 && matches!(model, 0x97 | 0x9A | 0xB7 | 0xBA | 0xBF) => intel(),
        Vendor::Intel if family == 6 && matches!(model, 0x8C | 0x8D) => tgl(model),
        Vendor::Intel => Err(tr!("实时时序目前只支持 Intel 11 代笔记本处理器（Tiger Lake）和 12–14 代（Alder Lake / Raptor Lake）")),
        Vendor::Amd if (0x17..=0x1A).contains(&family) => amd(family, model),
        _ => Err(tr!("这颗 CPU 的内存控制器还不支持读取实时时序")),
    }
}

// ------------------------------------------------------------------ Intel

const MC1: u64 = 0x10000;
const CH1: u64 = 0x800;
const MAD_INTER_CHANNEL: u64 = 0xD800;
const MAD_DIMM_CH0: u64 = 0xD80C;
const SA_PERF_STATUS: u64 = 0x5918;
const MC_BIOS_DATA: u64 = 0x5E04;
const BCLK_FREQ: u64 = 0x5F60;
const TC_PRE: u64 = 0xE000;
const TC_ACT: u64 = 0xE008;
const TC_RDRD: u64 = 0xE00C;
const TC_RDWR: u64 = 0xE010;
const TC_WRRD: u64 = 0xE014;
const TC_WRWR: u64 = 0xE018;
const TC_PWRDN: u64 = 0xE050;
const TC_ODT: u64 = 0xE070;
const SC_GS_CFG: u64 = 0xE088;
const TC_RFTP: u64 = 0xE43C;

struct Mch(std::sync::Arc<Module>);

impl Mch {
    fn d(&self, off: u64) -> Option<u64> {
        self.0.call1("ioctl_read_dword", &[off]).ok().map(|v| v & 0xFFFF_FFFF)
    }
    fn q(&self, off: u64) -> Option<u64> {
        self.0.call1("ioctl_read_qword", &[off]).ok()
    }
}

/// Decode one channel's timing registers (pure: also used by the tests).
pub fn intel_channel(pre: u64, act: u64, rdrd: u64, rdwr: u64, wrrd: u64, wrwr: u64, pwrdn: u64, odt: u64, rftp: u64, ddr5: bool, tck_ns: Option<f64>) -> Timings {
    let rp = bits(pre, 0, 7);
    let rdpre = bits(pre, 13, 19);
    let rcd_wr = bits(pre, 24, 31);
    let wrpre = bits(pre, 32, 41);
    let ras = bits(pre, 42, 50);
    let rcd = bits(pre, 51, 58);
    let cl = bits(odt, 16, 22);
    let cwl = bits(odt, 24, 31);
    let half_burst = if ddr5 { 8 } else { 4 };
    let rfc = bits(rftp, 18, 30);
    let wr = wrpre.checked_sub(cwl + half_burst).filter(|w| *w > 0 && *w < 200);
    // tWTR has no field of its own: WR→RD holds tCWL + half the burst + tWTR + 2 (DDR4-3600 on the 13900KS:
    // 34 / 25 → tWTR_L / tWTR_S 14 / 5, what HWiNFO 8.60's Memory Timings window showed); unchecked on DDR5
    let wtr = |turn: u32| (!ddr5).then(|| turn.checked_sub(cwl + half_burst + 2)).flatten().filter(|w| *w > 0 && *w < 64);
    let turn = |v: u64, f: [(u32, u32); 4]| Some([bits(v, f[0].0, f[0].1), bits(v, f[1].0, f[1].1), bits(v, f[2].0, f[2].1), bits(v, f[3].0, f[3].1)]);
    Timings {
        cl,
        rcd,
        rcd_wr: (rcd_wr != 0 && rcd_wr != rcd).then_some(rcd_wr),
        rp,
        ras,
        rc: ras + rp,
        cwl: Some(cwl),
        wr,
        rtp: Some(rdpre),
        faw: Some(bits(act, 0, 8)),
        rrd_s: Some(bits(act, 15, 21)),
        rrd_l: Some(bits(act, 9, 14)),
        wtr_s: wtr(bits(wrrd, 9, 17)),
        wtr_l: wtr(bits(wrrd, 0, 8)),
        rfc: Some(rfc),
        rfc_ns: tck_ns.map(|t| (rfc as f64 * t * 10.0).round() / 10.0),
        refi: Some(bits(rftp, 0, 17)),
        cke: Some(bits(pwrdn, 0, 6)),
        xp: Some(bits(pwrdn, 7, 13)),
        // sg / dg / dr / dd as in the 12th / 13th-gen datasheet vol. 2 (RDRD bit 7 is an LPDDR switch); on DDR4 the
        // unused channel's registers (+0x800) keep the reset value 4 in every one of these fields
        rdrd: turn(rdrd, [(0, 6), (8, 14), (16, 23), (24, 31)]),
        rdwr: turn(rdwr, [(0, 7), (8, 15), (16, 23), (24, 31)]),
        wrrd: turn(wrrd, [(0, 8), (9, 17), (18, 24), (25, 31)]),
        wrwr: turn(wrwr, [(0, 6), (8, 14), (16, 22), (24, 31)]),
        ..Default::default()
    }
}

/// Data rate in MT/s from the QCLK ratio, the reference clock and the gear (as memtest86+ does).
pub fn intel_speed(perf: Option<u64>, bios: u64, bclk_mhz: f64) -> (Option<f64>, u32) {
    let gear = 1u32 << bits(bios, 12, 13);
    let ratio = perf.map(|p| bits(p, 2, 9)).filter(|r| *r > 0).unwrap_or(bits(bios, 0, 7));
    (qclk_rate(ratio, gear, bios, bclk_mhz), gear)
}

/// QCLK ratio × gear × reference clock (133.33 MHz unless MC_BIOS_DATA [11:8] says 100 MHz) × BCLK / 100.
fn qclk_rate(ratio: u32, gear: u32, bios: u64, bclk_mhz: f64) -> Option<f64> {
    if ratio == 0 {
        return None;
    }
    let reff = if bits(bios, 8, 11) == 0 { 133.333_333 } else { 100.0 };
    let v = ratio as f64 * gear as f64 * reff * bclk_mhz / 100.0;
    (400.0..12000.0).contains(&v).then_some(v.round())
}

/// Memory type from MAD_INTER_CHANNEL [2:0]: (name, DDR5-style sub-channels).
fn ddr_type(ic: u64) -> (&'static str, bool) {
    match ic & 7 {
        0 => ("DDR4", false),
        1 => ("DDR5", true),
        2 => ("LPDDR5", true),
        3 => ("LPDDR4", false),
        _ => (tk!("未知"), false),
    }
}

/// DIMM sizes (GB) and ranks from MAD_DIMM_CHn: DIMM L in [6:0] / ranks [10:9], DIMM S in
/// [22:16] / [27:26], sizes in 0.5 GB.
fn mad_dimms(dimm: u64) -> (Vec<f64>, Vec<u32>) {
    let mut dimms = vec![];
    let mut ranks = vec![];
    if dimm == 0xFFFF_FFFF {
        return (dimms, ranks);
    }
    for (size, rank) in [((0, 6), (9, 10)), ((16, 22), (26, 27))] {
        let gb = bits(dimm, size.0, size.1) as f64 * 0.5;
        if gb > 0.0 {
            dimms.push(gb);
            ranks.push(bits(dimm, rank.0, rank.1) + 1);
        }
    }
    (dimms, ranks)
}

fn intel() -> Result<Live, String> {
    let m = Mch(ring0::module(Mod::IntelMchbar)?);
    let ic = m.d(MAD_INTER_CHANNEL).ok_or_else(|| tr!("读不到内存控制器寄存器"))?;
    let (ddr, ddr5) = ddr_type(ic);
    let mut live = Live { source: tr!("Intel 内存控制器寄存器（MCHBAR）"), ddr: crate::i18n::t(ddr), verified: true, ..Default::default() };
    if ddr.starts_with("LP") {
        live.note = tr!("板载 LPDDR 内存的通道布局不同，实时时序暂不支持");
        return Ok(live);
    }
    let bclk = m.d(BCLK_FREQ).map(|k| k as f64 / 1000.0).filter(|b| (80.0..130.0).contains(b));
    live.bclk = bclk;
    let bios = m.d(MC_BIOS_DATA).unwrap_or(0);
    let (speed, gear) = intel_speed(m.d(SA_PERF_STATUS), bios, bclk.unwrap_or(100.0));
    live.speed = speed;
    live.gear = format!("Gear {gear}");
    let tck = speed.map(|s| 2000.0 / s);
    let mut used = [false; 2];
    for mc in 0..2u64 {
        for ch in 0..(if ddr5 { 2u64 } else { 1 }) {
            let base = mc * MC1 + ch * CH1;
            let Some(dimm) = m.d(mc * MC1 + MAD_DIMM_CH0 + ch * 4) else { continue };
            let (dimms, ranks) = mad_dimms(dimm);
            if dimms.is_empty() {
                continue;
            }
            let (Some(pre), Some(odt)) = (m.q(base + TC_PRE), m.d(base + TC_ODT)) else { continue };
            let g = |o: u64| m.d(base + o).unwrap_or(0);
            let t = intel_channel(pre, g(TC_ACT), g(TC_RDRD), g(TC_RDWR), g(TC_WRRD), g(TC_WRWR), m.q(base + TC_PWRDN).unwrap_or(0), odt, g(TC_RFTP), ddr5, tck);
            if t.cl == 0 || t.rcd == 0 {
                continue;
            }
            if live.cmd_rate.is_empty() {
                live.cmd_rate = m.d(base + SC_GS_CFG).map(intel_cmd_rate).unwrap_or_default();
            }
            let label = if ddr5 { tr!("控制器 {mc} · 子通道 {ch}", mc, ch) } else { tr!("控制器 {mc}（通道 {c}）", mc, c = (b'A' + mc as u8) as char) };
            live.channels.push(Channel { label, dimms, ranks, t });
            used[mc as usize] = true;
        }
    }
    live.controllers = used.iter().filter(|u| **u).count() as u32;
    if live.channels.is_empty() {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    live.uniform = live.channels.windows(2).all(|w| w[0].t == w[1].t);
    Ok(live)
}

// ------------------------------------------------------------------ Intel Tiger Lake

/// Decode one Tiger Lake channel (pure: also used by the tests). Same registers as Alder Lake,
/// other field positions. Worked out on an i7-11800H with DDR4-3200 SO-DIMMs (2026-12-16) at its
/// three SAGV points against HWiNFO 8.60 (tCL-tRCD-tRP-tRAS 15-15-15-36 / 19-19-19-44 /
/// 22-22-22-53, tRFC 587 / 734 / 880); tRTP, tRRD, tFAW, tCKE, tXP and tREFI follow the JEDEC DDR4
/// minimums in ns at all three points (tRTP 7.5 ns, tCKE 5 ns, tXP 6 ns, tREFI 7.8 µs).
///
/// tCWL, tWR and the turnarounds (2026-12-18, HWiNFO 8.60's Memory Timings window, System Summary →
/// Memory Timings, at the 2666 and 3200 points): `turn` = TC_RDRD / TC_RDWR / TC_WRRD / TC_WRWR,
/// one byte each for same bank group, different bank group, different rank and different DIMM
/// (Alder Lake's TC_WRRD has 9-bit fields; here 0x0C0C1C23 is 35 / 28 / 12 / 12 as HWiNFO shows).
/// tCWL is TC_ODT [31:23] (18 at 2666, 20 at 3200; bit 23 was 0 at all three points, so "[31:24] × 2"
/// reads the same), tWRPRE TC_PRE [29:21] (42 / 48), and tWR = tWRPRE − tCWL − 4 as on Alder Lake:
/// 20 / 24, i.e. 15 ns, also at the 2133 point (34 − 14 − 4 = 16). HWiNFO's window keeps tRC, tWR
/// and tWTR from its first read when it is opened again at another point, so compare at the point
/// HWiNFO started at. tWTR has no field of its own, as on Alder Lake: tWRRD = tCWL + 4 + tWTR + 2,
/// so tWTR_S / tWTR_L = 4 / 11 at 2666 and 4 / 14 at 3200, what HWiNFO showed.
pub fn tgl_channel(pre: u64, act: u64, turn: [u64; 4], odt: u64, rftp: u64, pwrdn: u64, tck_ns: Option<f64>) -> Timings {
    let rp = bits(pre, 0, 6);
    let ras = bits(pre, 33, 40);
    let rfc = bits(rftp, 17, 27);
    let cwl = bits(odt, 23, 31);
    let wr = bits(pre, 21, 29).checked_sub(cwl + 4).filter(|w| *w > 0 && *w < 200);
    let bytes = |v: u64| (v != 0).then(|| [bits(v, 0, 7), bits(v, 8, 15), bits(v, 16, 23), bits(v, 24, 31)]);
    // DDR4 only on this path (`tgl` refuses anything else)
    let wtr = |turn: u32| (cwl > 0).then(|| turn.checked_sub(cwl + 4 + 2)).flatten().filter(|w| *w > 0 && *w < 64);
    Timings {
        cl: bits(odt, 16, 21),
        rcd: bits(pre, 41, 47),
        rp,
        ras,
        rc: ras + rp,
        cwl: (cwl > 0).then_some(cwl),
        wr: wr.filter(|_| cwl > 0),
        rdrd: bytes(turn[0]),
        rdwr: bytes(turn[1]),
        wrrd: bytes(turn[2]),
        wrwr: bytes(turn[3]),
        rtp: Some(bits(pre, 11, 16)),
        faw: Some(bits(act, 0, 7)),
        rrd_l: Some(bits(act, 8, 13)),
        rrd_s: Some(bits(act, 14, 19)),
        wtr_s: wtr(bits(turn[2], 8, 15)),
        wtr_l: wtr(bits(turn[2], 0, 7)),
        rfc: Some(rfc),
        rfc_ns: tck_ns.map(|t| (rfc as f64 * t * 10.0).round() / 10.0),
        refi: Some(bits(rftp, 0, 16)),
        cke: Some(bits(pwrdn, 0, 6)),
        xp: Some(bits(pwrdn, 8, 14)),
        ..Default::default()
    }
}

/// Command rate from SC_GS_CFG [4:3], "CMD Stretch" in Intel's 12th Generation Core Processors
/// Datasheet Volume 2 of 2 (offset E088): 00b 1N, 01b 2N, 10b 3N, 11b N:1. In Gear 2 the controller
/// sends commands on one Dclk phase only, so 1N there acts like 2N at the DIMM (the datasheet says
/// so too); shown as set, like the BIOS and HWiNFO show it. i9-13900KS with 4 × 8 GB DDR4-3600
/// (2 DIMMs per channel): 0x3FC00028 = 2N, Gear 1, x8 devices on both DIMMs ([29:28] = 3); the
/// i7-11800H's 2666 point read 2N where HWiNFO showed 2T.
fn intel_cmd_rate(gs_cfg: u64) -> String {
    match bits(gs_cfg, 3, 4) {
        0 => "1T",
        1 => "2T",
        2 => "3T",
        _ => "N:1",
    }
    .into()
}

/// Gear of the SAGV point running now: SC_GS_CFG bit 31. On the i7-11800H it is set at the
/// 2133 and 3200 points and clear at the 2666 point, as HWiNFO reports the gear; MC_BIOS_DATA
/// keeps one value for all points.
fn tgl_gear(gs_cfg: u64) -> u32 {
    if gs_cfg >> 31 & 1 == 1 { 2 } else { 1 }
}

/// The QCLK ratio and, per controller, TC_PRE, TC_ACT, TC_ODT, TC_RFTP, TC_PWRDN, SC_GS_CFG and the
/// four turnaround registers TC_RDRD / TC_RDWR / TC_WRRD / TC_WRWR: everything that changes with the
/// SAGV point.
type TglRegs = (u32, Vec<[u64; 10]>);

/// One reading; None when the ratio changed while reading.
fn tgl_regs(m: &Mch, mcs: &[u64]) -> Option<TglRegs> {
    let r0 = bits(m.d(SA_PERF_STATUS)?, 2, 9);
    let regs = mcs
        .iter()
        .map(|mc| {
            let b = mc * MC1;
            Some([
                m.q(b + TC_PRE)?,
                m.d(b + TC_ACT)?,
                m.d(b + TC_ODT)?,
                m.d(b + TC_RFTP)?,
                m.d(b + TC_PWRDN)?,
                m.d(b + SC_GS_CFG)?,
                m.d(b + TC_RDRD)?,
                m.d(b + TC_RDWR)?,
                m.d(b + TC_WRRD)?,
                m.d(b + TC_WRWR)?,
            ])
        })
        .collect::<Option<Vec<_>>>()?;
    (r0 > 0 && bits(m.d(SA_PERF_STATUS)?, 2, 9) == r0).then_some((r0, regs))
}

/// Two identical readings in a row: a point change in between would mix two points' values.
fn tgl_stable(m: &Mch, mcs: &[u64]) -> Option<TglRegs> {
    (0..20).find_map(|_| {
        let a = tgl_regs(m, mcs)?;
        (tgl_regs(m, mcs).as_ref() == Some(&a)).then_some(a)
    })
}

/// Copies 32 MB to and fro on a helper thread until dropped. Tiger Lake's memory controller lowers
/// the memory speed when little is going on (SAGV; on the i7-11800H it often switched every few
/// milliseconds when idle); under this load it stayed on its top point in every sample.
struct MemLoad {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl MemLoad {
    fn start() -> MemLoad {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
        use std::sync::Arc;
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicU32::new(0));
        let (s, d) = (stop.clone(), done.clone());
        let th = std::thread::Builder::new()
            .name("memtiming-load".into())
            .spawn(move || {
                let src = vec![1u8; 32 << 20];
                let mut dst = vec![0u8; 32 << 20];
                while !s.load(Relaxed) {
                    dst.copy_from_slice(&src);
                    std::hint::black_box(&mut dst);
                    d.fetch_add(1, Relaxed);
                }
            })
            .ok();
        // a couple of full copies first (the first one also faults the pages in), at most 300 ms
        let t0 = std::time::Instant::now();
        while th.is_some() && done.load(Relaxed) < 2 && t0.elapsed() < std::time::Duration::from_millis(300) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        MemLoad { stop, th }
    }
}

impl Drop for MemLoad {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

fn tgl(model: u32) -> Result<Live, String> {
    let m = Mch(ring0::module(Mod::IntelMchbar)?);
    let ic = m.d(MAD_INTER_CHANNEL).ok_or_else(|| tr!("读不到内存控制器寄存器"))?;
    let (ddr, _) = ddr_type(ic);
    // only the i7-11800H (model 8Dh, Tiger Lake-H) was checked; 8Ch is Tiger Lake-U / Y
    let checked = model == 0x8D;
    let mut live = Live { source: tr!("Intel 内存控制器寄存器（MCHBAR）"), ddr: crate::i18n::t(ddr), verified: checked, ..Default::default() };
    if ddr.starts_with("LP") {
        live.note = tr!("板载 LPDDR 内存的通道布局不同，实时时序暂不支持");
        return Ok(live);
    }
    if ddr != "DDR4" {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    let bclk = m.d(BCLK_FREQ).map(|k| k as f64 / 1000.0).filter(|b| (80.0..130.0).contains(b));
    live.bclk = bclk;
    let bios = m.d(MC_BIOS_DATA).unwrap_or(0);
    // DDR4 on Tiger Lake: one channel per controller
    let mut mcs = vec![];
    let mut sizes = vec![];
    for mc in 0..2u64 {
        let Some(dimm) = m.d(mc * MC1 + MAD_DIMM_CH0) else { continue };
        let s = mad_dimms(dimm);
        if !s.0.is_empty() {
            mcs.push(mc);
            sizes.push(s);
        }
    }
    if mcs.is_empty() {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    let speed_of = |r: &TglRegs| qclk_rate(r.0, tgl_gear(r.1[0][5]), bios, bclk.unwrap_or(100.0));
    // the points the controller uses when idle (a short look before and after), and the top point
    // under a short memory load
    let mut points: Vec<f64> = vec![];
    let look = |points: &mut Vec<f64>| {
        for _ in 0..30 {
            if let Some(s) = tgl_stable(&m, &mcs).as_ref().and_then(speed_of) {
                if !points.contains(&s) {
                    points.push(s);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    look(&mut points);
    let top = {
        let _load = MemLoad::start();
        tgl_stable(&m, &mcs)
    }
    .ok_or_else(|| tr!("内存控制器里没有读到有效的时序"))?;
    look(&mut points);
    let gear = tgl_gear(top.1[0][5]);
    live.speed = speed_of(&top);
    live.gear = format!("Gear {gear}");
    live.cmd_rate = intel_cmd_rate(top.1[0][5]);
    if let Some(s) = live.speed {
        if !points.contains(&s) {
            points.push(s);
        }
    }
    let tck = live.speed.map(|s| 2000.0 / s);
    for (i, mc) in mcs.iter().enumerate() {
        let [pre, act, odt, rftp, pwrdn, _, rdrd, rdwr, wrrd, wrwr] = top.1[i];
        let t = tgl_channel(pre, act, [rdrd, rdwr, wrrd, wrwr], odt, rftp, pwrdn, tck);
        if t.cl == 0 || t.rcd == 0 {
            continue;
        }
        let (dimms, ranks) = sizes[i].clone();
        live.channels.push(Channel { label: tr!("控制器 {mc}（通道 {c}）", mc, c = (b'A' + *mc as u8) as char), dimms, ranks, t });
        live.controllers += 1;
    }
    if live.channels.is_empty() {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    live.uniform = live.channels.windows(2).all(|w| w[0].t == w[1].t);
    points.sort_by(f64::total_cmp);
    let mut notes = vec![];
    if !checked {
        notes.push(tr!("这一代 Intel 平台的寄存器解码还没有在真机上核对过，数值仅供参考。"));
    }
    if points.len() > 1 {
        let list = points.iter().map(|s| format!("{s:.0}")).collect::<Vec<_>>().join(" / ");
        notes.push(tr!("内存控制器开着 SAGV：按负载在 {list} MT/s 之间自动切换，空闲时切换得很频繁。下面是满速那一档的时序（读取时让内存短暂忙了一下）。", list));
    }
    let sep = if matches!(crate::i18n::current(), "zh-CN" | "zh-TW" | "ja") { "" } else { " " };
    live.note = notes.join(sep);
    Ok(live)
}

// ------------------------------------------------------------------ AMD

/// Data rate (MT/s), the GDM text and the command rate from UMC register 0x200 (pure: also used by
/// the tests).
pub fn amd_speed(cfg: u32, ddr5: bool) -> (Option<f64>, String, String) {
    if ddr5 {
        // Zen 4 / 5: MEMCLK in MHz in [15:0] (0x0BB8 = 3000 → DDR5-6000; checked on a 7950X3D), 2T
        // command rate bit 17, GDM bit 18 (ZenStates-Core's DDR5Dictionary). 1T with bit 17 clear is
        // what HWiNFO showed on the 8700G and the 9700X; no 2T set-up was there to try the other way.
        let s = (cfg & 0xFFFF) as f64 * 2.0;
        let cr = if cfg >> 17 & 1 == 1 { "2T" } else { "1T" };
        let gdm = if cfg >> 18 & 1 == 1 { tr!("GDM 开") } else { tr!("GDM 关") };
        ((3000.0..12000.0).contains(&s).then_some(s), gdm, cr.into())
    } else {
        // Zen 2/3: MEMCLK ratio × 33.3 MHz; GDM bit 11, 2T command rate bit 10 (as ZenTimings reads them)
        let s = (cfg & 0x7F) as f64 * 200.0 / 3.0;
        let cr = if cfg >> 10 & 1 == 1 { "2T" } else { "1T" };
        ((1000.0..6000.0).contains(&s).then_some(s.round()), if cfg >> 11 & 1 == 1 { tr!("GDM 开") } else { tr!("GDM 关") }, cr.into())
    }
}

/// Decode one UMC's timing registers; `g` reads the register at an offset from the UMC base
/// (0x204 …). Pure: also used by the tests.
///
/// Zen 3 (DDR4) and Zen 4 (DDR5) share the layout up to tWR: tCWL, tWTR_S and tWTR_L in 0x214
/// [5:0] / [12:8] / [22:16], tWR in 0x218 [7:0]. They differ in tRFC1: DDR5 in 0x268 [15:0]; DDR4 in
/// 0x260 [10:0] (tRFC2 [21:11], tRFC4 [31:22]), or in 0x264 when 0x260 holds the unused default
/// 0x21060138 (as ZenTimings picks it). DDR4 tREFI is 0x230 [15:0]. Checked against the SPD values
/// on a Ryzen 9 7950X3D (DDR5-6000 EXPO) and a Ryzen 9 5980HX (Cezanne, DDR4-3200 SO-DIMMs:
/// tWTR 4/12, tWR 24, tRFC 560 / 416 / 256, tREFI 12480 = 7.8 µs).
pub fn amd_channel(g: impl Fn(u64) -> u32, ddr5: bool, tck_ns: Option<f64>) -> Timings {
    let r = |o: u64| g(o) as u64;
    let (t1, t2, t3, t4, t5) = (r(0x204), r(0x208), r(0x20C), r(0x210), r(0x214));
    let wr = r(0x218);
    let nz = |v: u32| Some(v).filter(|v| *v > 0);
    // DDR5 keeps tRFC / tRFC2 (0x260 + 4 × CS) and tRFCsb (0x2C0 + 4 × CS) once per chip select:
    // the first enabled chip select's (CSEnable = bit 0 of BaseAddr 0x000 + 4 × CS or BaseAddrSec
    // 0x010 + 4 × CS) with a value, else the first that isn't the reset value, as ZenStates-Core
    // picks them. The 9700X's sticks sit in each channel's second slot: CS 2 / 3 enabled, tRFC in
    // 0x268, tRFCsb in 0x2C8 (494, as HWiNFO shows); 0x260 holds the reset value 0x00C00138.
    let cs_on = |cs: u64| (r(cs * 4) | r(0x10 + cs * 4)) & 1 == 1;
    let per_cs = |at: u64, val: &dyn Fn(u64) -> u64, unset: &dyn Fn(u64) -> bool| {
        let v: Vec<u64> = (0..4).map(|cs| val(r(at + cs * 4))).collect();
        (0..4u64).find(|cs| v[*cs as usize] != 0 && cs_on(*cs)).map(|cs| v[cs as usize]).or_else(|| v.iter().copied().find(|x| !unset(*x)))
    };
    let (rfc, rfc2, rfc4, rfcsb) = if ddr5 {
        let reg = per_cs(0x260, &|x| x, &|x| x == 0 || x == 0x00C0_0138);
        let f = |lo, hi| reg.filter(|v| *v != 0xFFFF_FFFF).and_then(|v| nz(bits(v, lo, hi)));
        let sb = per_cs(0x2C0, &|x| x & 0x7FF, &|x| x == 0).and_then(|v| nz(v as u32));
        (f(0, 15), f(16, 31), None, sb)
    } else {
        // DDR4: tRFC / tRFC2 / tRFC4 in [10:0] / [21:11] / [31:22] (the 5980HX: 560 / 416 / 256, its SPD's values)
        let reg = [r(0x260), r(0x264)].into_iter().find(|v| *v != 0 && *v != 0x2106_0138);
        let f = |lo, hi| reg.and_then(|v| nz(bits(v, lo, hi)));
        (f(0, 10), f(11, 21), f(22, 31), None)
    };
    // power-down: tCKE [28:24], tCPDED [20:16] (DDR4 [19:16]), tXP [5:0] (ZenStates-Core; the 9700X:
    // 13 / 20 as HWiNFO shows). DDR5 has no CKE pin, yet the 8700G's BIOS puts 6 in the tCKE field
    // and HWiNFO shows tCKE 6 there; the 9700X's field is 0 and HWiNFO leaves it empty, so it shows
    // when it isn't 0 (Phoenix 0x060F0D17: tCKE 6, tCPDED 15, tXP 23, 2026-12-18)
    let pd = r(0x254);
    // tREFI is 0x230 [15:0] on both (DDR5 per ZenStates-Core: 10126 at 5200 on the 9700X = 3.9 µs, JEDEC's)
    // 65535, the field's end, is a setting people choose; an unread register has every bit set
    // (X670E-I / 7800X3D, 2026-12-25: 0x0030FFFF in both UMCs)
    let refi = Some(r(0x230)).filter(|v| *v != 0xFFFF_FFFF).and_then(|v| nz(bits(v, 0, 15)));
    // turnarounds: DDR5 widens read→read SCL, write→write SD and read→write (ZenStates-Core's
    // DDR4 / DDR5 dictionaries); the 9700X's values are HWiNFO's (tRDRD 6 / 1 / 12 / 12, tWRWR
    // 19 / 1 / 10 / 10, tRDWR 19, tWRRD 8), and so are the 8700G's (Phoenix, dual-rank DDR5-6000:
    // tRDRD 8 / 1 / 14 / 14, tWRWR 23 / 1 / 13 / 13, tRDWR 22, tWRRD 6 on both UMCs). DDR4 on the 5980HX: HWiNFO showed the same turnarounds and
    // tCKE / tXP / tCPDED on both channels, and the fields JEDEC fixes in this block read as JEDEC sets
    // them (0x22C tZQoper 512 / tZQCS 128, 0x234 tMOD 24 / tMRD 8, 0x238 tDLLK 1024 / tXS = tRFC + 10 ns)
    let (rr, ww, rw) = (r(0x220), r(0x224), r(0x228));
    let amd_turn = (rr != 0 || ww != 0 || rw != 0).then(|| AmdTurn {
        rdrd: [bits(rr, 24, if ddr5 { 29 } else { 27 }), bits(rr, 16, 19), bits(rr, 8, 11), bits(rr, 0, 3)],
        wrwr: [bits(ww, 24, 29), bits(ww, 16, 19), bits(ww, 8, if ddr5 { 13 } else { 11 }), bits(ww, 0, 3)],
        rdwr: bits(rw, 8, if ddr5 { 13 } else { 12 }),
        wrrd: bits(rw, 0, 3),
    });
    Timings {
        cl: bits(t1, 0, 5),
        ras: bits(t1, 8, 14),
        rcd: bits(t1, 16, 21),
        rcd_wr: Some(bits(t1, 24, 29)).filter(|w| *w != bits(t1, 16, 21) && *w != 0),
        rc: bits(t2, 0, 7),
        rp: bits(t2, 16, 21),
        rrd_s: Some(bits(t3, 0, 4)),
        rrd_l: Some(bits(t3, 8, 12)),
        rtp: Some(bits(t3, 24, 28)),
        faw: Some(bits(t4, 0, 7)),
        cwl: nz(bits(t5, 0, 5)),
        wtr_s: nz(bits(t5, 8, 12)),
        wtr_l: nz(bits(t5, 16, 22)),
        wr: nz(bits(wr, 0, 7)),
        rfc,
        rfc_ns: rfc.zip(tck_ns).map(|(c, t)| (c as f64 * t * 10.0).round() / 10.0),
        refi,
        rfc2,
        rfc4,
        rfcsb,
        cke: nz(bits(pd, 24, 28)),
        xp: nz(bits(pd, 0, 5)),
        cpded: nz(bits(pd, 16, if ddr5 { 20 } else { 19 })),
        amd_turn,
        ..Default::default()
    }
}

/// The offset of the timing registers the controller runs now. On DDR5 the registers 0x200–0x2DF
/// exist once per memory P-state, 0x100 apart, and DebugMisc 0xD6C [2:0] names the running one;
/// a set counts only when its memory clock isn't 0 (ZenStates-Core `Ddr5Timings.MapRegisterAddress`).
/// Phoenix (8700G) has no such register: 0xD6C reads 0xFFFFFFFF in both UMCs, and the base set is
/// the one HWiNFO shows. Pure: `g` reads at an offset from the UMC base.
pub fn amd_pstate_offset(g: impl Fn(u64) -> Option<u32>, ddr5: bool) -> u64 {
    if !ddr5 {
        return 0;
    }
    match g(0xD6C).filter(|v| *v != 0xFFFF_FFFF).map(|v| (v & 7) as u64) {
        Some(p @ 1..=3) if g(0x200 + p * 0x100).is_some_and(|c| c & 0xFFFF != 0) => p * 0x100,
        _ => 0,
    }
}

/// How many UMCs to look at. The consumer chips have two, and on Phoenix (Ryzen 7 8700G) the SMN
/// addresses of UMC 2 / 3 answer with UMC 0 / 1's registers, which would count as four channels.
/// Other models keep the old limit of four.
pub(crate) fn amd_umcs(family: u32, model: u32) -> u64 {
    match (family, model) {
        (0x17, 0x60..=0x7F) | (0x19, 0x20..=0x2F | 0x40..=0x7F) | (0x1A, 0x20..=0x2F | 0x40..=0x4F) => 2,
        _ => 4,
    }
}

fn amd(family: u32, model: u32) -> Result<Live, String> {
    let m = ring0::module(Mod::AmdFam17)?;
    let _l = BusLock::take(ring0::LOCK_PCI, 500).ok_or_else(|| tr!("PCI 配置空间正被其他监控程序占用，稍后再试"))?;
    let rd = |a: u64| m.call1("ioctl_read_smn", &[a]).ok().map(|v| v as u32);
    let ddr5 = crate::msr::amd_ddr5(family, model);
    let mut live = Live { source: tr!("AMD 内存控制器（UMC，经 SMN 读取）"), ddr: if ddr5 { "DDR5" } else { "DDR4" }.into(), verified: false, ..Default::default() };
    // checked on real hardware: Raphael (Ryzen 7000 desktop, model 60h–6Fh) against the modules'
    // EXPO values, Dragon Range (Ryzen 7045HX, the same model 61h) on a 7945HX against HWiNFO's
    // Memory Timings window, every timing and the turnarounds on both controllers, Cezanne (Ryzen 5000 mobile, 50h–5Fh) against SPD, Phoenix (Ryzen 7 8700G, 75h)
    // against HWiNFO; Hawk Point (78h–7Fh) has the same Zen 4 UMC; Granite Ridge (Ryzen 9000
    // desktop, family 1Ah model 40h–4Fh) on a 9700X against HWiNFO's memory page, and on a 9950X
    // (2 CCDs, ASUS ROG CROSSHAIR X870E APEX, BIOS 2103, DDR5-6200 GDM on, 2026-12-19) every timing
    // and turnaround against HWiNFO 8.44's Memory Timings window and text report, on both UMCs
    // (MC#0 CH#0 / CH#1, MC#1 CH#0): identical, UMC 0 = UMC 1 there. HWiNFO's tWTP (59) is tWR + 11
    // again (tWR 48, tCWL 26): the third PC where that holds, with tCWL 38, 38 and now 26, so it does
    // not depend on tCWL; still not shown, since the formula is HWiNFO's and nowhere documented
    let checked = match (family, model) {
        (0x19, 0x60..=0x6F) => Some(tr!("主要时序已在 Ryzen 9 7950X3D 上和内存条的 EXPO 数值核对过，全部时序（包括换向时序）已在 Ryzen 9 7945HX 上和 HWiNFO 逐项核对过；其他 Ryzen 7000 型号没有逐一验证")),
        (0x19, 0x50..=0x5F) => Some(tr!("主要时序已在 Ryzen 9 5980HX 上和内存条的 SPD 数值核对过；其他 Ryzen 5000 型号没有逐一验证")),
        (0x19, 0x74..=0x7F) => Some(tr!("主要时序已在 Ryzen 7 8700G 上和 HWiNFO 逐项核对过；其他 Ryzen 8000G 型号没有逐一验证")),
        (0x1A, 0x40..=0x4F) => Some(tr!("主要时序已在 Ryzen 7 9700X 上、全部时序（包括换向时序）已在 Ryzen 9 9950X 上和 HWiNFO 逐项核对过；其他 Ryzen 9000 型号没有逐一验证")),
        _ => None,
    };
    live.verified = checked.is_some();
    live.note = checked.unwrap_or_else(|| tr!("这一代 AMD 平台的寄存器解码还没有在真机上核对过，数值仅供参考"));
    for n in 0..amd_umcs(family, model) {
        let base = 0x50000 + n * 0x100000;
        let off = amd_pstate_offset(|o| rd(base + o), ddr5);
        if off != 0 {
            live.pstate = Some(off / 0x100);
        }
        // the chip-select registers below 0x200 exist once; only 0x200–0x2DF follow the memory P-state
        let at = move |o: u64| base + if (0x200..0x2E0).contains(&o) { o + off } else { o };
        let Some(t1) = rd(at(0x204)) else { continue };
        if t1 == 0 || t1 == 0xFFFF_FFFF {
            continue;
        }
        if live.channels.is_empty() {
            (live.speed, live.gear, live.cmd_rate) = amd_speed(rd(at(0x200)).unwrap_or(0), ddr5);
        }
        let t = amd_channel(|o| rd(at(o)).unwrap_or(0), ddr5, live.speed.map(|s| 2000.0 / s));
        if t.cl == 0 {
            continue;
        }
        live.channels.push(Channel { label: format!("UMC {n}"), t, ..Default::default() });
        live.controllers += 1;
    }
    if live.channels.is_empty() {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    // the BIOS trains each UMC's turnarounds on its own (the 9700X: read→write 19 on UMC 0, 20 on
    // UMC 1), so they don't split the main table; the window shows each UMC's value where they differ
    let main = |t: &Timings| Timings { amd_turn: None, ..t.clone() };
    live.uniform = live.channels.windows(2).all(|w| main(&w[0].t) == main(&w[1].t));
    Ok(live)
}

// ------------------------------------------------------------------ diagnostics

pub fn dump() -> String {
    let (vendor, family, model) = ident();
    let mut r = format!("cpu family {family:#X} model {model:#X}\n");
    match vendor {
        Vendor::Intel => match ring0::module(Mod::IntelMchbar) {
            Ok(m) => {
                let m = Mch(m);
                if let Ok(a) = m.0.call1("ioctl_get_mchbar_addr", &[]) {
                    r.push_str(&format!("MCHBAR @ {a:#X}\n"));
                }
                let mut regs: Vec<u64> = vec![0x5918, 0x5E00, 0x5E04, 0x5F60];
                for mc in 0..2u64 {
                    regs.extend([0xD800, 0xD804, 0xD808, 0xD80C, 0xD810, 0xD814].map(|o| mc * MC1 + o));
                    for ch in 0..2u64 {
                        let b = mc * MC1 + ch * CH1;
                        regs.extend((0xE000..=0xE07C).step_by(4).map(|o: u64| b + o));
                        regs.push(b + SC_GS_CFG);
                        regs.extend((0xE430..=0xE45C).step_by(4).map(|o: u64| b + o));
                    }
                }
                for o in regs {
                    match m.d(o) {
                        Some(v) => r.push_str(&format!("{o:#07X} = {v:#010X}\n")),
                        None => r.push_str(&format!("{o:#07X} : read failed\n")),
                    }
                }
            }
            Err(e) => r.push_str(&format!("{e}\n")),
        },
        Vendor::Amd => match ring0::module(Mod::AmdFam17) {
            Ok(m) => {
                let Some(_l) = BusLock::take(ring0::LOCK_PCI, 500) else {
                    r.push_str("PCI config space busy (lock held by another program), UMC not read\n");
                    return r;
                };
                for n in 0..2u64 {
                    for o in (0x200..=0x2FCu64).step_by(4).chain([0x000, 0x004, 0x008, 0x00C, 0x010, 0x014, 0x018, 0x01C, 0x020, 0x030, 0x080, 0xD00, 0xD6C, 0xDF0]) {
                        let a = 0x50000 + n * 0x100000 + o;
                        match m.call1("ioctl_read_smn", &[a]) {
                            Ok(v) => r.push_str(&format!("SMN {a:#08X} = {v:#010X}\n")),
                            Err(c) => r.push_str(&format!("SMN {a:#08X} : {}\n", ring0::err_text(c))),
                        }
                    }
                }
            }
            Err(e) => r.push_str(&format!("{e}\n")),
        },
        Vendor::Other => r.push_str("unknown CPU vendor\n"),
    }
    match read() {
        Ok(l) => r.push_str(&format!("decoded: {l:?}\n")),
        Err(e) => r.push_str(&format!("decode: {e}\n")),
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(v: &mut u64, lo: u32, x: u64) {
        *v |= x << lo;
    }

    #[test]
    fn intel_decode() {
        // DDR4-3600 18-22-22-42, tCWL 16, tWR 24 → tWRPRE = 16 + 4 + 24 = 44, tRTP 14, tRFC 630, tREFI 14040
        let mut pre = 0u64;
        put(&mut pre, 0, 22);
        put(&mut pre, 13, 14);
        put(&mut pre, 32, 44);
        put(&mut pre, 42, 42);
        put(&mut pre, 51, 22);
        let mut odt = 0u64;
        put(&mut odt, 16, 18);
        put(&mut odt, 24, 16);
        let mut act = 0u64;
        put(&mut act, 0, 40);
        put(&mut act, 9, 9);
        put(&mut act, 15, 6);
        let mut rftp = 0u64;
        put(&mut rftp, 0, 14040);
        put(&mut rftp, 18, 630);
        let t = intel_channel(pre, act, 0x0A0A_0404, 0, 0, 0, 0, odt, rftp, false, Some(2000.0 / 3600.0));
        assert_eq!(t.short(), "18-22-22-42");
        assert_eq!(t.rc, 64);
        assert_eq!(t.cwl, Some(16));
        assert_eq!(t.wr, Some(24));
        assert_eq!(t.rtp, Some(14));
        assert_eq!(t.faw, Some(40));
        assert_eq!((t.rrd_s, t.rrd_l), (Some(6), Some(9)));
        assert_eq!(t.rfc, Some(630));
        assert_eq!(t.rfc_ns, Some(350.0));
        assert_eq!(t.refi, Some(14040));
        assert_eq!(t.rdrd, Some([4, 4, 10, 10]));
        assert_eq!(t.rcd_wr, None);
    }

    /// UMC 0 registers read on a Ryzen 9 7950X3D with 2 × G.Skill F5-6000J3040G32G
    /// (EXPO 6000 30-40-40-96, tRC 136, tWR 90, tRFC1 295 ns / tRFC2 160 ns), ring0-diag 2026-12-12.
    fn raphael_umc(o: u64) -> u32 {
        match o {
            0x200 => 0x80050BB8,
            0x204 => 0x2828601E,
            0x208 => 0x00280092,
            0x20C => 0x17000F08,
            0x210 => 0x00000020,
            0x214 => 0x001E081C,
            0x218 => 0x0000005A,
            0x21C => 0x00000002,
            0x260 => 0x00C00138,
            0x268 => 0x01E00374,
            _ => 0,
        }
    }

    #[test]
    fn umc_counts() {
        assert_eq!(amd_umcs(0x19, 0x75), 2); // Ryzen 7 8700G
        assert_eq!(amd_umcs(0x19, 0x61), 2); // Ryzen 7000
        assert_eq!(amd_umcs(0x1A, 0x44), 2); // Ryzen 9000
        assert_eq!(amd_umcs(0x19, 0x11), 4); // EPYC Genoa: unchanged
    }

    /// UMC 0 on a Ryzen 7 8700G (MSI B850M POWER, 2 × KF556C36-32 dual-rank in A2 / B2, set to 6000
    /// by hand), ring0-diag 2026-12-18 (UMC 1 reads the same): same layout as Raphael. HWiNFO 8.60's
    /// Memory Timings window (MC #0 and MC #1) showed the same 32-38-38-96, tRC 134, tCWL 30, tWR 90,
    /// tWTR 8 / 30, tRFC / tRFC2 / tRFCsb 480 / 480 / 390, tREFI 11677, tCKE 6, tCPDED 15, tXP 23,
    /// CR 1 and the turnarounds asserted below.
    fn phoenix_umc(o: u64) -> u32 {
        match o {
            0x008 => 0x00000001, // CS 2 enabled
            0x00C => 0x00000201, // CS 3 enabled
            0x200 => 0xC0C50BB8,
            0x204 => 0x26266020,
            0x208 => 0x00260086,
            0x20C => 0x17000F08,
            0x210 => 0x00000020,
            0x214 => 0x001E081E,
            0x218 => 0x0000005A,
            0x21C => 0x00000002,
            0x220 => 0x08010E0E,
            0x224 => 0x17010D0D,
            0x228 => 0x01001606,
            0x230 => 0x00002D9D,
            0x254 => 0x060F0D17,
            0x260 => 0x00C00138,
            0x264 => 0x00C00138,
            0x268 => 0x01E001E0,
            0x26C => 0x01E001E0,
            0x2C8 => 0x005A0186,
            0x2CC => 0x005A0186,
            0xD6C => 0xFFFFFFFF, // no DebugMisc on Phoenix
            _ => 0,
        }
    }

    #[test]
    fn amd_phoenix_decode() {
        let (speed, gdm, cr) = amd_speed(phoenix_umc(0x200), true);
        assert_eq!(speed, Some(6000.0));
        // CR 1T as HWiNFO shows; HWiNFO doesn't show GDM, so bit 18's "on" is unconfirmed here
        assert_eq!((gdm.as_str(), cr.as_str()), ("GDM 开", "1T"));
        assert_eq!(amd_pstate_offset(|o| Some(phoenix_umc(o)), true), 0);
        let t = amd_channel(phoenix_umc, true, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "32-38-38-96");
        assert_eq!(t.rc, 134); // tRAS + tRP
        assert_eq!((t.cwl, t.wr, t.wtr_s, t.wtr_l), (Some(30), Some(90), Some(8), Some(30)));
        assert_eq!(t.rfc, Some(480));
        assert_eq!(t.rfc_ns, Some(160.0));
        assert_eq!((t.rfc2, t.rfcsb, t.refi), (Some(480), Some(390), Some(11677)));
        assert_eq!((t.cke, t.cpded, t.xp), (Some(6), Some(15), Some(23)));
        // HWiNFO: same chipselect 1, same bank group 8 / 23, "different bank group" (AMD's SD) 14 / 13,
        // different DIMM 14 / 13; read→write 22 and write→read 6 in every column
        assert_eq!(t.amd_turn, Some(AmdTurn { rdrd: [8, 1, 14, 14], wrwr: [23, 1, 13, 13], rdwr: 22, wrrd: 6 }));
    }

    #[test]
    fn amd_zen4_decode() {
        let (speed, gear, cr) = amd_speed(raphael_umc(0x200), true);
        assert_eq!(speed, Some(6000.0));
        assert_eq!((gear.as_str(), cr.as_str()), ("GDM 开", "1T"));
        let t = amd_channel(raphael_umc, true, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "30-40-40-96");
        assert_eq!(t.rcd_wr, None); // write RCD 40 = read RCD
        // the BIOS keeps the JEDEC tRC in ns (48.666 ns → 146 at 6000), not EXPO's 136
        assert_eq!(t.rc, 146);
        assert_eq!(t.cwl, Some(28));
        assert_eq!(t.wr, Some(90));
        // DDR5 JEDEC at tCK 0.333 ns: tWTR_S 2.5 ns → 8, tWTR_L 10 ns → 30, tRTP 7.5 ns → 23, tRRD_L 5 ns → 15
        assert_eq!((t.wtr_s, t.wtr_l), (Some(8), Some(30)));
        assert_eq!(t.rtp, Some(23));
        assert_eq!((t.rrd_s, t.rrd_l), (Some(8), Some(15)));
        assert_eq!(t.faw, Some(32));
        assert_eq!(t.rfc, Some(884));
        assert_eq!(t.rfc_ns, Some(294.7));
        assert_eq!(t.rfc2, Some(480)); // EXPO's tRFC2 160 ns
    }

    /// UMC 1 on a Ryzen 7 7800X3D (ROG STRIX X670E-I, 2 × 32 GB F5-6000J3040G32G, EXPO), ring0-diag
    /// 2026-12-25: its BIOS runs tREFI at the field's end, 65535, which was dropped as unread.
    #[test]
    fn amd_longest_refresh_interval() {
        let umc = |refi: u32| {
            move |o: u64| match o {
                0x008 => 0x00000001,
                0x00C => 0x04000001,
                0x200 => 0x80050BB8,
                0x204 => 0x2828601E,
                0x208 => 0x00280092,
                0x20C => 0x17000F08,
                0x210 => 0x00000020,
                0x214 => 0x001E081C,
                0x218 => 0x0000005A,
                0x21C => 0x00000002,
                0x220 => 0x08010909,
                0x224 => 0x17010909,
                0x228 => 0x00001408,
                0x230 => refi,
                0x254 => 0x000F0D17,
                0x260 | 0x264 => 0x00C00138,
                0x268 | 0x26C => 0x01E00374,
                0x2C8 | 0x2CC => 0x005A0186,
                0xD6C => 0x0B0008F8,
                _ => 0,
            }
        };
        let (speed, gdm, cr) = amd_speed(umc(0)(0x200), true);
        assert_eq!((speed, gdm.as_str(), cr.as_str()), (Some(6000.0), "GDM 开", "1T"));
        let read = |refi| amd_channel(umc(refi), true, speed.map(|s| 2000.0 / s));
        let t = read(0x0030_FFFF);
        assert_eq!((t.short().as_str(), t.rc, t.refi), ("30-40-40-96", 146, Some(65535)));
        assert_eq!((t.rfc, t.rfc2, t.rfcsb), (Some(884), Some(480), Some(390)));
        assert_eq!(t.amd_turn, Some(AmdTurn { rdrd: [8, 1, 9, 9], wrwr: [23, 1, 9, 9], rdwr: 20, wrrd: 8 }));
        // a register that gave nothing is still no value, the refresh cycle times' included
        assert_eq!((read(0xFFFF_FFFF).refi, read(0).refi), (None, None));
        let blank = amd_channel(|o| if (0x260..0x270).contains(&o) { 0xFFFF_FFFF } else { umc(0)(o) }, true, None);
        assert_eq!((blank.rfc, blank.rfc2), (None, None));
    }

    #[test]
    fn amd_refresh_per_chip_select() {
        // DDR5: the first enabled chip select with a value wins, even over an earlier set register
        let g = |o: u64| match o {
            0x004 => 1,                   // CS 1 enabled
            0x260 => 0x0100_0200,         // CS 0, not enabled: left alone
            0x264 => 0x0123_0456,
            0x2C0 => 0x0000_0100,
            0x2C4 => 0x004E_0099,         // [10:0] only
            _ => 0,
        };
        let t = amd_channel(g, true, None);
        assert_eq!((t.rfc, t.rfc2, t.rfcsb), (Some(0x456), Some(0x123), Some(0x99)));
        // chip selects unreadable or none enabled: the first register that isn't the reset value
        let h = |o: u64| match o {
            0x260 => 0x00C0_0138,
            0x264 => 0x0123_0456,
            0x2C8 => 0x0000_0077,
            _ => 0,
        };
        let t = amd_channel(h, true, None);
        assert_eq!((t.rfc, t.rfc2, t.rfcsb), (Some(0x456), Some(0x123), Some(0x77)));
        // DDR4 has tCKE, and tCPDED is one bit narrower
        let d4 = amd_channel(|o| if o == 0x254 { 0x0A1F_0005 } else { 0 }, false, None);
        assert_eq!((d4.cke, d4.cpded, d4.xp), (Some(0xA), Some(0xF), Some(5)));
    }

    /// UMC 0 on a Ryzen 7 9700X (Granite Ridge, family 1Ah model 44h; ASUS ROG CROSSHAIR X870E HERO,
    /// 2 × G.Skill F5-5200J4040A48G at 5200), ring0-diag 2026-12-18. HWiNFO 8.60's memory page showed
    /// the same 40-40-40-83, tRC 125, tRFC 1065, tRTP 20, tWR 78, tRRD_L / tRRD_S 13 / 8 and tFAW 32
    /// and 1T, plus the turnarounds tRDRD 1 (SC) / 6 (SCL) / 12 / 12, tWRWR 1 / 19 / 10 / 10, tRDWR 19
    /// and tWRRD 8.
    fn granite_ridge_umc(o: u64) -> u32 {
        match o {
            0x200 => 0x80050A28,
            0x204 => 0x28285328,
            0x208 => 0x0028007D,
            0x20C => 0x14000D08,
            0x210 => 0x00000020,
            0x214 => 0x001A0726,
            0x218 => 0x0000004E,
            0x21C => 0x00000002,
            0x220 => 0x06010C0C,
            0x224 => 0x13010A0A,
            0x228 => 0x00001308,
            0x230 => 0x00C0278E,
            0x254 => 0x000D0D14,
            0x260 => 0x00C00138,
            0x264 => 0x00C00138,
            0x268 => 0x023C0429,
            0x26C => 0x023C0429,
            0x2C8 => 0x004E01EE,
            0x2CC => 0x004E01EE,
            // chip selects 2 / 3 enabled (BaseAddr / BaseAddrSec bit 0): the sticks sit in the second slots
            0x008 => 0x00000001,
            0x00C => 0x00000401,
            0x018 => 0x08000001,
            0x01C => 0x08000401,
            _ => 0,
        }
    }

    #[test]
    fn amd_zen5_decode() {
        let (speed, gear, cr) = amd_speed(granite_ridge_umc(0x200), true);
        assert_eq!(speed, Some(5200.0));
        assert_eq!((gear.as_str(), cr.as_str()), ("GDM 开", "1T"));
        let t = amd_channel(granite_ridge_umc, true, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "40-40-40-83");
        assert_eq!(t.rcd_wr, None);
        assert_eq!(t.rc, 125);
        assert_eq!(t.rtp, Some(20));
        assert_eq!(t.wr, Some(78));
        assert_eq!((t.rrd_s, t.rrd_l), (Some(8), Some(13)));
        assert_eq!(t.faw, Some(32));
        assert_eq!(t.rfc, Some(1065));
        assert_eq!(t.rfc_ns, Some(409.6));
        // not on HWiNFO's page; JEDEC at tCK 0.385 ns: tCWL = CL − 2, tWTR_S 2.5 ns → 7, tWTR_L 10 ns → 26
        assert_eq!(t.cwl, Some(38));
        assert_eq!((t.wtr_s, t.wtr_l), (Some(7), Some(26)));
        assert_eq!(t.refi, Some(10126)); // 3.9 µs
        // HWiNFO 8.60's Memory Timings window: tRFC2 572, tRFCsb 494, tCPDED 13, tXP 20, tCKE empty
        assert_eq!((t.rfc2, t.rfc4, t.rfcsb), (Some(572), None, Some(494)));
        assert_eq!((t.cpded, t.xp, t.cke), (Some(13), Some(20), None));
        assert_eq!(t.amd_turn, Some(AmdTurn { rdrd: [6, 1, 12, 12], wrwr: [19, 1, 10, 10], rdwr: 19, wrrd: 8 }));
        assert_eq!(t.rdrd, None); // Intel's table stays empty
    }

    #[test]
    fn amd_turn_widths() {
        // DDR4 reads read→read SCL [27:24], write→write SD [11:8] and read→write [12:8]; DDR5 two bits more
        let g = |o: u64| match o {
            0x220 => 0x3F00_0000,
            0x224 => 0x0000_3F00,
            0x228 => 0x0000_3F00,
            _ => 0,
        };
        let d4 = amd_channel(g, false, None).amd_turn.unwrap();
        let d5 = amd_channel(g, true, None).amd_turn.unwrap();
        assert_eq!((d4.rdrd[0], d4.wrwr[2], d4.rdwr), (0xF, 0xF, 0x1F));
        assert_eq!((d5.rdrd[0], d5.wrwr[2], d5.rdwr), (0x3F, 0x3F, 0x3F));
        assert_eq!(amd_channel(|_| 0, true, None).amd_turn, None);
    }

    #[test]
    fn amd_pstate_sets() {
        // P-state 0 (the 9700X: DebugMisc reads 0) or DDR4: the base set
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0x200 { 0x0A28 } else { 0 }), true), 0);
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0xD6C { 2 } else { 0x0A28 }), false), 0);
        // P-state 2 with a programmed set at 0x400
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0xD6C { 2 } else { 0x0A28 }), true), 0x200);
        // a set with memory clock 0, an out-of-range state or an unreadable register: the base set
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0xD6C { 1 } else { 0 }), true), 0);
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0xD6C { 5 } else { 0x0A28 }), true), 0);
        assert_eq!(amd_pstate_offset(|_| None, true), 0);
        // Phoenix: the register reads all ones (7 would be out of range anyway; say it outright)
        assert_eq!(amd_pstate_offset(|o| Some(if o == 0xD6C { 0xFFFF_FFFF } else { 0x0A28 }), true), 0);
    }

    /// UMC 0 registers read on a Ryzen 9 5980HX (Cezanne) with 2 × Kingston KF3200C20S4/16G
    /// (SPD: DDR4-3200 20-22-22-42, tRC 74, tWR 24, tWTR 4/12, tRFC 560/416/256), ring0-diag 2026-12-12.
    fn cezanne_umc(o: u64) -> u32 {
        match o {
            0x200 => 0x00001930,
            0x204 => 0x16162A14,
            0x208 => 0x0016004A,
            0x20C => 0x0C000907,
            0x210 => 0x00000022,
            0x214 => 0x000C0412,
            0x218 => 0x00000018,
            0x21C => 0x00000800,
            // the same values in every ring0-diag file of that PC (2026-12-12 … 12-18), both UMCs
            0x220 => 0x45010404,
            0x224 => 0x45010606,
            0x228 => 0x01000902,
            0x22C => 0x0C420080,
            0x230 => 0x000030C0,
            0x234 => 0x18101808,
            0x238 => 0x04000240,
            0x254 => 0x0904000A,
            0x260 => 0x400D0230,
            0x264 => 0x21060138,
            _ => 0,
        }
    }

    #[test]
    fn amd_zen3_decode() {
        let (speed, gear, cr) = amd_speed(cezanne_umc(0x200), false);
        assert_eq!((speed, gear.as_str(), cr.as_str()), (Some(3200.0), "GDM 开", "1T"));
        let t = amd_channel(cezanne_umc, false, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "20-22-22-42");
        assert_eq!(t.rcd_wr, None);
        assert_eq!(t.rc, 74);
        assert_eq!(t.cwl, Some(18));
        // tWTR / tWR sit where Zen 4 has them, not in 0x218 / 0x21C
        assert_eq!((t.wtr_s, t.wtr_l), (Some(4), Some(12)));
        assert_eq!(t.wr, Some(24));
        assert_eq!(t.rtp, Some(12));
        assert_eq!((t.rrd_s, t.rrd_l), (Some(7), Some(9)));
        assert_eq!(t.faw, Some(34));
        assert_eq!((t.rfc, t.rfc_ns), (Some(560), Some(350.0)));
        assert_eq!((t.rfc2, t.rfc4, t.rfcsb), (Some(416), Some(256), None));
        assert_eq!(t.refi, Some(12480)); // 7.8 µs at 1600 MHz
        // turnarounds and power-down exit, as HWiNFO 8.60 showed them (tRDRD_sc / _sg / _dr / _dd
        // 1 / 5 / 4 / 4 = SC / SCL / SD / DD); tXP 10 = JEDEC's 6 ns
        assert_eq!(t.amd_turn, Some(AmdTurn { rdrd: [5, 1, 4, 4], wrwr: [5, 1, 6, 6], rdwr: 9, wrrd: 2 }));
        assert_eq!((t.cke, t.xp), (Some(9), Some(10)));
        assert!(t.rdrd.is_none());
        // the fields JEDEC fixes in the same register block, which confirm the layout on this chip
        let f = |o: u64, lo: u32, hi: u32| bits(cezanne_umc(o) as u64, lo, hi);
        assert_eq!((f(0x22C, 8, 19), f(0x22C, 0, 7)), (512, 128)); // tZQoper, tZQCS
        assert_eq!((f(0x234, 8, 13), f(0x234, 0, 5), f(0x234, 24, 29), f(0x234, 16, 21)), (24, 8, 24, 16)); // tMOD, tMRD, tMOD_PDA, tMRD_PDA
        assert_eq!((f(0x238, 16, 26), f(0x238, 0, 10)), (1024, 576)); // tDLLK, tXS = (350 + 10) ns / 0.625 ns
        // tRFC in 0x264 when 0x260 holds the unused default
        let swapped = |o: u64| match o {
            0x260 => 0x21060138,
            0x264 => 0x400D0230,
            _ => cezanne_umc(o),
        };
        assert_eq!(amd_channel(swapped, false, None).rfc, Some(560));
    }

    /// MC0's registers on the 13900KS test PC (4 × 8 GB TEAMGROUP-UD4-3600, Samsung B-die, XMP
    /// 3600 14-15-15-35 at 1.45 V, ASUS BIOS 4505), from its elevated diagnostics file of
    /// 2026-12-17. HWiNFO 8.60 showed 1800 MHz, 14-15-15-35, tRC 50, tRFC 630, 2T, Gear 1 there.
    #[test]
    fn real_13900ks_ddr4() {
        let pre = 0x0078_8C2A_u64 << 32 | 0x0F41_800F;
        let pwrdn = 0x3106_602A_u64 << 32 | 0x026B_0588;
        let (speed, gear) = intel_speed(Some(0x2E00_0490), 0x79E0_0124, 100_000.0 / 1000.0);
        assert_eq!((speed, gear), (Some(3600.0), 1));
        let t = intel_channel(pre, 0x1804_9226, 0x0C0B_0488, 0x110E_0A0A, 0x1830_3222, 0x0B0B_0408, pwrdn, 0x0E0E_0001, 0x09D8_36D9, false, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "14-15-15-35");
        assert_eq!((t.rc, t.rfc, t.rfc_ns), (50, Some(630), Some(350.0)));
        assert_eq!(intel_cmd_rate(0x3FC0_0028), "2T");
        // the same as the sticks' XMP profile
        assert_eq!((t.faw, t.rrd_s, t.rrd_l), (Some(38), Some(9), Some(9)));
        // the rest as HWiNFO 8.60's Memory Timings window showed them on 2026-12-18 (tWRPRE 42, tRDPRE 12, tWR 24 …), and
        // the 16 turnarounds in its Same / Different Bank Group and Same / Different DIMM columns
        assert_eq!((t.cwl, t.wr, t.rtp, t.refi, t.cke, t.xp), (Some(14), Some(24), Some(12), Some(14041), Some(8), Some(11)));
        assert_eq!((t.rdrd, t.rdwr, t.wrrd, t.wrwr), (Some([8, 4, 11, 12]), Some([10, 10, 14, 17]), Some([34, 25, 12, 12]), Some([8, 4, 11, 11])));
        assert_eq!((t.wtr_s, t.wtr_l), (Some(5), Some(14)));
        // two single-rank 8 GB sticks on MC0
        assert_eq!(mad_dimms(0xD010_1810), (vec![8.0, 8.0], vec![1, 1]));
    }

    #[test]
    fn intel_freq() {
        // DDR4-3600 Gear 1 on the 133 MHz reference: ratio 27
        assert_eq!(intel_speed(Some(27 << 2), 0, 100.0), (Some(3600.0), 1));
        // DDR5-6000 Gear 2 on the 100 MHz reference: ratio 30
        assert_eq!(intel_speed(Some(30 << 2), 1 << 12 | 1 << 8, 100.0), (Some(6000.0), 2));
        // fall back to MC_BIOS_DATA's ratio
        assert_eq!(intel_speed(None, 24, 100.0), (Some(3200.0), 1));
    }

    /// Registers read on the i7-11800H (GIGABYTE AERO 15 YD, 2 × 32 GB DDR4-3200 SO-DIMM) at its
    /// three SAGV points, 2026-12-16; the expected values are HWiNFO's (tCL-tRCD-tRP-tRAS, tRFC)
    /// and the JEDEC DDR4 minimums in clocks (the rest).
    #[test]
    fn tgl_decode() {
        // (SA_PERF_STATUS, TC_PRE, TC_ACT, TC_ODT, TC_RFTP, TC_PWRDN, SC_GS_CFG), expected
        // (MT/s at BCLK 100, gear, CL, RCD, RP, RAS, RTP, FAW, RRD_L, RRD_S, RFC, REFI, CKE, XP);
        // HWiNFO's command rate at the three points: 1T, 2T, 1T
        let points: [((u64, u64, u64, u64, u64, u64, u64), (f64, u32, [u32; 14])); 3] = [
            ((0x2600_0020, 0x0000_1E48_0448_400F, 0x1801_0617, 0x070F_0010, 0x0496_207C, 0x141A_0706, 0xBF00_0320), (2133.0, 2, [15, 15, 15, 36, 8, 23, 6, 4, 587, 8316, 6, 7, 0, 0])),
            ((0x2600_0050, 0x0000_2658_0548_5013, 0x1801_481C, 0x0913_0010, 0x05BC_28A0, 0x1820_0807, 0x3FC0_0328), (2667.0, 1, [19, 19, 19, 44, 10, 28, 8, 5, 734, 10400, 7, 8, 0, 0])),
            ((0x2000_0030, 0x0000_2C6A_0608_6016, 0x1801_8922, 0x0A16_0020, 0x06E0_30C0, 0x1B27_0A08, 0xBF80_0320), (3200.0, 2, [22, 22, 22, 53, 12, 34, 9, 6, 880, 12480, 8, 10, 0, 0])),
        ];
        // TC_RDRD / TC_RDWR / TC_WRRD / TC_WRWR at the same points (2026-12-18, both controllers
        // alike), expected tCWL, tWR and the turnarounds [same / different bank group, different rank,
        // different DIMM]: HWiNFO's Memory Timings window at 2666 and 3200; at 2133 the JEDEC tWR
        // (15 ns) and the upper CWL
        type Turn = [u32; 4];
        let turns: [([u64; 4], (u32, u32, Turn, Turn, Turn, Turn)); 3] = [
            ([0x0A0A_0406, 0x0A0A_0A0A, 0x0C0C_181E, 0x0C0C_0406], (14, 16, [6, 4, 10, 10], [10, 10, 10, 10], [30, 24, 12, 12], [6, 4, 12, 12])),
            ([0x0E0E_0408, 0x0A0A_0A0A, 0x0C0C_1C23, 0x0909_0408], (18, 20, [8, 4, 14, 14], [10, 10, 10, 10], [35, 28, 12, 12], [8, 4, 9, 9])),
            ([0x0A0A_0408, 0x0C0C_0C0C, 0x0C0C_1E28, 0x0C0C_0408], (20, 24, [8, 4, 10, 10], [12, 12, 12, 12], [40, 30, 12, 12], [8, 4, 12, 12])),
        ];
        // tWTR_S / tWTR_L = tWRRD − tCWL − 4 − 2: HWiNFO 4 / 11 at 2666 and 4 / 14 at 3200
        let wtrs = [(4, 10), (4, 11), (4, 14)];
        for (((((perf, pre, act, odt, rftp, pwrdn, gs), (mts, gear, e)), cr), (turn, (cwl, wr, rdrd, rdwr, wrrd, wrwr))), (wtr_s, wtr_l)) in points.into_iter().zip(["1T", "2T", "1T"]).zip(turns).zip(wtrs) {
            assert_eq!(intel_cmd_rate(gs), cr);
            let g = tgl_gear(gs);
            assert_eq!((qclk_rate(bits(perf, 2, 9), g, 0x39E0_0014, 100.0), g), (Some(mts), gear));
            let t = tgl_channel(pre, act, turn, odt, rftp, pwrdn, Some(2000.0 / mts));
            let got = [t.cl, t.rcd, t.rp, t.ras, t.rtp.unwrap(), t.faw.unwrap(), t.rrd_l.unwrap(), t.rrd_s.unwrap(), t.rfc.unwrap(), t.refi.unwrap(), t.cke.unwrap(), t.xp.unwrap(), 0, 0];
            assert_eq!(got, e, "{mts}");
            assert_eq!(t.rc, t.ras + t.rp);
            assert_eq!((t.cwl, t.wr), (Some(cwl), Some(wr)), "{mts}");
            assert_eq!((t.rdrd, t.rdwr, t.wrrd, t.wrwr), (Some(rdrd), Some(rdwr), Some(wrrd), Some(wrwr)), "{mts}");
            assert_eq!((t.wtr_s, t.wtr_l), (Some(wtr_s), Some(wtr_l)), "{mts}");
        }
        // an unreadable turnaround register (0) shows nothing rather than four zeros
        assert_eq!(tgl_channel(0x0000_2C6A_0608_6016, 0, [0; 4], 0x0A16_0020, 0, 0, None).rdrd, None);
        // i9-13900KS, 4 × 8 GB DDR4-3600 XMP (2 per channel), both controllers: 2N, Gear 1
        assert_eq!((intel_cmd_rate(0x3FC0_0028), tgl_gear(0x3FC0_0028)), ("2T".to_string(), 1));
        assert_eq!(intel_cmd_rate(0x18), "N:1");
        // the 3200 point with the laptop's real BCLK (99.756 MHz): HWiNFO shows 1596.1 MHz
        assert_eq!(qclk_rate(12, 2, 0x39E0_0014, 99.756), Some(3192.0));
        // MAD_DIMM_CH0 0x40000240: one dual-rank 32 GB SO-DIMM
        assert_eq!(mad_dimms(0x4000_0240), (vec![32.0], vec![2]));
        assert_eq!(mad_dimms(0xFFFF_FFFF), (vec![], vec![]));
    }

    /// `read()` as the hardware page calls it, five times, with the time each took. Elevated,
    /// PawnIO needed.
    #[test]
    #[ignore]
    fn live_memtiming() {
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let r = read();
            let ms = t0.elapsed().as_millis();
            match r {
                Ok(l) => println!(
                    "{ms} ms: {} {:?} MT/s {} {} · {} · {:?} · note: {}",
                    l.ddr,
                    l.speed,
                    l.gear,
                    l.cmd_rate,
                    l.channels.iter().map(|c| format!("{} {:?} GB {}", c.label, c.dimms, c.t.short())).collect::<Vec<_>>().join(" | "),
                    l.channels.first().map(|c| &c.t),
                    l.note
                ),
                Err(e) => println!("{ms} ms: {e}"),
            }
        }
    }

    /// How the SAGV point (QCLK ratio in SA_PERF_STATUS) is spread over 1 s idle, then 1 s with
    /// a memory-copy load on one thread, then 1 s idle again. Elevated, PawnIO needed.
    #[test]
    #[ignore]
    fn live_sagv_load() {
        let m = Mch(ring0::module(Mod::IntelMchbar).expect("IntelMCHBAR"));
        let hist = |label: &str| {
            let mut h = std::collections::BTreeMap::new();
            let mut first = vec![];
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_millis() < 1000 {
                let r = bits(m.d(SA_PERF_STATUS).unwrap_or(0), 2, 9);
                *h.entry(r).or_insert(0u32) += 1;
                if first.last().map(|x: &(u128, u32)| x.1) != Some(r) && first.len() < 8 {
                    first.push((t0.elapsed().as_micros(), r));
                }
                std::thread::sleep(std::time::Duration::from_micros(500));
            }
            println!("{label}: ratio → samples {h:?}; first changes (µs, ratio) {first:?}");
        };
        hist("idle");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s2 = stop.clone();
        let th = std::thread::spawn(move || {
            let src = vec![1u8; 64 << 20];
            let mut dst = vec![0u8; 64 << 20];
            while !s2.load(std::sync::atomic::Ordering::Relaxed) {
                dst.copy_from_slice(&src);
                std::hint::black_box(&dst);
            }
        });
        hist("load");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        th.join().unwrap();
        hist("idle");
    }

    /// Reads MCHBAR ranges (`RIGWISE_MCH_RANGES`, e.g. "0xE000-0xE1FC,0x5E00-0x5E3C") twice in a
    /// row for `RIGWISE_POLL_SECS`, keeps the snapshots where both reads agree (no SAGV switch in
    /// between) and prints each state seen at least 3 times, with only the registers that differ
    /// between states. Elevated, PawnIO needed.
    /// MCHBAR dwords every 250 ms, printed with a Unix-ms time stamp whenever one changes, to line up
    /// with an HWiNFO log: `RIGWISE_MCH_POLL=0x5978-0x5980` (default: the PCU block 0x5940–0x59FC),
    /// `RIGWISE_POLL_SECS` (30). This found the graphics temperature at 0x5980 on Tiger Lake. Elevated, PawnIO.
    #[test]
    #[ignore]
    fn live_mch_poll() {
        let m = Mch(ring0::module(Mod::IntelMchbar).expect("IntelMCHBAR"));
        let secs: u64 = std::env::var("RIGWISE_POLL_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
        let range = std::env::var("RIGWISE_MCH_POLL").unwrap_or("0x5940-0x59FC".into());
        let hex = |s: &str| u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).expect("hex");
        let (a, b) = range.split_once('-').expect("a-b");
        let regs: Vec<u64> = (hex(a)..=hex(b)).step_by(4).collect();
        let t0 = std::time::Instant::now();
        let mut last: Vec<u64> = vec![];
        while t0.elapsed().as_secs() < secs {
            let now: Vec<u64> = regs.iter().map(|o| m.d(*o).unwrap_or(0xDEAD_BEEF)).collect();
            if now != last {
                let ch: Vec<String> = regs.iter().zip(&now).enumerate().filter(|(i, _)| last.get(*i) != Some(&now[*i])).map(|(_, (o, v))| format!("{o:#06X}={v:08X}")).collect();
                let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
                println!("{unix} {}", ch.join(" "));
                last = now;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }

    #[test]
    #[ignore]
    fn live_mchbar_states() {
        let m = Mch(ring0::module(Mod::IntelMchbar).expect("IntelMCHBAR"));
        let secs: u64 = std::env::var("RIGWISE_POLL_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
        let ranges = std::env::var("RIGWISE_MCH_RANGES").unwrap_or("0x5918-0x5918,0x5E00-0x5E3C,0xE000-0xE1FC,0xE400-0xE4FC".into());
        let hex = |s: &str| u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).expect("hex");
        let mut regs: Vec<u64> = vec![];
        for r in ranges.split(',') {
            let (a, b) = r.split_once('-').expect("range a-b");
            regs.extend((hex(a)..=hex(b)).step_by(4));
        }
        let read = || regs.iter().map(|o| m.d(*o).unwrap_or(0xDEAD_BEEF)).collect::<Vec<u64>>();
        // counters and status registers change all the time: leave out registers with many values
        let warm: Vec<Vec<u64>> = (0..300).map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            read()
        }).collect();
        let quiet: Vec<usize> = (0..regs.len())
            .filter(|i| {
                let mut v: Vec<u64> = warm.iter().map(|s| s[*i]).collect();
                v.sort();
                v.dedup();
                v.len() <= 6
            })
            .collect();
        let noisy: Vec<String> = (0..regs.len()).filter(|i| !quiet.contains(i)).map(|i| format!("{:#07X}", regs[i])).collect();
        let key = |s: &Vec<u64>| quiet.iter().map(|i| s[*i]).collect::<Vec<u64>>();
        let mut seen: Vec<(Vec<u64>, u32)> = vec![];
        let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        let (mut tries, mut stable) = (0, 0);
        while std::time::Instant::now() < end {
            tries += 1;
            let k = key(&read());
            std::thread::sleep(std::time::Duration::from_millis(5));
            if k != key(&read()) {
                continue;
            }
            stable += 1;
            match seen.iter_mut().find(|(x, _)| *x == k) {
                Some(x) => x.1 += 1,
                None => seen.push((k, 1)),
            }
        }
        seen.retain(|s| s.1 >= 3);
        seen.sort_by_key(|s| std::cmp::Reverse(s.1));
        println!("{tries} double reads, {stable} stable, {} states seen 3+ times; changing all the time: {}", seen.len(), noisy.join(" "));
        println!("{:>7} {}", "count", seen.iter().map(|s| format!("{:>10}", s.1)).collect::<Vec<_>>().join(" "));
        for (j, i) in quiet.iter().enumerate() {
            if seen.iter().any(|s| s.0[j] != seen[0].0[j]) {
                println!("{:#07X} {}", regs[*i], seen.iter().map(|s| format!("{:#010X}", s.0[j])).collect::<Vec<_>>().join(" "));
            }
        }
    }
}
