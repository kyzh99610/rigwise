//! The memory timings the memory controller is really running right now (not what the SPD
//! suggests), read through PawnIO. Read-only.
//!
//! Intel 12th–14th gen (Alder Lake / Raptor Lake): MCHBAR registers as documented in Intel's
//! 12th/13th Gen Core datasheet volume 2 (memory controller MC0 at 0xE000, channel 1 +0x800, MC1
//! +0x10000). AMD Zen: the UMC registers over SMN (layout as used by open-source tools). Zen 4
//! desktop (Raphael) was checked on a 7950X3D and Zen 3 mobile (Cezanne) on a 5980HX; other AMD
//! generations are marked unverified in the UI.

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
    /// turnarounds: [same bank group, different bank group, different rank, different DIMM]
    pub rdrd: Option<[u32; 4]>,
    pub rdwr: Option<[u32; 4]>,
    pub wrrd: Option<[u32; 4]>,
    pub wrwr: Option<[u32; 4]>,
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
    /// "Gear 1" / "Gear 2" / "Gear 4" (Intel) or "UCLK = MEMCLK" (AMD)
    pub gear: String,
    pub bclk: Option<f64>,
    pub channels: Vec<Channel>,
    /// populated memory channels (Intel: controllers with DIMMs; AMD: UMCs), for "单通道 / 双通道"
    pub controllers: u32,
    /// true when every populated channel runs the same timings (then the UI shows one table)
    pub uniform: bool,
    pub verified: bool,
    pub note: String,
}

fn bits(v: u64, lo: u32, hi: u32) -> u32 {
    ((v >> lo) & ((1u64 << (hi - lo + 1)) - 1)) as u32
}

pub fn read() -> Result<Live, String> {
    let (vendor, family, model) = ident();
    match vendor {
        Vendor::Intel if family == 6 && matches!(model, 0x97 | 0x9A | 0xB7 | 0xBA | 0xBF) => intel(),
        Vendor::Intel => Err(tr!("实时时序目前只支持 Intel 12–14 代（Alder Lake / Raptor Lake）")),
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
        wtr_s: None,
        wtr_l: None,
        rfc: Some(rfc),
        rfc_ns: tck_ns.map(|t| (rfc as f64 * t * 10.0).round() / 10.0),
        refi: Some(bits(rftp, 0, 17)),
        cke: Some(bits(pwrdn, 0, 6)),
        xp: Some(bits(pwrdn, 7, 13)),
        rdrd: turn(rdrd, [(0, 6), (8, 14), (16, 23), (24, 31)]),
        rdwr: turn(rdwr, [(0, 7), (8, 15), (16, 23), (24, 31)]),
        wrrd: turn(wrrd, [(0, 8), (9, 17), (18, 24), (25, 31)]),
        wrwr: turn(wrwr, [(0, 6), (8, 14), (16, 22), (24, 31)]),
    }
}

/// Data rate in MT/s from the QCLK ratio, the reference clock and the gear (as memtest86+ does).
pub fn intel_speed(perf: Option<u64>, bios: u64, bclk_mhz: f64) -> (Option<f64>, u32) {
    let gear = 1u32 << bits(bios, 12, 13);
    let ratio = perf.map(|p| bits(p, 2, 9)).filter(|r| *r > 0).unwrap_or(bits(bios, 0, 7));
    if ratio == 0 {
        return (None, gear);
    }
    let reff = if bits(bios, 8, 11) == 0 { 133.333_333 } else { 100.0 };
    let v = ratio as f64 * gear as f64 * reff * bclk_mhz / 100.0;
    ((400.0..12000.0).contains(&v).then_some(v.round()), gear)
}

fn intel() -> Result<Live, String> {
    let m = Mch(ring0::module(Mod::IntelMchbar)?);
    let ic = m.d(MAD_INTER_CHANNEL).ok_or_else(|| tr!("读不到内存控制器寄存器"))?;
    let (ddr, ddr5) = match ic & 7 {
        0 => ("DDR4", false),
        1 => ("DDR5", true),
        2 => ("LPDDR5", true),
        3 => ("LPDDR4", false),
        _ => (tk!("未知"), false),
    };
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
            if dimm == 0xFFFF_FFFF {
                continue;
            }
            let l = bits(dimm, 0, 6) as f64 * 0.5;
            let s = bits(dimm, 16, 22) as f64 * 0.5;
            if l == 0.0 && s == 0.0 {
                continue;
            }
            let (Some(pre), Some(odt)) = (m.q(base + TC_PRE), m.d(base + TC_ODT)) else { continue };
            let g = |o: u64| m.d(base + o).unwrap_or(0);
            let t = intel_channel(pre, g(TC_ACT), g(TC_RDRD), g(TC_RDWR), g(TC_WRRD), g(TC_WRWR), m.q(base + TC_PWRDN).unwrap_or(0), odt, g(TC_RFTP), ddr5, tck);
            if t.cl == 0 || t.rcd == 0 {
                continue;
            }
            let label = if ddr5 { tr!("控制器 {mc} · 子通道 {ch}", mc, ch) } else { tr!("控制器 {mc}（通道 {c}）", mc, c = (b'A' + mc as u8) as char) };
            let mut dimms = vec![];
            let mut ranks = vec![];
            if l > 0.0 {
                dimms.push(l);
                ranks.push(bits(dimm, 9, 10) + 1);
            }
            if s > 0.0 {
                dimms.push(s);
                ranks.push(bits(dimm, 26, 27) + 1);
            }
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

// ------------------------------------------------------------------ AMD

/// Data rate (MT/s) and the GDM / command-rate text from UMC register 0x200 (pure: also used by the tests).
pub fn amd_speed(cfg: u32, ddr5: bool) -> (Option<f64>, String) {
    if ddr5 {
        // Zen 4: MEMCLK in MHz in [15:0] (0x0BB8 = 3000 → DDR5-6000; checked on a 7950X3D). The GDM /
        // command-rate bits are not confirmed for this layout, so they are not shown.
        let s = (cfg & 0xFFFF) as f64 * 2.0;
        ((3000.0..12000.0).contains(&s).then_some(s), String::new())
    } else {
        // Zen 2/3: MEMCLK ratio × 33.3 MHz; GDM bit 11, 2T command rate bit 10 (as ZenTimings reads them)
        let s = (cfg & 0x7F) as f64 * 200.0 / 3.0;
        let cr = if cfg >> 10 & 1 == 1 { "2T" } else { "1T" };
        ((1000.0..6000.0).contains(&s).then_some(s.round()), if cfg >> 11 & 1 == 1 { tr!("GDM 开 · {cr}", cr) } else { tr!("GDM 关 · {cr}", cr) })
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
    let rfc = if ddr5 {
        Some(bits(r(0x268), 0, 15)).filter(|v| *v > 0 && *v < 0xFFFF)
    } else {
        [r(0x260), r(0x264)].into_iter().find(|v| *v != 0 && *v != 0x2106_0138).and_then(|v| nz(bits(v, 0, 10)))
    };
    let refi = if ddr5 { None } else { Some(bits(r(0x230), 0, 15)).filter(|v| *v > 0 && *v < 0xFFFF) };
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
        ..Default::default()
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
    // EXPO values, Cezanne (Ryzen 5000 mobile, 50h–5Fh) against SPD, Phoenix (Ryzen 7 8700G, 75h)
    // against HWiNFO; Hawk Point (78h–7Fh) has the same Zen 4 UMC
    live.note = if family == 0x19 && (0x60..=0x6F).contains(&model) {
        tr!("主要时序已在 Ryzen 9 7950X3D 上和内存条的 EXPO 数值核对过；其他 Ryzen 7000 型号没有逐一验证")
    } else if family == 0x19 && (0x50..=0x5F).contains(&model) {
        tr!("主要时序已在 Ryzen 9 5980HX 上和内存条的 SPD 数值核对过；其他 Ryzen 5000 型号没有逐一验证")
    } else if family == 0x19 && (0x74..=0x7F).contains(&model) {
        tr!("主要时序已在 Ryzen 7 8700G 上和 HWiNFO 逐项核对过；其他 Ryzen 8000G 型号没有逐一验证")
    } else {
        tr!("这一代 AMD 平台的寄存器解码还没有在真机上核对过，数值仅供参考")
    };
    for n in 0..amd_umcs(family, model) {
        let base = 0x50000 + n * 0x100000;
        let Some(t1) = rd(base + 0x204) else { continue };
        if t1 == 0 || t1 == 0xFFFF_FFFF {
            continue;
        }
        if live.channels.is_empty() {
            (live.speed, live.gear) = amd_speed(rd(base + 0x200).unwrap_or(0), ddr5);
        }
        let t = amd_channel(|o| rd(base + o).unwrap_or(0), ddr5, live.speed.map(|s| 2000.0 / s));
        if t.cl == 0 {
            continue;
        }
        live.channels.push(Channel { label: format!("UMC {n}"), t, ..Default::default() });
        live.controllers += 1;
    }
    if live.channels.is_empty() {
        return Err(tr!("内存控制器里没有读到有效的时序"));
    }
    live.uniform = live.channels.windows(2).all(|w| w[0].t == w[1].t);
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
                    for o in (0x200..=0x2A0u64).step_by(4).chain([0xDF0u64, 0xD00, 0x000, 0x020, 0x030, 0x080]) {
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

    /// UMC 0 on a Ryzen 7 8700G (MSI B850M POWER, 2 × KF556C36-32 set to 6000 by hand), ring0-diag
    /// 2026-12-13: same layout as Raphael; HWiNFO showed the same 32-38-38-96, tRC 134, tRFC 480.
    fn phoenix_umc(o: u64) -> u32 {
        match o {
            0x200 => 0xC0C50BB8,
            0x204 => 0x26266020,
            0x208 => 0x00260086,
            0x20C => 0x17000F08,
            0x210 => 0x00000020,
            0x214 => 0x001E081E,
            0x218 => 0x0000005A,
            0x21C => 0x00000002,
            0x260 => 0x00C00138,
            0x268 => 0x01E001E0,
            _ => 0,
        }
    }

    #[test]
    fn amd_phoenix_decode() {
        let (speed, _) = amd_speed(phoenix_umc(0x200), true);
        assert_eq!(speed, Some(6000.0));
        let t = amd_channel(phoenix_umc, true, speed.map(|s| 2000.0 / s));
        assert_eq!(t.short(), "32-38-38-96");
        assert_eq!(t.rc, 134); // tRAS + tRP
        assert_eq!(t.rfc, Some(480));
        assert_eq!(t.rfc_ns, Some(160.0));
    }

    #[test]
    fn amd_zen4_decode() {
        let (speed, gear) = amd_speed(raphael_umc(0x200), true);
        assert_eq!(speed, Some(6000.0));
        assert_eq!(gear, "");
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
            0x230 => 0x000030C0,
            0x260 => 0x400D0230,
            0x264 => 0x21060138,
            _ => 0,
        }
    }

    #[test]
    fn amd_zen3_decode() {
        let (speed, gear) = amd_speed(cezanne_umc(0x200), false);
        assert_eq!((speed, gear.as_str()), (Some(3200.0), "GDM 开 · 1T"));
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
        assert_eq!(t.refi, Some(12480)); // 7.8 µs at 1600 MHz
        // tRFC in 0x264 when 0x260 holds the unused default
        let swapped = |o: u64| match o {
            0x260 => 0x21060138,
            0x264 => 0x400D0230,
            _ => cezanne_umc(o),
        };
        assert_eq!(amd_channel(swapped, false, None).rfc, Some(560));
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
}
