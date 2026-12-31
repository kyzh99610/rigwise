//! Suggestions from what we detected: settings that are probably wrong (XMP off, single channel, old
//! microcode, Resizable BAR off …) and, optionally, where there is usually overclocking headroom.
//! Nothing here changes any setting; every tip says what to do and how to check it is stable.
//! Laptops (`Board.laptop`) and mobile CPUs get no BIOS tuning tips: their firmware has no such
//! menus, so they get the maker's performance modes and cooling instead, and no long full-load runs.

use serde::Serialize;

use crate::hw::{HwInfo, Module};

#[derive(Serialize, Clone, Debug, Default)]
pub struct Tip {
    /// stable across languages and versions (a hash of the Chinese title template, written out at
    /// each call): the window remembers ignored tips by it. Keep it when rewording a tip; change it
    /// only when the advice itself changes.
    pub id: String,
    /// for tips about events (crashes, hardware errors): the newest event's time. An ignored tip
    /// shows again when this changes, so a new crash is never hidden.
    pub renew: String,
    /// warn | info | good | oc
    pub level: String,
    pub area: String,
    pub title: String,
    pub detail: String,
    /// what to do, one step per line
    pub how: Vec<String>,
}

/// Whole translated sentences side by side, without the empty ones: no space between them in Chinese and Japanese.
fn sentences(v: &[String]) -> String {
    let v: Vec<&str> = v.iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
    v.join(if matches!(crate::i18n::current(), "zh-CN" | "zh-TW" | "ja") { "" } else { " " })
}

fn tip(id: &str, level: &str, area: &str, title: &str, detail: &str, how: &[&str]) -> Tip {
    Tip { id: id.into(), renew: String::new(), level: level.into(), area: area.into(), title: title.into(), detail: detail.into(), how: how.iter().map(|s| s.to_string()).collect() }
}

impl Tip {
    fn renew(mut self, newest: &str) -> Self {
        self.renew = newest.to_string();
        self
    }
}

/// The newest of these "YYYY-MM-DD HH:MM" times (they sort as text).
/// 5 from "PCIe 5.0 x16"
fn pcie_gen(link: &str) -> Option<u32> {
    link.strip_prefix("PCIe ")?.split('.').next()?.parse().ok()
}

fn newest<'a>(times: impl IntoIterator<Item = &'a str>) -> String {
    times.into_iter().max().unwrap_or("").to_string()
}

// ------------------------------------------------------------------ memory part numbers

/// Rated (XMP / EXPO) speed and CAS latency from a module's part number, for the common brands.
pub fn decode_part(part: &str) -> Option<(u32, Option<u32>)> {
    // the slices below count bytes: a part number with other characters is no brand's format
    if !part.is_ascii() {
        return None;
    }
    let p = part.trim().to_uppercase();
    let digits = |s: &str, n: usize| -> Option<u32> { (s.len() >= n && s[..n].chars().all(|c| c.is_ascii_digit())).then(|| s[..n].parse().ok()).flatten() };
    let speed_ok = |s: u32| (1600..=12000).contains(&s);
    let after = |hay: &str, pat: &str| -> Vec<usize> { hay.match_indices(pat).map(|(i, _)| i + pat.len()).collect() };
    // G.Skill: F4-3600C16D-16GTZNC, F5-6000J3038F16GX2-TZ5RK (C/J/U + CL)
    if let Some(rest) = p.strip_prefix("F4-").or_else(|| p.strip_prefix("F5-")) {
        let n = if rest.len() > 4 && rest.as_bytes()[4].is_ascii_digit() { 5 } else { 4 };
        if let Some(s) = digits(rest, n).filter(|s| speed_ok(*s)) {
            let cl = rest.get(n + 1..).and_then(|r| digits(r, 2));
            return Some((s, cl));
        }
    }
    // Kingston FURY / HyperX: KF436C17BBK2/16 → DDR4-3600 CL17, KF560C36 → DDR5-6000 CL36
    for pre in ["KF", "HX"] {
        if let Some(rest) = p.strip_prefix(pre) {
            if let (Some(ddr), Some(sp)) = (digits(rest, 1), rest.get(1..).and_then(|r| digits(r, 2))) {
                if (ddr == 4 || ddr == 5) && rest.get(3..4) == Some("C") {
                    let cl = rest.get(4..).and_then(|r| digits(r, 2));
                    return Some((sp * 100, cl));
                }
            }
        }
    }
    // Corsair: CMK16GX4M2B3200C16, CMH32GX5M2B6000C30 → M<n><letter><speed>C<cl>
    if p.starts_with("CM") {
        for i in after(&p, "X4M").into_iter().chain(after(&p, "X5M")) {
            let r = &p[i..];
            if r.len() > 6 {
                if let Some(s) = digits(&r[2..], 4).filter(|s| speed_ok(*s)) {
                    let cl = r.get(6..).and_then(|x| x.strip_prefix('C')).and_then(|x| digits(x, 2));
                    return Some((s, cl));
                }
            }
        }
    }
    // Crucial Ballistix / Pro: BL2K8G36C16U4B, CP2K16G56C46U5 → <size>G<speed/100>C<cl>
    if p.starts_with("BL") || p.starts_with("CP") {
        if let Some(i) = p.find('G') {
            let r = &p[i + 1..];
            if let (Some(s), Some("C")) = (digits(r, 2), r.get(2..3)) {
                return Some((s * 100, r.get(3..).and_then(|x| digits(x, 2))));
            }
        }
    }
    // ADATA XPG: AX4U360016G18I…, AX5U6000C3016G…
    for pre in ["AX4U", "AX5U"] {
        if let Some(rest) = p.strip_prefix(pre) {
            if let Some(s) = digits(rest, 4).filter(|s| speed_ok(*s)) {
                let r = &rest[4..];
                let cl = if let Some(x) = r.strip_prefix('C') {
                    digits(x, 2)
                } else {
                    r.find('G').and_then(|g| digits(&r[g + 1..], 2))
                };
                return Some((s, cl));
            }
        }
    }
    // Mushkin DDR5: MLX5C680BGGP16G → <series>5C<speed/10>; the kit's own XMP / EXPO profiles say 6800
    // (7700X / B650E-I, 2026-12-21). The letters after it don't give the CL as a number.
    if p.starts_with("ML") && p.get(3..5) == Some("5C") {
        if let Some(s) = p.get(5..).and_then(|r| digits(r, 3)).map(|s| s * 10).filter(|s| speed_ok(*s)) {
            return Some((s, None));
        }
    }
    // JUHOR DDR5: JHE6800U3416JGRGB → DDR5-6800 CL34, 16 GB (9950X / X870E ULTRA-S, 2026-12-26: sold as
    // 6800 CL34 by the owner's word, SMBIOS "Speed" 5600)
    if let Some(rest) = p.strip_prefix("JHE") {
        if let (Some(s), Some("U"), Some(cl)) = (digits(rest, 4).filter(|s| speed_ok(*s)), rest.get(4..5), rest.get(5..).and_then(|r| digits(r, 2))) {
            return Some((s, Some(cl)));
        }
    }
    // Team Group: TEAMGROUP-UD4-3600 (SPD text), TF…3600HC18…, FF3D532G6000HC38…
    for pre in ["UD4-", "UD5-"] {
        if let Some(i) = p.find(pre) {
            if let Some(s) = digits(&p[i + 4..], 4).filter(|s| speed_ok(*s)) {
                return Some((s, None));
            }
        }
    }
    // generic "<speed>HC<cl>" or "<speed>C<cl>" anywhere (Team, Patriot, Lexar, many OEM kits)
    let b = p.as_bytes();
    for i in 0..b.len().saturating_sub(5) {
        if let Some(s) = digits(&p[i..], 4).filter(|s| speed_ok(*s) && s % 100 == 0) {
            if i > 0 && b[i - 1].is_ascii_digit() {
                continue;
            }
            let r = &p[i + 4..];
            let cl = r.strip_prefix("HC").or_else(|| r.strip_prefix('C')).and_then(|x| digits(x, 2));
            if cl.is_some() {
                return Some((s, cl));
            }
        }
    }
    None
}

/// Rated speed of a module: from its part number. SMBIOS "Speed" wins only when it is higher and is
/// not just the running speed: some boards (MSI B850M POWER) write the overclocked running speed
/// there, which made DDR5-5600 sticks running at 6000 look "rated 6000".
pub fn rated(m: &Module) -> (u32, Option<u32>, bool) {
    match decode_part(&m.part) {
        Some((s, cl)) if m.speed > s && m.speed != m.configured => (m.speed, cl, true),
        Some((s, cl)) => (s, cl, true),
        None => (m.speed, None, false),
    }
}

/// Rated speed, CL, whether the part numbers say so, of a set of sticks: the slowest one's (of equal
/// ones the looser timings), since all of them run at one speed. A stick whose part number says
/// nothing (most plain JEDEC ones: Samsung M378A1K43CB2-CTD) counts with what SMBIOS says, and the
/// set's rating is then no longer the part numbers' word: a DDR4-2666 stick beside a 3600 XMP one
/// is no reason to switch XMP on.
fn rated_set(mods: &[Module]) -> Option<(u32, Option<u32>, bool)> {
    let all: Vec<_> = mods.iter().map(rated).filter(|r| r.0 > 0).collect();
    let known = all.iter().all(|r| r.2);
    all.into_iter().min_by_key(|r| (r.0, std::cmp::Reverse(r.1))).map(|(s, cl, _)| (s, cl, known))
}

/// The same from the SPDs: each stick's fastest XMP / EXPO profile, then the slowest stick's. None
/// (then `rated_set` decides) unless every stick was read and has a profile: one without may be a
/// plain JEDEC stick, or its second page couldn't be read, and its JEDEC speed would then rate a
/// DDR4-3600 kit at 2666.
fn spd_rating(h: &HwInfo) -> Option<&crate::spd::Profile> {
    let spd = &h.ring0.spd;
    if spd.len() < h.memory.modules.len() {
        return None;
    }
    let best: Option<Vec<_>> = spd.iter().map(|s| s.profiles.iter().max_by_key(|p| p.speed)).collect();
    best?.into_iter().min_by_key(|p| (p.speed, std::cmp::Reverse((p.cl, p.rcd, p.rp))))
}

// ------------------------------------------------------------------ rules

fn is_intel(h: &HwInfo) -> bool {
    h.cpu.vendor.contains("Intel")
}

/// Raptor Lake-HX laptop chips (i9-13980HX …) share these CPUID models with the desktop parts.
/// NVIDIA cards with DLSS Frame Generation: GeForce RTX 40 and 50 series, desktop and laptop.
fn frame_gen_card(name: &str) -> bool {
    let n = name.to_uppercase();
    // workstation cards ("RTX 4000 Ada Generation", "RTX 5000 Ada") carry the same digits
    n.contains("GEFORCE") && n.split("RTX ").skip(1).any(|r| {
        let d: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        d.len() == 4 && (d.starts_with('4') || d.starts_with('5'))
    })
}

fn raptor_desktop(h: &HwInfo) -> bool {
    is_intel(h) && h.cpu.family == 6 && matches!(h.cpu.model, 0xB7 | 0xBF) && !h.cpu.mobile
}

/// The desktop chips hit by the Vmin-shift problem (`known::vmin_chip`), with microcode 0x12B / 0x12F.
/// Model 0xBF (i5 / i3 on Alder Lake dies) uses Alder Lake microcode numbers (0x2C–0x3A) and was not
/// affected; neither were the mobile HX chips on the Raptor Lake die, according to Intel.
fn vmin_affected(h: &HwInfo) -> bool {
    is_intel(h) && crate::known::vmin_chip(h.cpu.family, h.cpu.model, h.cpu.mobile, &h.cpu.name)
}

/// The newest microcode Intel has published for a CPU (family, model, stepping → revision, year,
/// month), from Intel's own repository github.com/intel/Intel-Linux-Processor-Microcode-Data-Files
/// (releasenote.md, read 2026-12-17; the release date is the Linux package's). Windows gets it only
/// through a BIOS update (the board maker's notes usually say just "improved security"), so this is
/// what a newer BIOS can bring. The 13900KS test PC runs 0x12F from ASUS BIOS 4505 (2025-12); ASUS
/// had 4601 (2026-09) and 4701 (2026-11) out by then. Add rows from the same file.
const INTEL_UCODE: &[(u32, u32, u32, u32, u32, u32)] = &[
    // 13th/14th gen desktop and HX on the Raptor Lake die: 0x12F 2025-05, 0x132 2025-11, 0x133 2026-02 (INTEL-SA-01396), 0x137 2026-08
    (6, 0xB7, 1, 0x137, 2026, 8),
    // 13th/14th gen i5 / i3 on Alder Lake dies (C0, H0)
    (6, 0xBF, 2, 0x3E, 2026, 2),
    (6, 0xBF, 5, 0x3E, 2026, 2),
    // 13th gen mobile H / P / U
    (6, 0xBA, 2, 0x6136, 2026, 11),
    (6, 0xBA, 3, 0x6136, 2026, 11),
    // 12th gen desktop and mobile
    (6, 0x97, 2, 0x3E, 2026, 2),
    (6, 0x97, 5, 0x3E, 2026, 2),
    (6, 0x9A, 3, 0x43B, 2026, 2),
    (6, 0x9A, 4, 0x43B, 2026, 2),
    // 11th gen mobile H (the AERO 15's i7-11800H)
    (6, 0x8D, 1, 0x58, 2026, 2),
];

/// The newest microcode Intel has published for a CPU signature: (revision, year, month).
pub(crate) fn newest_intel_microcode(family: u32, model: u32, stepping: u32) -> Option<(u32, u32, u32)> {
    INTEL_UCODE.iter().find(|r| (r.0, r.1, r.2) == (family, model, stepping)).map(|r| (r.3, r.4, r.5))
}

/// (newest revision, year, month) when this PC runs older Intel microcode than Intel has published.
fn newer_microcode(h: &HwInfo) -> Option<(u32, u32, u32)> {
    if !is_intel(h) {
        return None;
    }
    let c = &h.cpu;
    let running = hex(&c.microcode)?;
    let (new, y, m) = newest_intel_microcode(c.family, c.model, c.stepping)?;
    (running < new).then_some((new, y, m))
}

/// Intel's highest turbo (Thermal Velocity Boost, else Turbo Boost Max 3.0: one or two cores, when
/// cool) and the E-cores' max turbo, MHz, from the specification pages on intel.com (read
/// 2026-12-17). Unlocked Raptor Lake desktop chips only: the others can't be set higher.
fn raptor_k_spec(name: &str) -> Option<(u32, u32)> {
    let model = name.split_whitespace().find_map(|w| ["i9-", "i7-", "i5-"].iter().find_map(|p| w.strip_prefix(p)))?;
    Some(match model {
        "13900KS" => (6000, 4300),
        "13900K" | "13900KF" => (5800, 4300),
        "13700K" | "13700KF" => (5400, 4200),
        "13600K" | "13600KF" => (5100, 3900),
        "14900KS" => (6200, 4500),
        "14900K" | "14900KF" => (6000, 4400),
        "14700K" | "14700KF" => (5600, 4300),
        "14600K" | "14600KF" => (5300, 4000),
        _ => return None,
    })
}

/// A Raptor Lake K chip set to run faster than Intel's specification, MHz.
struct OverSpec {
    spec_p: u32,
    spec_e: u32,
    p: u32,
    e: u32,
    p_over: bool,
    e_over: bool,
    /// from the BIOS's ratio limits, not measured
    set: bool,
}

/// The ratio limits (MSR 0x1AD / 0x650) need the elevated app with PawnIO; otherwise the clocks
/// clock.rs measured, with one bin of margin. 13900KS test PC (2026-12-17): 61 / 46 against Intel's
/// 6.0 / 4.3 GHz; measured without admin rights, E-cores 4590 MHz and P-cores 5390 MHz.
fn over_spec(h: &HwInfo) -> Option<OverSpec> {
    if !raptor_desktop(h) {
        return None;
    }
    let (spec_p, spec_e) = raptor_k_spec(&h.cpu.name)?;
    let limits = h.ring0.power.as_ref().map(|pw| {
        let top = |v: &[u32]| v.iter().max().copied().unwrap_or(0) * 100;
        (top(&pw.turbo_ratios), top(&pw.e_turbo_ratios))
    });
    let o = match limits {
        Some((p, e)) if p > 0 && e > 0 => OverSpec { spec_p, spec_e, p, e, p_over: p > spec_p, e_over: e > spec_e, set: true },
        _ => {
            // the highest seen since start: one read during busy start-up scans shows the all-core ratio
            let (p, e) = (h.cpu.p_max_mhz.max(h.cpu.p_peak_mhz), h.cpu.e_max_mhz.max(h.cpu.e_peak_mhz));
            OverSpec { spec_p, spec_e, p, e, p_over: p > spec_p + 80, e_over: e > spec_e + 80, set: false }
        }
    };
    (o.p_over || o.e_over).then_some(o)
}

/// A desktop board whose BIOS has the usual CPU and memory tuning menus. Laptops and machines built
/// around a mobile (BGA) CPU run the maker's firmware, which normally hides all of that.
fn tunable(h: &HwInfo) -> bool {
    !h.board.laptop && !h.cpu.mobile
}

/// Laptop maker from SMBIOS: (its control software with performance modes, where its BIOS updates
/// are), both untranslated phrases for `i18n::t`.
fn laptop_maker(h: &HwInfo) -> Option<(&'static str, &'static str)> {
    let s = format!("{} {}", h.board.system, h.board.maker).to_uppercase();
    let word = |w: &str| s.split(|c: char| !c.is_ascii_alphanumeric()).any(|x| x == w);
    Some(if s.contains("ASUS") {
        (tk!("华硕的控制软件（Armoury Crate 或 MyASUS）"), tk!("华硕官网的服务支持页"))
    } else if s.contains("LENOVO") {
        (tk!("联想的控制软件（Lenovo Vantage 或 Legion Space）"), tk!("联想官网的服务支持页"))
    } else if word("HP") || s.contains("HEWLETT") {
        (tk!("惠普的控制软件（OMEN Gaming Hub 或 HP Command Center）"), tk!("惠普官网的服务支持页"))
    } else if s.contains("DELL") || s.contains("ALIENWARE") {
        (tk!("戴尔的控制软件（Alienware Command Center 或 Dell Power Manager）"), tk!("戴尔官网的服务支持页"))
    } else if s.contains("MICRO-STAR") || word("MSI") {
        (tk!("微星的控制软件（MSI Center）"), tk!("微星官网的服务支持页"))
    } else if s.contains("ACER") {
        (tk!("宏碁的控制软件（PredatorSense 或 NitroSense）"), tk!("宏碁官网的服务支持页"))
    } else {
        return None;
    })
}

/// "华硕的控制软件（Armoury Crate 或 MyASUS）" for the laptop tips.
fn maker_app(h: &HwInfo) -> String {
    match laptop_maker(h) {
        Some((app, _)) => crate::i18n::t(app),
        None => tr!("厂商自带的控制软件"),
    }
}

/// Where a laptop's BIOS updates live: the maker's support site, not a board maker's.
fn maker_site(h: &HwInfo) -> String {
    match laptop_maker(h) {
        Some((_, site)) => crate::i18n::t(site),
        None => tr!("笔记本厂商官网的服务支持页"),
    }
}

/// The limit the CPU really obeys: the lower of the enabled MSR and MMIO limits; an MSR limit with
/// its enable bit clear does not count. None when the MSR could not be read.
fn effective_limit(msr: Option<f64>, on: bool, mmio: Option<f64>) -> Option<f64> {
    let a = if on { msr? } else { msr.map(|_| f64::INFINITY)? };
    Some(match mmio {
        Some(m) => a.min(m),
        None => a,
    })
}

fn unlocked(h: &HwInfo) -> bool {
    let n = h.cpu.name.to_uppercase();
    if h.cpu.mobile {
        false // i9-8950HK, Ryzen 9 5980HX: "unlocked" on paper, but laptop firmware has no menus for it
    } else if is_intel(h) {
        // i9-13900KS, i7-14700KF, Core Ultra 9 285K
        n.split_whitespace().any(|w| w.chars().any(|c| c.is_ascii_digit()) && (w.ends_with('K') || w.ends_with("KF") || w.ends_with("KS")))
    } else {
        n.contains("RYZEN")
    }
}

/// What a desktop Ryzen's own overclocking has: Curve Optimizer (and PBO) since Zen 3 (family 19h),
/// PBO alone on Zen 2 (17h from model 30h), neither before.
fn pbo(family: u32, model: u32) -> Option<bool> {
    match family {
        0x17 if model >= 0x30 => Some(false),
        0x19 | 0x1A => Some(true),
        _ => None,
    }
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

fn bios_year(d: &str) -> Option<i32> {
    // SMBIOS dates are MM/DD/YYYY
    d.rsplit('/').next()?.trim().parse().ok()
}

/// (running, rated) when the memory runs more than 100 MT/s above a rating we trust: the part
/// number or the SPD (SMBIOS "Speed" is often the JEDEC 4800 under a working XMP).
fn mem_over_rating(h: &HwInfo) -> Option<(u32, u32)> {
    let mods = &h.memory.modules;
    let (rs, trusted) = match spd_rating(h) {
        Some(p) => (p.speed, true),
        None => {
            let (s, _, t) = rated_set(mods)?;
            (s, t)
        }
    };
    let cfg = mods.iter().map(|x| x.configured).filter(|x| *x > 0).min()?;
    (trusted && rs > 0 && cfg > rs + 100).then_some((cfg, rs))
}

/// The fastest memory the processor officially supports, MT/s, where known: 12th–14th gen desktop
/// Core with DDR4, 3200 (intel.com, e.g. i9-13900KS "Up to DDR4 3200 MT/s", read 2026-12-17).
fn cpu_mem_spec(h: &HwInfo) -> Option<u32> {
    let ddr4 = h.memory.modules.first().is_some_and(|m| m.kind == "DDR4");
    (is_intel(h) && h.cpu.family == 6 && matches!(h.cpu.model, 0x97 | 0xB7 | 0xBF) && !h.cpu.mobile && ddr4).then_some(3200)
}

/// (running speed, the processor's official maximum) when the memory runs faster than the
/// processor is specified for, typically an XMP profile: 13900KS test PC, 4 × 8 GB DDR4-3600 XMP.
fn mem_over_cpu(h: &HwInfo) -> Option<(u32, u32)> {
    let spec = cpu_mem_spec(h)?;
    let cfg = h.memory.modules.iter().map(|x| x.configured).filter(|x| *x > 0).min()?;
    (cfg > spec + 100).then_some((cfg, spec))
}

/// What AMD rates every desktop Ryzen on AM5 for with four modules, single- or dual-rank; with two it
/// is 5200 or 5600 (amd.com's pages of the 9950X, 7950X and 8700G, 2026-12-24).
const AM5_FOUR: u32 = 3600;

/// The running speed of four DDR5 modules on a desktop Ryzen (AM5).
fn am5_four(h: &HwInfo) -> Option<u32> {
    let m = &h.memory.modules;
    let ryzen = h.cpu.name.contains("Ryzen") && !h.cpu.name.contains("Threadripper");
    if !ryzen || !tunable(h) || m.len() != 4 || m.iter().any(|x| x.kind != "DDR5" || x.soldered()) {
        return None;
    }
    m.iter().map(|x| x.configured).filter(|x| *x > 0).min()
}

/// (running CL, rated CL) when the live timings run a tighter CAS latency than a rating we trust
/// (the same one the tips name).
fn cl_tighter(h: &HwInfo) -> Option<(u32, u32)> {
    let (speed, rated) = match spd_rating(h) {
        Some(p) => (p.speed, p.cl),
        None => match rated_set(&h.memory.modules)? {
            (s, Some(cl), true) => (s, cl),
            _ => return None,
        },
    };
    let l = h.ring0.timings.as_ref().filter(|l| l.uniform)?;
    // a slower speed runs a lower CL (a JEDEC bin, or a laptop's SAGV point below full speed)
    if l.speed.is_some_and(|s| s + 100.0 < speed as f64) {
        return None;
    }
    let live = l.channels.first()?.t.cl;
    (live > 0 && live < rated).then_some((live, rated))
}

/// Tips from the hardware errors Windows recorded (WHEA): crashes the firmware reported at the
/// next start (when there were no unexpected restarts to explain them), processor and memory
/// errors, and PCI Express links that keep resending data.
fn hw_error_tips(h: &HwInfo, t: &mut Vec<Tip>, crashes: u32) {
    let he = &h.os.hw_errors;
    let days = he.days;
    if he.boot > 0 && crashes == 0 {
        t.push(tip(
            "552dbf29",
            "warn",
            &tr!("稳定性"),
            &tr!("最近 {days} 天开机时 BIOS 报告了 {n} 次致命硬件错误", days, n = he.boot),
            &tr!("每次都是电脑死机或自己重启后，下次开机时由 BIOS 报告的（最近一次 {last}）。问题出在处理器、内存或主板这一层，Windows 和驱动来不及记录。", last = he.boot_last),
            &[
                &tr!("先排除超频：BIOS 里取消 CPU 和内存的手动超频、降压，观察一两周"),
                &tr!("用本软件的 CPU 稳定性测试和内存稳定性测试各跑 30 分钟以上"),
                &tr!("还会死机的话，检查电源（功率够不够、用了几年）和散热，满载时看 CPU 温度"),
            ],
        ).renew(&he.boot_last));
    }
    let cpu: Vec<&crate::whea::ErrGroup> = he.groups.iter().filter(|g| g.kind == "cpu").collect();
    let n: u32 = cpu.iter().map(|g| g.count).sum();
    if n > 0 {
        let fatal = cpu.iter().any(|g| g.fatal);
        let mut whats: Vec<&str> = cpu.iter().map(|g| g.what.as_str()).collect();
        whats.dedup();
        let mut places: Vec<&str> = cpu.iter().map(|g| g.place.as_str()).filter(|p| !p.is_empty()).collect();
        places.sort();
        places.dedup();
        let mut d = vec![tr!("错误类型：{what}，最近一次 {last}。", what = whats.join(tr!("、").as_str()), last = cpu[0].last)];
        match places.as_slice() {
            [one] if n > 1 => d.push(tr!("都出在同一个核心：{core}。", core = one)),
            [one] => d.push(tr!("出在 {core}。", core = one)),
            _ => {}
        }
        d.push(if fatal { tr!("其中有处理器纠正不了的错误，会导致蓝屏或死机。") } else { tr!("处理器自己纠正了这些错误，暂时没造成死机，但正常的处理器几乎不会出现。") });
        if vmin_affected(h) {
            d.push(tr!("13/14 代酷睿出现这种错误，常见原因是缩缸（处理器因电压过高逐渐受损）。"));
        }
        t.push(tip(
            "fe091958",
            "warn",
            &tr!("稳定性"),
            &tr!("处理器最近 {days} 天报告了 {n} 次硬件错误", days, n),
            &sentences(&d),
            &[
                // AMD boards undervolt through Curve Optimizer, which people don't call "降压"
                &if h.cpu.vendor.contains("AMD") { tr!("BIOS 里把降压、Curve Optimizer 或超频调回默认，或减小幅度") } else { tr!("先排除超频：BIOS 里取消 CPU 的手动超频、降压，恢复默认设置") },
                &tr!("用本软件的 CPU 稳定性测试跑 30 分钟以上，看会不会出错"),
                &tr!("恢复默认后仍然出现、而且总在同一个核心上：处理器可能已经损坏，可以联系保修"),
            ],
        ).renew(&newest(cpu.iter().map(|g| g.last.as_str()))));
    }
    let mem: u32 = he.count("memory", false) + he.count("memory", true);
    if mem > 0 {
        t.push(tip(
            "6dd79d3a",
            "warn",
            &tr!("稳定性"),
            &tr!("内存最近 {days} 天报告了 {n} 次硬件错误", days, n = mem),
            &tr!("内存读写出了错。常见原因：内存超频（XMP / EXPO）不稳定、内存条没插好或有损坏。"),
            &[&tr!("BIOS 里先把内存改回默认速度（关掉 XMP / EXPO）试试"), &tr!("用本软件的内存稳定性测试，或 Windows 内存诊断检查"), &tr!("关机断电后把内存条重新插紧")],
        ).renew(&newest(he.groups.iter().filter(|g| g.kind == "memory").map(|g| g.last.as_str()))));
    }
    for g in he.groups.iter().filter(|g| g.kind == "pcie") {
        let place = if g.place.is_empty() { tr!("PCIe 设备") } else { g.place.clone() };
        // an NVIDIA card behind this port whose slot already runs below the card's generation (set to
        // Gen 4 in the BIOS, as a PCIe 4.0 riser cable needs): don't tell them to set what is set
        let nv_behind = g.dev_bus.and_then(|b| h.gpus.iter().filter_map(|x| x.nv.as_ref()).find(|nv| nv.bus == Some(b)));
        let held = nv_behind.and_then(|nv| Some((nv.pcie_slot_gen?, pcie_gen(&nv.pcie_max)?)));
        // the card's own count of resent packets since this start: 0 confirms the link is clean now
        let clean_now = nv_behind.is_some_and(|nv| nv.pcie_replays == Some(0));
        // the card behind the port is known: name its power cables instead of "for a graphics card"
        let card_behind = held.is_some()
            || g.dev_bus.is_some_and(|b| h.gpus.iter().any(|x| x.bus == Some(b) || x.nv.as_ref().is_some_and(|nv| nv.bus == Some(b))));
        let cable = if card_behind { tr!("检查显卡的供电线，两头都要插到底") } else { tr!("显卡的话，检查供电线有没有插紧") };
        let (s1, s2, s3);
        let how: [&str; 3] = match held {
            Some((slot, _)) if g.since_boot => {
                s1 = tr!("这次开机以来插槽已经是 PCIe {slot}.0，还是出了错，多半是接触问题：关机断电后把显卡重新插紧；竖装用了转接线的话，把转接线两头都重新插紧，还出错就换一根转接线，或者先把显卡直插在主板上试试", slot);
                s2 = cable;
                [&s1, &s2, ""]
            }
            Some((slot, card)) => {
                s1 = if clean_now {
                    tr!("这个插槽现在限制在 PCIe {slot}.0（显卡支持 {card}.0），这次开机以来没再出错，显卡驱动记录的数据重传也是 0 次。如果是出错之后才改成 PCIe {slot}.0 的，问题就已经解决了，不用再改 BIOS", slot, card)
                } else {
                    tr!("这个插槽现在限制在 PCIe {slot}.0（显卡支持 {card}.0），这次开机以来没再出错。如果是出错之后才改成 PCIe {slot}.0 的，问题就已经解决了，不用再改 BIOS", slot, card)
                };
                s2 = tr!("以后还出现的话：关机断电后把显卡重新插紧；竖装用了转接线的话，把转接线两头都重新插紧，或者换一根转接线");
                s3 = cable;
                [&s1, &s2, &s3]
            }
            None => {
                s1 = tr!("关机断电后把这个设备重新插紧；显卡竖装用了 PCIe 延长线的话，先换回直插试试");
                s2 = tr!("PCIe 5.0 的显卡或固态硬盘：BIOS 里把这个插槽的速度从“自动”改成 Gen 4，信号要求低很多，性能几乎不变。竖装显卡用的转接线很多只支持 PCIe 4.0（不少机箱自带的就是），这时一定要改");
                s3 = cable;
                [&s1, &s2, &s3]
            }
        };
        let how: Vec<&str> = how.into_iter().filter(|x| !x.is_empty()).collect();
        t.push(tip(
            "f9142408",
            if g.fatal || (g.count >= 10 && !(held.is_some() && !g.since_boot)) { "warn" } else { "info" },
            &tr!("稳定性"),
            &tr!("{place}：最近 {days} 天 {n} 次传输错误", place, days, n = g.count),
            &if g.fatal {
                tr!("设备和主板之间的通信出现了无法纠正的错误（{what}，最近一次 {last}），可能导致黑屏、蓝屏或死机。", what = g.what, last = g.last)
            } else {
                tr!("设备和主板之间的信号不够稳定，出错的数据已经自动重发（{what}，最近一次 {last}）。偶尔几次不影响使用；经常出现会导致卡顿、黑屏、掉驱动甚至死机。", what = g.what, last = g.last)
            },
            &how,
        ).renew(&g.last));
    }
    // an NVIDIA card resending many packets since this start, with no PCIe error Windows recorded for
    // it this start: many boards never report corrected PCIe errors to Windows, the card counts anyway.
    // 100 is a round number chosen here, not measured: a clean link stays at 0.
    for g in &h.gpus {
        let Some(nv) = g.nv.as_ref() else { continue };
        let Some(n) = nv.pcie_replays.filter(|n| *n >= 100) else { continue };
        if he.groups.iter().any(|e| e.kind == "pcie" && e.since_boot && e.dev_bus.is_some() && e.dev_bus == nv.bus) {
            continue;
        }
        let held = nv.pcie_slot_gen.is_some();
        let speed = if held {
            tr!("插槽已经限制在 PCIe {slot}.0，还是要重发，多半是接触问题。", slot = nv.pcie_slot_gen.unwrap_or(0))
        } else {
            tr!("PCIe 5.0 的显卡：BIOS 里把显卡插槽的速度从“自动”改成 Gen 4，信号要求低很多，性能几乎不变。竖装用的转接线很多只支持 PCIe 4.0（不少机箱自带的就是），这时一定要改")
        };
        let mut how = vec![tr!("关机断电后把显卡重新插紧；竖装用了转接线的话，把转接线两头都重新插紧，还不行就换一根转接线，或者先把显卡直插在主板上试试")];
        if !held && pcie_gen(&nv.pcie_max).is_some_and(|x| x >= 5) {
            how.push(speed.clone());
        }
        how.push(tr!("检查显卡的供电线，两头都要插到底"));
        let detail = if held {
            format!("{}{}", tr!("显卡和主板之间传的数据出错时要重发一次，NVIDIA 驱动记下了这次开机以来重发的次数。正常的连接是 0 次；偶尔几次不影响使用，很多的话说明显卡和主板之间的信号不稳，会导致卡顿、黑屏或掉驱动。"), speed)
        } else {
            tr!("显卡和主板之间传的数据出错时要重发一次，NVIDIA 驱动记下了这次开机以来重发的次数。正常的连接是 0 次；偶尔几次不影响使用，很多的话说明显卡和主板之间的信号不稳，会导致卡顿、黑屏或掉驱动。")
        };
        let how: Vec<&str> = how.iter().map(|s| s.as_str()).collect();
        t.push(tip("e4b2569f", "info", &tr!("稳定性"), &tr!("{gpu} 的 PCIe 连接这次开机以来重传了 {n} 次", gpu = g.name, n), &detail, &how));
    }

    // errors from a part Windows doesn't name (neither CPU, memory nor PCIe)
    let other = |fatal| he.groups.iter().filter(|g| g.kind == "other" && g.fatal == fatal).map(|g| g.count).sum::<u32>();
    let fatal = other(true);
    if fatal > 0 {
        let last = he.groups.iter().find(|g| g.kind == "other" && g.fatal).map(|g| g.last.clone()).unwrap_or_default();
        t.push(tip(
            "c19f89a6",
            "warn",
            &tr!("稳定性"),
            &tr!("最近 30 天出现 {n} 次致命硬件错误（WHEA）", n = fatal),
            &tr!("处理器、内存或 PCIe 设备报告了无法纠正的错误，Windows 随即蓝屏（通常是 WHEA_UNCORRECTABLE_ERROR）。最近一次在 {last}。", last),
            &[
                &tr!("BIOS 里取消 CPU 和内存的手动超频、降压（含 PBO / Curve Optimizer），观察一两周"),
                &tr!("用本软件的 CPU 稳定性测试和内存稳定性测试各跑 30 分钟以上"),
                &tr!("更新主板 BIOS；还出现的话检查电源和散热"),
            ],
        ).renew(&last));
    }
    let corrected = other(false);
    if corrected > 0 {
        t.push(tip(
            "d042f635",
            "info",
            &tr!("稳定性"),
            &tr!("最近 30 天有 {n} 次已纠正的硬件错误（WHEA）", n = corrected),
            &tr!("硬件报告了错误并已自动纠正。在事件查看器的“Windows 日志 → 系统”里筛选来源 WHEA-Logger，能看到是哪个部件。"),
            &[&tr!("更新主板 BIOS 和芯片组驱动"), &tr!("超频或降压过的话，先恢复默认再观察")],
        ).renew(&newest(he.groups.iter().filter(|g| g.kind == "other" && !g.fatal).map(|g| g.last.as_str()))));
    }
}

pub fn tips(h: &HwInfo, overclock: bool) -> Vec<Tip> {
    let mut t = vec![];
    let c = &h.cpu;
    let m = &h.memory;
    let mem_over = mem_over_rating(h);
    let tighter = cl_tighter(h);

    // ---- unclean restarts first: they make every other suggestion secondary
    let crashes = h.os.unexpected;
    let he = &h.os.hw_errors;
    let cpu_errors = he.count("cpu", false) + he.count("cpu", true);
    let mem_errors = he.count("memory", false) + he.count("memory", true);
    // what makes overclocking advice premature (a flaky PCIe link alone doesn't)
    let unstable = crashes > 0 || he.boot > 0 || cpu_errors > 0 || mem_errors > 0 || he.groups.iter().any(|g| g.fatal);
    if crashes > 0 {
        let bs = h.os.unexpected_bsod;
        let last = &h.os.unexpected_last;
        let mut detail = vec![tr!("最近一次在 {last}。", last)];
        detail.push(if bs == 0 {
            // a driver fault almost always ends in a blue screen; a restart without one is the hardware giving up
            tr!("每次都没有蓝屏记录，像突然断电一样，通常是硬件层面的原因。")
        } else if bs == crashes {
            tr!("每次重启前都出现了蓝屏。")
        } else {
            tr!("其中 {bs} 次重启前出现了蓝屏。", bs)
        });
        // stop codes, most frequent first ("0x50 PAGE_FAULT_IN_NONPAGED_AREA" or "… (2 次)")
        let mut codes: Vec<(&str, usize)> = vec![];
        for b in &h.os.bsods {
            match codes.iter_mut().find(|c| c.0 == b.name) {
                Some(c) => c.1 += 1,
                None => codes.push((&b.name, 1)),
            }
        }
        codes.sort_by(|a, b| b.1.cmp(&a.1));
        if !codes.is_empty() {
            let list = codes.iter().map(|(n, k)| if *k > 1 { tr!("{code}（{k} 次）", code = n, k) } else { n.to_string() }).collect::<Vec<_>>().join(&tr!("、"));
            detail.push(tr!("蓝屏代码：{list}。", list));
        }
        let flips: Vec<&crate::hw::Bsod> = h.os.bsods.iter().filter(|b| b.bit_flip).collect();
        if let Some(f) = flips.first() {
            detail.push(tr!("{time} 那次蓝屏，处理器要执行的地址和它正在执行的指令地址只差一个二进制位：这是数据在处理器或内存里翻转了一位的典型特征，指向硬件不稳定（超频、降压、供电或处理器受损），而不是哪个驱动写错了。", time = f.time));
        }
        // every blue screen looks like hardware: no "a driver" among the causes
        let driver_suspect = bs > 0 && flips.len() < h.os.bsods.len().max(bs as usize);
        if he.boot > 0 {
            detail.push(tr!("开机时 BIOS 还报告了 {n} 次上次的致命硬件错误：问题出在处理器、内存或主板这一层，Windows 和驱动来不及记录。", n = he.boot));
        }
        detail.push(if !driver_suspect {
            tr!("常见原因：超频或降压不稳定、电源功率不够或老化、过热保护。")
        } else {
            tr!("常见原因：超频或降压不稳定、电源功率不够或老化、过热保护、个别驱动出错。")
        });
        if let Some((cfg, rs)) = mem_over {
            detail.push(match tighter {
                Some((l, r)) => tr!("这台电脑的内存正跑在 {cfg} MT/s，超过了标称的 {rs} MT/s，时序 CL{l} 也比标称的 CL{r} 更紧。", cfg, rs, l, r),
                None => tr!("这台电脑的内存正跑在 {cfg} MT/s，超过了标称的 {rs} MT/s。", cfg, rs),
            });
        }
        // restarts without a blue screen look like a power cut: name the power budget raised on this PC
        // (13900KS test PC: RTX 5070 at 300 W against its 250 W default, CPU limits 4095 W; 8 of 9 restarts
        // without a blue screen). The steps say which values to set: MSI Afterburner's Reset applies the card
        // profile's [Defaults], which on that PC hold power limit 120 %, core +184 and memory +200 MHz.
        let gpu_raised = h.gpus.iter().filter_map(|g| g.nv.as_ref()).find_map(|nv| match (nv.power_limit, nv.power_default) {
            (Some(l), Some(d)) if l > d + 5.0 => Some((l, d)),
            _ => None,
        });
        let cpu_unlimited = is_intel(h)
            && h.ring0.power.as_ref().is_some_and(|p| {
                [effective_limit(p.pl1, p.pl1_on, p.mmio_pl1), effective_limit(p.pl2, p.pl2_on, p.mmio_pl2)].iter().any(|x| x.is_some_and(|w| w >= 4000.0))
            });
        if bs < crashes && !h.board.laptop {
            match (cpu_unlimited, gpu_raised) {
                (true, Some((l, d))) => detail.push(tr!("这台电脑的 CPU 功耗没有上限，显卡功耗墙也从出厂的 {d:.0} W 调到了 {l:.0} W：两者一起满载时整机耗电很高，电源扛不住瞬间的峰值时也会像断电一样直接重启。", d, l)),
                (false, Some((l, d))) => detail.push(tr!("显卡功耗墙从出厂的 {d:.0} W 调到了 {l:.0} W：满载时整机耗电更高，电源扛不住瞬间的峰值时也会像断电一样直接重启。", d, l)),
                (true, None) => detail.push(tr!("这台电脑的 CPU 功耗没有上限：满载时整机耗电很高，电源扛不住瞬间的峰值时也会像断电一样直接重启。")),
                (false, None) => {}
            }
            // the step below says to set the offsets back to 0: name the one that can be seen
            if let Some(o) = gpu_raised.and(h.gpus.iter().filter_map(|g| g.nv.as_ref()).find_map(|nv| nv.mem_oc)) {
                detail.push(tr!("显卡的显存也超频了：比出厂最高频率高 {o} MHz。", o));
            }
        }
        // 12th–14th-gen desktop boards have a BIOS option for exactly this; the CPU tips name it too
        let mut how = vec![match (mem_over, mem_over_cpu(h), raptor_desktop(h)) {
            (Some((_, rs)), _, true) => tr!("先排除超频：BIOS 里选 Intel Default Settings（取消 CPU 的超频和降压），内存改回标称的 {rs} MT/s，观察一两周", rs),
            (Some((_, rs)), _, false) => tr!("先排除超频：BIOS 里把内存改回标称的 {rs} MT/s，CPU 的 PBO / 曲线优化（或降压）恢复默认，观察一两周", rs),
            (None, Some((_, spec)), true) => tr!("先排除超频：BIOS 里选 Intel Default Settings（取消 CPU 的超频和降压），内存先关掉 XMP（按处理器支持的 {spec} MT/s 以内运行），观察一两周", spec),
            (None, Some((_, spec)), false) => tr!("先排除超频：BIOS 里取消 CPU 的超频和降压，内存先关掉 XMP（按处理器支持的 {spec} MT/s 以内运行），观察一两周", spec),
            (None, None, true) => tr!("先排除超频：BIOS 里选 Intel Default Settings，取消 CPU 和内存的手动超频、降压，观察一两周"),
            (None, None, false) => tr!("先排除超频：BIOS 里取消 CPU 和内存的手动超频、降压，观察一两周"),
        }];
        if let Some((_, d)) = gpu_raised.filter(|_| !h.board.laptop) {
            how.push(if h.gpu_tuners.is_empty() {
                tr!("排查期间把显卡功耗墙恢复成出厂的 {d:.0} W：在调过它的软件里（比如 MSI Afterburner 或显卡厂商自己的调节工具）把功耗墙（Power Limit）拖回 100%，核心和显存频率的偏移改回 0，再点“应用”", d)
            } else {
                tr!("排查期间把显卡功耗墙恢复成出厂的 {d:.0} W：这台电脑开机会自动启动 {tools}，功耗墙多半是在它里面调的。在里面把功耗墙（Power Limit）拖回 100%，核心和显存频率的偏移改回 0，再点“应用”。别指望“重置”按钮：它恢复的是软件自己记下的数值，可能本身就带着超频。它设了开机时套用超频的话，重启后还会再调高，可以在本软件的「开机启动」页先把它关掉", d, tools = h.gpu_tuners.join(&tr!("、")))
            });
        }
        how.push(tr!("用本软件的 CPU 稳定性测试和内存稳定性测试各跑 30 分钟以上"));
        how.push(tr!("还会重启的话，检查电源（功率够不够、用了几年）和散热，满载时看 CPU 温度"));
        let how: Vec<&str> = how.iter().map(|s| s.as_str()).collect();
        t.push(tip("a795e380", "warn", &tr!("稳定性"), &tr!("最近 30 天 Windows 意外重启了 {crashes} 次", crashes), &sentences(&detail), &how).renew(last));
    }

    if h.os.held_off > 0 {
        let (n, last) = (h.os.held_off, &h.os.held_off_last);
        t.push(
            tip(
                "5e90c7b2",
                "info",
                &tr!("稳定性"),
                &tr!("最近 30 天有 {n} 次是长按电源键强制关机的", n),
                &tr!("最近一次在 {last}。电脑没卡死、只是习惯这样关机的话，不是故障，但没保存的数据可能丢失或损坏。", last),
                &[
                    &tr!("平时用开始菜单关机；长按电源键只在电脑完全没反应时用"),
                    &tr!("如果每次都是因为画面卡死才长按，那就是死机：先取消 CPU、内存和显卡的超频、降压，再更新显卡驱动"),
                ],
            )
            .renew(last),
        );
    }

    hw_error_tips(h, &mut t, crashes);

    // Windows' .NET runtime crashing in several programs: broken system files or unstable hardware
    let rc = h.os.runtime_crashes;
    if rc >= 3 && h.os.runtime_apps.len() >= 2 {
        let shown: Vec<&str> = h.os.runtime_apps.iter().take(4).map(|s| s.as_str()).collect();
        let list = shown.join(&tr!("、"));
        let apps = if h.os.runtime_apps.len() > shown.len() { tr!("{list} 等", list) } else { list };
        let k = h.os.runtime_apps.len();
        let last = &h.os.runtime_last;
        let next = if unstable {
            tr!("修复后还会崩溃的话，多半和上面的意外重启、硬件错误是同一个原因：按那几条排查硬件")
        } else {
            tr!("修复后还会崩溃的话，用本软件的 CPU 稳定性测试和内存稳定性测试检查处理器和内存")
        };
        t.push(
            tip(
                "3480f51f",
                "info",
                &tr!("稳定性"),
                &tr!("Windows 的 .NET 运行库最近 30 天崩溃了 {n} 次", n = rc),
                &tr!("每次出错的都是 .NET 运行库本身，涉及 {k} 个不同的程序（{apps}），最近一次 {last}。正常的电脑上它几乎不会崩溃：要么是系统文件损坏了，要么是处理器或内存不稳定在这里露了出来。", k, apps, last),
                &[&tr!("到本软件的「系统修复」页运行修复（DISM 和 SFC），检查并修好损坏的系统文件"), &next],
            )
            .renew(last),
        );
    }

    // ---- CPU safety
    if vmin_affected(h) {
        match hex(&c.microcode) {
            Some(v) if v < 0x12B => t.push(tip(
                "27ef4c6b",
                "warn",
                "CPU",
                &tr!("13/14 代酷睿的微码 {mc} 太旧，有缩缸风险", mc = c.microcode),
                &tr!("Intel 确认 13/14 代桌面处理器在旧微码下会因电压过高逐渐损坏（Vmin Shift，俗称“缩缸”），表现为游戏闪退、解压报错、蓝屏，越用越严重。修复都在新 BIOS 里。"),
                &[&tr!("到主板官网下载最新 BIOS（要求微码 0x12F 或更新）"), &tr!("刷完 BIOS 后选择 Intel 默认设置（Intel Default Settings）"), &tr!("已经出现不稳定的话，用本软件的 CPU 稳定性测试检查；仍然出错可联系 Intel 保修（延长到 5 年）")],
            )),
            Some(v) if v < 0x12F => t.push(tip(
                "bdf662cb",
                "warn",
                "CPU",
                &tr!("微码 {mc} 还不是最终修复版", mc = c.microcode),
                &tr!("0x12B 修复了主要问题，Intel 之后的 0x12F 又修了长时间低负载运行时的电压问题。"),
                &[&tr!("到主板官网更新 BIOS 到含 0x12F 或更新微码的版本")],
            )),
            // fixed microcode can't repair a chip that degraded before the update
            Some(_) if crashes > 0 || he.boot > 0 || cpu_errors > 0 => t.push(tip(
                "6c58effb",
                "warn",
                "CPU",
                &tr!("微码已经修复，但仍然死机：处理器可能之前就已受损"),
                &{
                    let mut d = vec![tr!("这台电脑的微码 {mc} 已包含 Intel 的缩缸修复，但最近仍有意外重启或处理器错误。微码只能防止继续损坏，已经受损的处理器修不回来。", mc = c.microcode)];
                    if over_spec(h).is_some() {
                        d.push(tr!("不过它现在被设成比 Intel 规格跑得更快，死机也可能只是超频不稳定：先恢复默认再下结论。"));
                    }
                    sentences(&d)
                },
                &[
                    &tr!("先在 BIOS 里选 Intel 默认设置（Intel Default Settings），取消超频和降压，观察一两周"),
                    &tr!("还会死机的话，用 Intel 处理器诊断工具（Intel Processor Diagnostic Tool）和本软件的 CPU 稳定性测试检查"),
                    &tr!("确认是处理器的问题可以申请保修：Intel 把 13/14 代桌面处理器的保修延长了 2 年（自购买起最长 5 年）。盒装的找 Intel，散片找购买的店，品牌整机找整机厂商"),
                ],
            ).renew(&newest([h.os.unexpected_last.as_str(), he.boot_last.as_str()].into_iter().chain(he.groups.iter().filter(|g| g.kind == "cpu").map(|g| g.last.as_str()))))),
            Some(_) => t.push(tip("0a6f3e6a", "good", "CPU", &tr!("微码 {mc} 已包含 Intel 的缩缸修复", mc = c.microcode), &tr!("13/14 代的电压问题在这个微码里已经修好。"), &[])),
            None => {}
        }
    }
    // a microcode older than 0x12F already has its BIOS warning above
    if let Some((new, y, m)) = newer_microcode(h).filter(|_| !(vmin_affected(h) && hex(&c.microcode).is_some_and(|v| v < 0x12F))) {
        let new = format!("0x{new:X}");
        let mut d = vec![tr!("微码是处理器自己的固件，跟着 BIOS 一起更新。Intel 在 {y} 年 {m} 月发布了 {new}，修了一些安全漏洞和处理器本身的问题。", y, m, new = new.as_str())];
        if vmin_affected(h) {
            d.push(tr!("缩缸（Vmin Shift）的修复在 0x12F 里已经有了。"));
        }
        let find = if h.board.laptop || c.mobile {
            tr!("到{site}按整机型号找 {y} 年 {m} 月以后发布的 BIOS", site = maker_site(h), y, m)
        } else {
            tr!("到主板官网找 {y} 年 {m} 月以后发布的 BIOS（更新说明里一般只写“提升安全性”，不写微码版本）", y, m)
        };
        t.push(tip(
            "48fb4f25",
            "info",
            "CPU",
            &tr!("Intel 已发布更新的微码 {new}，这台电脑还是 {mc}", new = new.as_str(), mc = c.microcode),
            &sentences(&d),
            &[&find, &tr!("刷 BIOS 时不要断电；之前改过的 BIOS 设置（XMP、超频）会恢复默认，要重新设置。刷完后这里会显示新的微码版本")],
        ));
    }
    if let Some(o) = over_spec(h) {
        let ghz = |m: u32| format!("{:.1}", m as f64 / 1000.0);
        let (p, e, sp, se) = (o.p, o.e, o.spec_p, o.spec_e);
        let what = match (o.set, o.p_over, o.e_over) {
            (true, true, true) => tr!("BIOS 里设的上限是性能核 {p} GHz、能效核 {e} GHz，Intel 规格最高是 {sp} GHz 和 {se} GHz（最高睿频只给一两个核心、温度够低时）。", p = ghz(p), e = ghz(e), sp = ghz(sp), se = ghz(se)),
            (true, true, false) => tr!("BIOS 里给性能核设的上限是 {p} GHz，Intel 规格最高是 {sp} GHz（只给一两个核心、温度够低时）。", p = ghz(p), sp = ghz(sp)),
            (true, _, _) => tr!("BIOS 里给能效核设的上限是 {e} GHz，Intel 规格最高是 {se} GHz。", e = ghz(e), se = ghz(se)),
            (false, true, true) => tr!("机灵实测性能核最高跑到 {p} MHz、能效核 {e} MHz，Intel 规格最高是 {sp} MHz 和 {se} MHz（最高睿频只给一两个核心、温度够低时）。", p, e, sp, se),
            (false, true, false) => tr!("机灵实测性能核最高跑到 {p} MHz，Intel 规格最高是 {sp} MHz（只给一两个核心、温度够低时）。", p, sp),
            (false, _, _) => tr!("机灵实测能效核最高跑到 {e} MHz，Intel 规格最高是 {se} MHz。", e, se),
        };
        let why = if vmin_affected(h) {
            tr!("这是 BIOS 里的超频设置（手动倍频、AI 超频或“多核增强”）。频率越高要的电压越高，13/14 代处理器在高电压下更容易缩缸；出现死机、闪退时要先排除它。")
        } else {
            tr!("这是 BIOS 里的超频设置（手动倍频、AI 超频或“多核增强”）。频率越高要的电压越高，发热和老化也越快；出现死机、闪退时要先排除它。")
        };
        t.push(tip(
            "4c6fcb3c",
            "warn",
            "CPU",
            &tr!("处理器频率被调到了 Intel 规格以上"),
            &sentences(&[what, why]),
            &[
                &tr!("BIOS 里选 Intel Default Settings，或把性能核、能效核倍频（Performance / Efficient Core Ratio）改回 Auto，并关掉多核增强（华硕叫 ASUS MultiCore Enhancement，选 Disabled）"),
                &tr!("想保留超频的话，至少保证散热跟得上，并留意本软件关于意外重启和硬件错误的提示"),
            ],
        ));
    }
    // split-cache X3D (7950X3D, 9950X3D …): AMD's driver learns that a game runs from Windows Game
    // Mode and Xbox Game Bar; without them games may stay on the CCD without the stacked cache
    let split_cache = c.l3.iter().any(|d| d.vcache) && c.l3.iter().any(|d| !d.vcache);
    if let (true, Some(x)) = (split_cache, &c.x3d) {
        if x.running && (!x.game_mode || !x.game_bar) {
            let mut how: Vec<String> = vec![];
            if !x.game_mode {
                how.push(tr!("打开 Windows 设置 → 游戏 → 游戏模式，把它打开"));
            }
            if !x.game_bar {
                how.push(tr!("从 Microsoft Store 重新安装 Xbox Game Bar，并保持更新"));
            }
            how.push(tr!("打开后进一次游戏，在「实时监控」里看：带 3D 缓存的那组核心在忙，另一组核心大多处于休眠，就说明生效了"));
            let how: Vec<&str> = how.iter().map(|s| s.as_str()).collect();
            t.push(tip(
                "43d9a35b",
                "warn",
                "CPU",
                &if !x.game_mode { tr!("游戏模式关着，3D V-Cache 调度认不出游戏") } else { tr!("Xbox Game Bar 被卸载了，3D V-Cache 调度认不出游戏") },
                &tr!("{cpu} 只有一组核心带 3D 缓存。AMD 的调度驱动靠 Windows 游戏模式和 Xbox Game Bar 发现游戏，再把游戏放到带缓存的那组核心上；少了它们，游戏可能跑在没有 3D 缓存的核心上，帧数明显偏低。", cpu = c.name),
                &how,
            ));
        }
    }
    if c.vt_off_in_bios {
        t.push(tip(
            "dcde662f",
            "info",
            "CPU",
            &tr!("CPU 虚拟化没开"),
            &tr!("不影响游戏和日常使用；用 WSL、安卓子系统、模拟器、Windows 沙盒或虚拟机时需要它。"),
            &[&if is_intel(h) { tr!("BIOS 里打开 Intel Virtualization Technology (VT-x)") } else { tr!("BIOS 里打开 SVM Mode") }],
        ));
    }

    // ---- power plan: a minimum processor state of 100 % ("High performance", "Ultimate Performance")
    // keeps busy cores at their top clock and voltage even under a light load. Desktops only: laptops
    // switch with their maker's performance modes.
    if let (Some(n), false) = (h.os.cpu_min_state.filter(|v| *v >= 90), h.board.laptop) {
        let plan = if h.os.power_plan.is_empty() { tr!("当前计划") } else { h.os.power_plan.clone() };
        let raptor = vmin_affected(h);
        let mut detail = tr!("这样只要有一点点活（开着浏览器、聊天软件），处理器核心就升到最高频率和电压，不会按需降下来：多耗电、多发热，风扇更吵，平时用和玩游戏都几乎不会因此更快。Windows 默认的“平衡”计划按需要升降频率，有负载时一样能跑满。");
        if raptor {
            detail.push_str(&tr!("Intel 说 13、14 代台式机处理器的不稳定（Vmin 偏移）和空闲、轻负载时偏高的电压有关；这个设置让核心在轻负载时也保持最高频率和对应的高电压。"));
        }
        // i9s have Thermal Velocity Boost: the top bins only while the chip is cool. 13900KS test PC
        // (elevated diagnostics files, 8 starts 2026-12-12 … 12-17): package 62–73 °C at idle with the TVB
        // limit bit (MSR 0x64F bit 14) set and the P-cores at ratio 54; the one start at 51 °C ran 58
        // without it; clock.rs measures every P-core at ~5.4 GHz without admin rights
        if vmin_affected(h) && h.cpu.name.contains("i9-") {
            detail.push_str(&tr!("i9 还有一档“温度加速”（Thermal Velocity Boost）：处理器够凉时才额外给出最高的几档频率。核心在轻负载下也保持高电压，温度一直偏高，这几档就常常拿不到，短时间的单核任务反而跑不到最高频率。"));
            // the highest seen since start, so a read during busy start-up scans doesn't understate it
            let p = h.cpu.p_max_mhz.max(h.cpu.p_peak_mhz);
            if let Some((spec, _)) = raptor_k_spec(&h.cpu.name).filter(|(spec, _)| p > 0 && p + 300 < *spec) {
                detail.push_str(&tr!("机灵在这台电脑上实测性能核最高只有 {p} MHz，Intel 规格是 {spec} MHz。", p, spec));
            }
        }
        // what it costs on this PC, from the live monitor's curves (only for a light load: that is
        // what the setting makes expensive)
        if let Some((load, w, m)) = h.cpu_recent.filter(|x| x.0 < 35.0) {
            detail.push_str(&tr!("过去 {m} 分钟里 CPU 平均只占用 {load:.0}%，处理器功耗平均却有 {w:.0} W。", m, load, w));
        }
        t.push(tip(
            "153f5c73",
            if raptor { "warn" } else { "info" },
            "CPU",
            &tr!("电源计划“{plan}”把最小处理器状态设成了 {n}%", plan, n),
            &detail,
            &[&tr!("按 Win+R，输入 powercfg.cpl 回车，选“平衡”"), &tr!("想保留现在的计划：点它旁边的“更改计划设置”→“更改高级电源设置”→“处理器电源管理”→“最小处理器状态”，把“接通电源”改成 5%")],
        ));
    }

    // ---- CPU power limits (read through PawnIO)
    if let Some(p) = h.ring0.power.as_ref().filter(|_| is_intel(h)) {
        let pl1 = effective_limit(p.pl1, p.pl1_on, p.mmio_pl1);
        let pl2 = effective_limit(p.pl2, p.pl2_on, p.mmio_pl2);
        let w = |x: f64| if x >= 4000.0 { tr!("不限") } else { format!("{x:.0} W") };
        if let (Some(p1), Some(p2)) = (pl1, pl2) {
            let now = tr!("现在实际生效的是 PL1 {pl1} / PL2 {pl2}（取 CPU 内部和内存控制器两组限制里较低的、已启用的那个）。", pl1 = w(p1), pl2 = w(p2));
            if h.board.laptop {
                // the EC / Dynamic Tuning moves these all the time; the BIOS has no menu for them
                t.push(tip(
                    "07dbb3ea",
                    "info",
                    "CPU",
                    &tr!("CPU 功耗墙：PL1 {pl1} / PL2 {pl2}", pl1 = w(p1), pl2 = w(p2)),
                    &tr!("笔记本的功耗上限由厂商的性能模式和散热策略随时调整，插电和用电池、不同模式下都不一样，这里是读取时的值。{now}", now),
                    &[],
                ));
            } else if p1 >= 4000.0 || p2 >= 4000.0 {
                let raptor_i9 = raptor_desktop(h) && c.name.contains("i9");
                let why = if raptor_i9 {
                    let throttle = p.tjmax.unwrap_or(100.0) - p.tcc_offset.unwrap_or(0) as f64;
                    if c.name.contains("KS") {
                        tr!("很多主板默认不限功耗，13/14 代 i9 满载会冲到 300 W 以上，温度很快顶到 {t:.0} °C 再降频，长期这样也会加速老化。Intel 给 i9 的官方建议是 PL1 = PL2 = 253 W（KS 型号的 Extreme 方案是 320 W）。{now}", t = throttle, now)
                    } else {
                        tr!("很多主板默认不限功耗，13/14 代 i9 满载会冲到 300 W 以上，温度很快顶到 {t:.0} °C 再降频，长期这样也会加速老化。Intel 给 i9 的官方建议是 PL1 = PL2 = 253 W。{now}", t = throttle, now)
                    }
                } else {
                    tr!("主板没有限制 CPU 功耗，满载时会一直用到散热和供电的极限：温度高、耗电大，长期也会加速老化。Intel 的默认值见 CPU 规格表里的“处理器基础功耗 / 最大睿频功耗”。{now}", now)
                };
                t.push(tip(
                    "07b290f1",
                    "warn",
                    "CPU",
                    &tr!("CPU 功耗墙被设成了“不限”"),
                    &why,
                    &[&tr!("BIOS 里选 Intel Default Settings（华硕：Ai Tweaker → Intel Default Settings），选 Performance 或 Extreme 方案"), &tr!("改完在「稳定性测试」里跑 CPU 测试，看温度和功耗是否回到合理范围")],
                ));
            } else {
                t.push(tip("07dbb3ea", "good", "CPU", &tr!("CPU 功耗墙：PL1 {pl1} / PL2 {pl2}", pl1 = w(p1), pl2 = w(p2)), &tr!("功耗墙设定在合理范围内。{now}", now), &[]));
            }
        }
    }

    // ---- memory
    let mods = &m.modules;
    let spd_best = spd_rating(h);
    let live = h.ring0.timings.as_ref();
    if !mods.is_empty() {
        let (mut rs, mut rcl, mut from_part) = rated_set(mods).unwrap_or_default();
        if let Some(p) = spd_best {
            // the SPD's XMP / EXPO profile is the authoritative rated speed
            (rs, rcl, from_part) = (p.speed, Some(p.cl), false);
        }
        let cfg = mods.iter().map(|x| x.configured).filter(|x| *x > 0).min().unwrap_or(0);
        let kind = mods[0].kind.clone();
        // the modules' JEDEC speed (no profile) from the SPD: running above it means a profile or a
        // hand-set speed is on, only not the fastest one, which is no "conservative default"
        // Without PawnIO there is no SPD; SMBIOS "Speed" stands in when the part number rates the
        // modules higher and it isn't the running speed (MSI writes that there): ASRock's X670E Taichi
        // Carrara reports 5600 for G.Skill F5-8000J4048G24G set to 6200 by hand (2026-12-20), which
        // was told "conservative defaults, EXPO is off"
        let smbios_jedec = if from_part { mods.iter().filter(|x| x.speed > 0 && x.speed + 100 < rs && x.speed != x.configured).map(|x| x.speed).max().unwrap_or(0) } else { 0 };
        let jedec = h.ring0.spd.iter().filter_map(|s| s.jedec.as_ref().map(|p| p.speed)).max().unwrap_or(smbios_jedec);
        if cfg > 0 && rs > cfg + 100 && !tunable(h) {
            t.push(tip(
                "30013e92",
                "info",
                &tr!("内存"),
                &tr!("内存跑在 {cfg} MT/s，内存条标称 {rs} MT/s", cfg, rs),
                &tr!("笔记本和迷你主机的 BIOS 大多没有 XMP / EXPO 选项，内存按 JEDEC 标准速度运行是正常的。"),
                &[&tr!("少数游戏本的 BIOS 或厂商控制软件里有内存超频开关，有的话可以打开，开完跑一轮内存稳定性测试")],
            ));
        } else if cfg > 0 && rs > cfg + 100 && jedec > 0 && cfg > jedec + 100 {
            // 9950X / X870E APEX (2026-12-19): a DDR5-7200 kit (XMP 7200 and 6000, JEDEC 5600) set to 6200
            // by hand was told "conservative defaults, EXPO is off"
            let profile = if is_intel(h) { "XMP".to_string() } else { tr!("EXPO / XMP（DOCP）") };
            // Ryzen 7000 / 9000 DDR5: up to about 6400 the memory controller keeps the memory's clock
            // (UCLK = MEMCLK); the SMU table says which mode runs
            let ryzen_ddr5 = !is_intel(h) && kind == "DDR5" && (6000..=6400).contains(&cfg);
            let clocks = h.ring0.smu.as_ref().and_then(|s| s.now.uclk.zip(s.now.mclk));
            let half = clocks.is_some_and(|(u, m)| u + 1.0 < m);
            if ryzen_ddr5 && half {
                let (u, m) = clocks.unwrap_or_default();
                t.push(tip(
                    "8e3d51c7",
                    "info",
                    &tr!("内存"),
                    &tr!("内存跑在 {cfg} MT/s，但内存控制器只跑一半频率（2:1）", cfg),
                    &tr!("UCLK {uclk} MHz，MEMCLK {mclk} MHz。锐龙 7000 / 9000 在 6400 MT/s 以内多数能让两者同频（1:1），延迟更低；2:1 时同样的速度反而更慢。", uclk = u.round(), mclk = m.round()),
                    &[&tr!("BIOS 里找到 UCLK DIV1 MODE（华硕在 Ai Tweaker 里），选 UCLK=MEMCLK"), &tr!("保存重启后，用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误")],
                ));
            } else if ryzen_ddr5 {
                let one = match clocks {
                    Some((_, m)) => tr!("现在 UCLK = MEMCLK = {mclk} MHz（1:1）。", mclk = m.round()),
                    None => String::new(),
                };
                t.push(tip(
                    "8e3d51c7",
                    "good",
                    &tr!("内存"),
                    &tr!("内存跑在 {cfg} MT/s（标称 {rs}）：正好是锐龙的甜点速度", cfg, rs),
                    &format!("{}{}", tr!("现在的速度高于 JEDEC 默认的 {jedec}，说明 BIOS 里已经开了 {profile} 或手动设了速度。锐龙 7000 / 9000 的内存控制器在 6000–6400 能和内存同频，再往上通常要切到 2:1，延迟反而变高，所以低于标称的 {rs} 不算浪费。", jedec, profile, rs), one),
                    &[],
                ));
            } else {
                t.push(tip(
                    "6b0f2a94",
                    "info",
                    &tr!("内存"),
                    &tr!("内存跑在 {cfg} MT/s，低于标称的 {rs} MT/s", cfg, rs),
                    &tr!("现在的速度高于 JEDEC 默认的 {jedec}，说明 BIOS 里开了较慢的预设（比如 {profile} 的 Profile 2）或手动设了速度，不是没开 {profile}。如果是为了稳定特意降的，保持就好。", jedec, profile),
                    &[&tr!("想跑到标称速度：BIOS 里选 {profile} 的 Profile 1", profile), &tr!("保存重启后，用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误")],
                ));
            }
        } else if rs > cfg + 100 && am5_four(h).is_some_and(|s| s + 100 >= AM5_FOUR) {
            // four modules on AM5 at or above AMD's 3600: no preset is missing, the tip about the
            // four modules below says what runs and why
        } else if cfg > 0 && rs > cfg + 100 {
            // a warning only with an XMP / EXPO rating (part number or SPD): SMBIOS "Speed" alone may
            // be the module's JEDEC speed, which a platform that supports less (DDR5-5600 sticks on
            // a 4800 platform) runs below without any profile to switch on
            let trusted = from_part || spd_best.is_some();
            t.push(tip(
                "3c72adcd",
                if trusted { "warn" } else { "info" },
                &tr!("内存"),
                &tr!("内存只跑在 {cfg} MT/s，标称能到 {rs} MT/s", cfg, rs),
                &{
                    let cl = rcl.map(|c| format!(" CL{c}")).unwrap_or_default();
                    let pct = (rs - cfg) * 100 / rs;
                    let profile = if is_intel(h) { "XMP".to_string() } else { tr!("EXPO / XMP（DOCP）") };
                    if from_part {
                        tr!("内存条型号上标的速度是 {rs}{cl}，但现在按保守默认值运行，少了约 {pct}% 的带宽。这通常是 BIOS 里没开 {profile}。", rs, cl, pct, profile)
                    } else if spd_best.is_some() {
                        tr!("内存条的 SPD 里标的速度是 {rs}{cl}，但现在按保守默认值运行，少了约 {pct}% 的带宽。这通常是 BIOS 里没开 {profile}。", rs, cl, pct, profile)
                    } else {
                        tr!("内存条报告的最高速度是 {rs}{cl}，现在跑在 {cfg}，少了约 {pct}% 的带宽。可能是 BIOS 里没开 {profile}，也可能是处理器或主板只支持到现在这个速度。", rs, cl, cfg, pct, profile)
                    }
                },
                &[
                    &if is_intel(h) { tr!("进 BIOS，找到 XMP（华硕叫 Ai Overclock Tuner → XMP I）选项，选 Profile 1") } else { tr!("进 BIOS，找到 EXPO / DOCP 选项，选 Profile 1") },
                    &tr!("保存重启后，用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误"),
                ],
            ));
        } else if cfg > 0 && rs > 0 && cfg > rs + 100 && (from_part || spd_best.is_some()) {
            // only with a trusted rating: SMBIOS "Speed" is often the JEDEC 4800 under a working XMP
            let rated_cl = rcl.map(|c| format!(" CL{c}")).unwrap_or_default();
            let rated = if from_part {
                tr!("内存条型号上标的速度是 {rs}{cl}。", rs, cl = rated_cl)
            } else {
                tr!("内存条的 SPD 里标的速度是 {rs}{cl}。", rs, cl = rated_cl)
            };
            let now = match tighter {
                Some((l, _)) => tr!("现在被手动（或主板自动）超频到了 {cfg}，时序也收紧到了 CL{l}。", cfg, l),
                None => tr!("现在被手动（或主板自动）超频到了 {cfg}。", cfg),
            };
            t.push(tip(
                "f03bcdf5",
                if unstable { "warn" } else { "info" },
                &tr!("内存"),
                &tr!("内存跑在 {cfg} MT/s，超过了标称的 {rs} MT/s", cfg, rs),
                &sentences(&[rated, now, tr!("能稳定就没问题，但死机、蓝屏、无故重启时要先怀疑这一点。")]),
                &[&tr!("用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误"), &tr!("出现不稳定时，BIOS 里先把内存改回标称速度（选 EXPO / XMP 的 Profile 1）再观察")],
            ));
        } else if cfg > 0 && rs > 0 && cfg >= rs.saturating_sub(100) && rs > if kind == "DDR5" { 4800 } else { 2666 } {
            match mem_over_cpu(h) {
                // XMP is fine on its own, but on an unstable PC it is one of the suspects
                Some((_, spec)) if unstable => {
                    let mut d = vec![tr!("XMP 是内存厂家标的超频设置：内存条本身能跑这个速度，能不能稳定还要看处理器的内存控制器和主板。")];
                    if mods.len() == 4 {
                        d.push(tr!("插满 4 条（每个通道 2 条）时，内存控制器的负担更重。"));
                    }
                    d.push(tr!("这台电脑最近有意外重启或硬件错误，要把它算进怀疑对象。"));
                    t.push(tip(
                        "c89bbbf3",
                        "warn",
                        &tr!("内存"),
                        &tr!("内存按 XMP 跑在 {cfg} MT/s，超过处理器官方支持的 {spec} MT/s", cfg, spec),
                        &sentences(&d),
                        &[
                            &if h.board.maker.to_uppercase().contains("ASUS") { tr!("BIOS 里先关掉 XMP（华硕：Ai Overclock Tuner 选 Auto），观察一两周") } else { tr!("BIOS 里先关掉 XMP，观察一两周") },
                            &tr!("不再死机就是内存超频的问题：可以重新打开 XMP 后手动降一档频率，再用本软件的内存稳定性测试确认"),
                        ],
                    ));
                }
                _ => {
                    let detail = if tunable(h) { tr!("XMP / EXPO 已生效。") } else { String::new() };
                    t.push(tip("38d88195", "good", &tr!("内存"), &tr!("内存已经跑在标称速度 {cfg} MT/s", cfg), &detail, &[]));
                }
            }
        }
        let n = mods.len();
        // Intel N-series (Alder Lake-N, Twin Lake) has one memory channel by design
        let one_channel_cpu = h.cpu.name.to_ascii_uppercase().split(|c: char| c.is_whitespace() || c == '-').any(|w| {
            matches!(w, "N50" | "N95" | "N97" | "N100" | "N150" | "N200" | "N250" | "N300" | "N305" | "N350" | "N355")
        });
        if n == 1 && one_channel_cpu {
            // nothing to add: the processor has a single channel
        } else if n == 1 && h.board.laptop && mods[0].soldered() {
            t.push(tip("a5c19af3", "info", &tr!("内存"), &tr!("内存是单通道的"), &tr!("这台笔记本的内存焊在主板上，带宽只有双通道的一半，游戏帧数和核显性能会受影响。"), &[]));
        } else if n == 1 && (mods[0].soldered() || (h.cpu.mobile && !h.board.laptop)) {
            // a mini PC (laptop processor, desktop case): often one slot only, or soldered memory;
            // worth knowing, not a fault
            t.push(tip(
                "a5c19af3",
                "info",
                &tr!("内存"),
                &tr!("内存是单通道的"),
                &tr!("只有一根内存条（或一组焊在主板上的内存），带宽只有双通道的一半，游戏帧数和核显性能会受影响。迷你主机和品牌机常常只有一个内存插槽。"),
                &[&tr!("看说明书或拆开后盖，有空的内存插槽就加一根同频率、同容量的内存条")],
            ));
        } else if n == 1 {
            let how: Vec<String> = if h.board.laptop {
                vec![tr!("先看这台笔记本有没有空的内存插槽（有的机型只有一个）"), tr!("有空槽就加一根同频率、同容量的 SO-DIMM 内存条")]
            } else {
                vec![tr!("再加一根同型号、同容量的内存条，插在主板说明书推荐的第二个插槽（通常是 A2 + B2）")]
            };
            let how: Vec<&str> = how.iter().map(String::as_str).collect();
            t.push(tip("98708283", "warn", &tr!("内存"), &tr!("只有一根内存条（单通道）"), &tr!("单通道带宽只有双通道的一半，游戏帧数和核显性能都会明显受影响。"), &how));
        } else if n % 2 == 1 {
            t.push(tip("8b43c9a1", "info", &tr!("内存"), &tr!("插了 {n} 根内存（单数）", n), &tr!("单数内存条时，只有一部分容量能以双通道运行。"), &[&tr!("换成成对的内存条")]));
        } else if n >= 2 && m.channel_count == Some(1) && !one_channel_cpu {
            t.push(tip(
                "d1f6a083",
                "warn",
                &tr!("内存"),
                &tr!("{n} 根内存都插在同一个通道上", n),
                &tr!("这样只能单通道运行，带宽只有双通道的一半，游戏帧数和核显性能都会明显受影响。内存本身没有问题，换个插槽就行。"),
                &[&tr!("关机断电后，按主板说明书把两根内存插到推荐的两个插槽（四个插槽的主板通常是 A2 + B2，也就是离处理器第二和第四个）")],
            ));
        }
        let mut parts: Vec<&str> = mods.iter().map(|x| x.part.trim()).collect();
        parts.dedup();
        let mut sizes: Vec<u64> = mods.iter().map(|x| x.size).collect();
        sizes.dedup();
        if parts.len() > 1 || sizes.len() > 1 {
            t.push(tip(
                "8d298ac4",
                "info",
                &tr!("内存"),
                &tr!("混插了不同型号或容量的内存"),
                &tr!("能用，但 XMP 不一定稳定，超频空间也会小很多。出现蓝屏时先怀疑这一点。"),
                &[&tr!("开 XMP 后务必做一次内存稳定性测试")],
            ));
        }
        if let Some(now) = am5_four(h) {
            // the COLORFUL X870E bench (2026-12-24): 4 × 32 GB dual-rank at their XMP 5600 ran 25
            // minutes of the gentle memory test without an error, so a speed above AMD's is no fault
            let over = now > AM5_FOUR + 100;
            let mut d = vec![tr!("AMD 给 AM5 锐龙标的内存速度是：插 2 根 DDR5-5200 或 5600，插满 4 根 DDR5-{four}。", four = AM5_FOUR)];
            d.push(if over {
                tr!("现在跑在 {cfg} MT/s，比它高，能不能稳定要看这颗处理器和主板；测过没有错误就可以放心用。", cfg = now)
            } else {
                tr!("所以现在跑在 {cfg} MT/s 是正常的，不是设置错了。", cfg = now)
            });
            if over && unstable {
                d.push(tr!("这台电脑最近有意外重启或硬件错误，要把它算进怀疑对象。"));
            }
            let test = tr!("用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误");
            let faster = tr!("想更快可以在 BIOS 里开 EXPO / DOCP，再用本软件的内存稳定性测试跑 30 分钟以上，确认没有错误");
            t.push(tip("9a28dfa6", if over && unstable { "warn" } else { "info" }, &tr!("内存"), &tr!("插满 4 根 DDR5"), &sentences(&d), &[if over { &test } else { &faster }]));
        } else if kind == "DDR5" && n >= 4 {
            t.push(tip(
                "9a28dfa6",
                "info",
                &tr!("内存"),
                &tr!("插满 4 根 DDR5"),
                &tr!("4 根 DDR5 对内存控制器压力很大，多数平台只能稳定在 5200–5600 MT/s 左右，开高频 XMP 容易开不了机或不稳定。"),
                &[&tr!("追求频率的话用 2 根大容量条代替 4 根")],
            ));
        }
        if m.load >= 85 {
            t.push(tip("e5f00f9d", "info", &tr!("内存"), &tr!("内存已经用了 {load}%", load = m.load), &tr!("内存吃紧时系统会把数据换到硬盘上，会卡顿。"), &[&tr!("在「实时监控」里看看哪个程序占得最多"), &tr!("常年这么高的话考虑加内存")]));
        }
        // Gear and timings are BIOS settings that laptop firmware doesn't offer
        if let Some(l) = live.filter(|_| tunable(h)) {
            let speed = l.speed.unwrap_or(cfg as f64);
            if is_intel(h) && l.ddr == "DDR4" && l.gear == "Gear 2" && speed > 0.0 && speed <= 3800.0 {
                t.push(tip(
                    "110e69e4",
                    "warn",
                    &tr!("内存"),
                    &tr!("DDR4 {speed:.0} 跑在 Gear 2", speed),
                    &tr!("Gear 2 时内存控制器只跑内存频率的一半，延迟会多出 10 ns 左右。Intel 12–14 代的 DDR4 在 3600 以内几乎都能用 Gear 1（1:1）稳定运行。"),
                    &[&tr!("BIOS 里把 Gear 模式设为 Gear 1（华硕：Ai Tweaker → Memory Controller : DRAM Frequency Ratio → 1:1）"), &tr!("改完用本软件的内存稳定性测试跑 30 分钟以上")],
                ));
            }
            if let (Some(p), Some(ch)) = (spd_best, l.channels.first()) {
                let x = &ch.t;
                if (speed - p.speed as f64).abs() < 60.0 && (x.cl > p.cl || x.rcd > p.rcd + 1 || x.rp > p.rp + 1) {
                    t.push(tip(
                        "a63e05a5",
                        "info",
                        &tr!("内存"),
                        &tr!("实际时序 {now} 比 {profile} 的 {rated} 松", now = x.short(), profile = p.name, rated = p.short()),
                        &tr!("频率已经按 XMP 跑了，但主时序比内存条标的宽松，通常是主板为了稳定自动放宽的，性能会差一点。"),
                        &[&tr!("BIOS 里确认选的是 XMP Profile 1（不是 XMP Tweaked 或自动）"), &tr!("也可以手动把主时序填成内存条标的数值，再跑内存稳定性测试")],
                    ));
                }
            }
        }
        for x in h.ring0.spd.iter().filter(|x| !x.chip_guess.is_empty()).take(1) {
            t.push(tip("e296cbcd", "info", &tr!("内存"), &tr!("内存颗粒：{chip}", chip = x.chip_guess), &tr!("从内存条 SPD 里读到的颗粒厂是 {maker}（{die}）；具体是哪种颗粒是根据颗粒厂、容量、速度等信息推测的，不是 100% 确定。", maker = x.dram_maker, die = x.die), &[]));
        }
    }

    // ---- graphics
    // lanes: NVML's live link for NVIDIA, the link Windows recorded at start for other cards;
    // a laptop GPU's lane count is fixed by its design
    let width = |s: &str| s.rsplit('x').next().and_then(|w| w.trim().parse::<u32>().ok());
    let lanes = |g: &crate::hw::GpuInfo| match &g.nv {
        Some(nv) => width(&nv.pcie_now).zip(width(&nv.pcie_max)),
        None => g.link.as_ref().map(|l| (l.width, l.max_width)),
    };
    let link_text = |g: &crate::hw::GpuInfo| match &g.nv {
        Some(nv) => (nv.pcie_now.clone(), nv.pcie_max.clone()),
        None => g.link.as_ref().map(|l| (l.now.clone(), l.max.clone())).unwrap_or_default(),
    };
    // several cards: the board splits the processor's graphics lanes (x8/x8) and puts further slots on
    // the chipset (often x4), so a narrower link is the design, not a badly seated card. One tip for all
    // cards, naming each, instead of a "move it to the first slot" warning per card.
    let cards: Vec<&crate::hw::GpuInfo> =
        h.gpus.iter().filter(|g| crate::display::integrated(&g.name, &g.vendor) != Some(true) && lanes(g).is_some()).collect();
    let multi = cards.len() >= 2 && !h.board.laptop;
    if multi && cards.iter().any(|g| lanes(g).is_some_and(|(now, max)| now < max)) {
        let narrow = cards.iter().any(|g| lanes(g).is_some_and(|(now, max)| now < max && now < 4));
        let lines: Vec<String> = cards
            .iter()
            .map(|g| {
                let (now, max) = link_text(g);
                tr!("{name}：{now}（显卡支持 {max}）", name = g.name, now, max)
            })
            .collect();
        let mut how: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        let check = tr!("想调整插槽前先看主板说明书里的 PCIe 通道分配表；某张卡只有 x1 或 x2 时，关机后重新插紧或换一条插槽");
        how.push(&check);
        t.push(tip(
            "295e753f",
            if narrow { "warn" } else { "info" },
            &tr!("显卡"),
            &tr!("{n} 张显卡分着用 PCIe 通道", n = cards.len()),
            &tr!("装多张显卡时，主板把处理器给显卡的通道拆给两条插槽（常见各 x8），再往下的插槽一般接芯片组（常见 x4，带宽还和其他设备共用）。这是主板的设计，不是没插好。AI 推理和渲染在数据装进显存后对通道带宽不敏感；多卡训练要频繁互传数据，最慢的那条链路会拖后腿。"),
            &how,
        ));
    }
    for g in &h.gpus {
        if let (Some((now, max)), false, false) = (lanes(g), h.board.laptop, multi) {
            if now < max {
                match apu_gpu_lanes(&h.cpu) {
                    // the processor gives the slot no more: explain instead of sending them to re-seat the card
                    Some((cap, am5)) if now >= cap => t.push(tip(
                        "a838de69",
                        "info",
                        &tr!("显卡"),
                        &tr!("显卡跑在 PCIe x{now}，这是处理器的上限", now),
                        &tr!("{cpu} 只给显卡插槽 {lanes} 条 PCIe 通道，显卡本身支持 x{max}。插在哪个插槽都一样，不是故障。对多数游戏的帧数影响很小，显存不够用、要经常从内存搬数据时才明显。", cpu = h.cpu.name, lanes = cap, max),
                        &[&if am5 { tr!("以后换处理器时，Ryzen 7000 / 9000 系列能给显卡插槽完整的 16 条通道") } else { tr!("以后换处理器时，Ryzen 5000 系列能给显卡插槽完整的 16 条通道（老主板可能要先更新 BIOS）") }],
                    )),
                    // the board split the processor's graphics x16 and other devices use the rest
                    // (`pcie::lane_sharers`; 9800X3D / ROG CROSSHAIR X670E EXTREME, 2026-12-20: an RTX 5070 Ti
                    // at PCIe 5.0 x8 of x16 beside two M.2 drives at x4 each): the board's design, so no
                    // "re-seat the card" warning; x2 or x1 is still one
                    _ if !g.lane_sharers.is_empty() && now >= 4 => {
                        let (now_text, max_text) = link_text(g);
                        let generation = |s: &str| s.strip_prefix("PCIe ").and_then(|v| v.split('.').next()).and_then(|v| v.parse::<u32>().ok());
                        let list = g.lane_sharers.join(&tr!("、"));
                        let mut d = vec![tr!("主板把处理器给显卡插槽的 {max} 条 PCIe 通道拆开了：显卡用 {now} 条，其余的给了 {list}。这是主板的设计（它们插在和显卡插槽共享通道的插槽上），不是没插好。", max, now, list)];
                        // NVIDIA cards drop the link's generation at idle: compare only at full speed
                        match (generation(&now_text), generation(&max_text)) {
                            (Some(a), Some(b)) if a == b && a >= 2 && now * 2 <= 16 => {
                                let same = crate::pcie::text(a - 1, now * 2);
                                d.push(tr!("{link} 的带宽和 {same} 一样，对多数游戏的帧数影响很小，显存不够用、要经常从内存搬数据时才明显。", link = now_text, same))
                            }
                            _ => d.push(tr!("对多数游戏的帧数影响很小，显存不够用、要经常从内存搬数据时才明显。")),
                        }
                        t.push(tip(
                            "fc449b11",
                            "info",
                            &tr!("显卡"),
                            &tr!("显卡跑在 PCIe x{now}，其余通道分给了其他设备", now),
                            &sentences(&d),
                            &[&tr!("想让显卡跑满 x{max}，就把这些设备挪到不和显卡共享通道的插槽：主板说明书的 PCIe / M.2 通道分配表里写着哪些插槽共享", max)],
                        ))
                    }
                    // 9950X / X870E APEX (2026-12-19): an RTX 5070 Ti at PCIe 4.0 x2 of 5.0 x16, slot held at
                    // Gen 4; a riser cable is the usual suspect then, which the old text never named
                    _ => t.push(tip(
                        "f36870df",
                        "warn",
                        &tr!("显卡"),
                        &tr!("显卡只跑在 PCIe x{now}，它支持 x{max}", now, max),
                        &{
                            let mut d = vec![tr!("可能插在了次要的显卡插槽、显卡或转接线接触不好，或者 M.2 硬盘占用了通道。")];
                            if now < 4 && max >= 8 {
                                d.push(tr!("只剩 x{now} 多半是接触问题：和 M.2 共享通道一般只会让显卡降到 x8。", now));
                            }
                            sentences(&d)
                        },
                        &[
                            &tr!("把显卡插到离 CPU 最近的那条长插槽"),
                            &tr!("关机断电后把显卡重新插紧；竖装用了转接线的话，把转接线两头都重新插紧，还不行就换一根转接线，或者先把显卡直插在主板上试试"),
                            &tr!("看主板说明书，有的 M.2 插槽会和显卡插槽共享通道"),
                        ],
                    )),
                }
            }
        }
        // Resizable BAR for every card maker: NVML's BAR1 for NVIDIA, the window Windows assigned otherwise
        let vram = g.nv.as_ref().map(|n| n.mem_total).filter(|m| *m > 0).unwrap_or(g.vram);
        // only cards that can use it: an RTX 20 or RX 5000 card always shows the 256 MB window
        if g.rebar == Some(false) && vram > 2 * 1073741824 && crate::gpudb::rebar_capable(&g.chip) {
            let title = if g.vendor == "AMD" { tr!("Smart Access Memory（可调整大小 BAR）没开") } else { tr!("可调整大小 BAR（Resizable BAR）没开") };
            if h.board.laptop {
                t.push(tip(
                    "c1feff35",
                    "info",
                    &tr!("显卡"),
                    &title,
                    &tr!("开了以后 CPU 能一次访问全部显存，很多新游戏能多 3–10% 帧数。笔记本的 BIOS 里一般没有这个开关，要靠厂商发布支持它的 BIOS 和显卡 VBIOS 更新。"),
                    &[&tr!("到{site}，看这款机型的 BIOS / VBIOS 更新说明里有没有 Resizable BAR", site = maker_site(h))],
                ));
            } else {
                t.push(tip(
                    "c1feff35",
                    "warn",
                    &tr!("显卡"),
                    &title,
                    &tr!("开了以后 CPU 能一次访问全部显存，很多新游戏能多 3–10% 帧数。"),
                    &[&tr!("BIOS 里关闭 CSM（兼容模式），打开 Above 4G Decoding 和 Re-Size BAR Support"), &tr!("Windows 必须是 UEFI 方式安装的（硬件信息里“启动方式”显示 UEFI 即可）")],
                ));
            }
        }
        let Some(nv) = &g.nv else { continue };
        // said as it is: whether the chip, its BIOS or the name is the reason can't be told from here
        if let (Some(cores), Some(std)) = (nv.cores, g.cores_std) {
            if cores > 0 && cores < std {
                t.push(tip(
                    "5d9e27b1",
                    "warn",
                    &tr!("显卡"),
                    &tr!("{name} 的 CUDA 核心比标准少 {n} 个", name = g.name, n = std - cores),
                    &tr!("NVIDIA 的驱动报告这张卡有 {cores} 个 CUDA 核心，这个型号的标准是 {std} 个。机灵看不出原因，可能是核心有缺、刷过别的 BIOS，或者显卡的名字被改过。", cores, std),
                    &[&tr!("用 GPU-Z 再核对一次：看“Shaders”那一栏的数字"), &tr!("数字确实不对的话，联系卖家或显卡厂商，把这两个数字告诉他们")],
                ));
            }
        }
        if overclock {
            // laptop GPUs report a higher maximum (Dynamic Boost) but don't let anyone raise the limit
            if let (Some(lim), Some(max), false) = (nv.power_limit, nv.power_max, h.board.laptop) {
                if max > lim + 5.0 {
                    t.push(tip(
                        "e15edca9",
                        "oc",
                        &tr!("显卡"),
                        &tr!("{name}：功耗墙还能从 {lim:.0} W 调到 {max:.0} W", name = g.name, lim, max),
                        &tr!("这是显卡厂商允许的上限，在受功耗限制的游戏里能多一点频率。代价是更热、更吵。"),
                        &[&tr!("在「实时监控」里看显卡“频率受限原因”，经常显示“功耗墙”时才值得调"), &tr!("调完玩一会儿游戏，温度别超过 83 °C")],
                    ));
                }
            }
            t.push(tip(
                "9ea1c538",
                "oc",
                &tr!("显卡"),
                &tr!("{name}：降压往往比加频更划算", name = g.name),
                &tr!("NVIDIA 显卡出厂电压留了余量。把频率-电压曲线在 0.90–0.95 V 处拉平，通常能保持接近原来的频率，同时功耗和温度下降一截。显存频率一般还能再加一些（经验值：GDDR6X/GDDR7 多数能 +500～+1000 MHz）。"),
                &[
                    &if h.board.laptop { tr!("每次只改一项，改完在平时玩的游戏里试一会儿") } else { tr!("每次只改一项，改完跑游戏或 3D 测试至少 20 分钟") },
                    &tr!("画面出现闪烁色块、驱动重置就退回上一步"),
                    &tr!("显存加多了不会马上崩，但会自动纠错导致性能反而下降：加了以后帧数不升就退回"),
                ],
            ));
        }
    }
    // DLSS Frame Generation (RTX 40 and 50 series) needs hardware-accelerated GPU scheduling. That is one
    // Windows setting for all cards, so one tip: the three RTX 5060 Ti of the 9700X workstation got three.
    let no_sched: Vec<&str> = h.gpus.iter().filter(|g| g.hw_sched == Some(false) && frame_gen_card(&g.name)).map(|g| g.name.as_str()).collect();
    if !no_sched.is_empty() {
        let win11 = h.os.build.split('.').next().and_then(|b| b.parse::<u32>().ok()).is_some_and(|b| b >= 22000);
        let title = match no_sched.as_slice() {
            [name] => tr!("“硬件加速 GPU 计划”没开，{name} 用不了 DLSS 帧生成", name = *name),
            _ => tr!("“硬件加速 GPU 计划”没开，{n} 张显卡都用不了 DLSS 帧生成", n = no_sched.len()),
        };
        t.push(tip(
            "97d9e165",
            "warn",
            &tr!("显卡"),
            &title,
            &tr!("NVIDIA 的 DLSS 帧生成要求打开 Windows 的“硬件加速 GPU 计划”，没开的话游戏里这个选项是灰的。打开后由显卡自己安排任务，一般还能稍微降低延迟。"),
            &[
                &if win11 {
                    tr!("打开 设置 → 系统 → 屏幕 → 显示卡 → 高级图形设置（有的版本叫“更改默认图形设置”），打开“硬件加速 GPU 计划”")
                } else {
                    tr!("打开 设置 → 系统 → 显示 → 图形设置，打开“硬件加速 GPU 计划”")
                },
                &tr!("重启电脑后才生效"),
            ],
        ));
    }

    // ---- NVIDIA power management mode (one setting for every NVIDIA card)
    if let Some(m) = h.nv_power.filter(|m| m.value == crate::nvapi::PREFER_MAX) {
        // the setting alone doesn't settle it, what the card was doing does (`nvml::stays_fast`)
        let (level, title, detail) = match m.stays_fast {
            Some(true) => {
                let mut detail = vec![tr!("NVIDIA 驱动的全局设置里，“电源管理模式”设成了“最高性能优先”：显卡没活干时也保持最高频率和电压，不会降到省电状态，白白多耗电、多发热，风扇也更难停转。玩游戏并不会因此更快：有负载时显卡本来就会升到最高频率。很多“游戏优化”教程会教人这样设。")];
                if let Some((load, mhz, w)) = m.sample {
                    detail.push(tr!("刚才显卡几乎没有负载（占用 {load}%），却跑在 {mhz} MHz，功耗 {w:.0} W。", load, mhz, w));
                }
                ("warn", tr!("NVIDIA 电源管理模式是“最高性能优先”，显卡空闲时也不降频"), sentences(&detail))
            }
            Some(false) => {
                let mut detail = vec![tr!("NVIDIA 驱动的全局设置里，“电源管理模式”设成了“最高性能优先”，不过显卡没什么活时仍会降到省电状态，现在没有因此多耗电。")];
                if let Some((load, mhz, w)) = m.sample {
                    detail.push(tr!("刚才显卡占用 {load}%，频率 {mhz} MHz，功耗 {w:.0} W。", load, mhz, w));
                }
                detail.push(tr!("但在有的电脑上，显示器接在这张显卡上、或者有程序一直用着它时，它就不再降频，白白多耗电、多发热。玩游戏并不会因为这个设置更快：有负载时显卡本来就会升到最高频率。"));
                ("info", tr!("NVIDIA 电源管理模式是“最高性能优先”，不过显卡空闲时仍会降频"), sentences(&detail))
            }
            None => (
                "warn",
                tr!("NVIDIA 电源管理模式是“最高性能优先”，显卡空闲时可能也不降频"),
                tr!("NVIDIA 驱动的全局设置里，“电源管理模式”设成了“最高性能优先”：显示器接在显卡上、或者有程序用着它时，没什么活也可能一直保持最高频率和电压，白白多耗电、多发热，风扇也更难停转。刚才没看到显卡空闲的样子，说不准这台电脑上是不是这样。玩游戏并不会因为这个设置更快：有负载时显卡本来就会升到最高频率。"),
            ),
        };
        t.push(tip(
            "d2ae0fed",
            level,
            &tr!("显卡"),
            &title,
            &detail,
            &[
                &tr!("打开 NVIDIA 控制面板 → 管理 3D 设置 → 全局设置，把“电源管理模式”改回“正常”，点“应用”"),
                &tr!("用 NVIDIA App 的话：图形 → 全局设置 → 电源管理模式 → 正常"),
                &tr!("个别游戏确实需要时，只在那个游戏的“程序设置”里设成“最高性能优先”"),
            ],
        ));
    }

    // ---- NVIDIA's shader cache without a size limit: old entries are never dropped
    if let Some(m) = h.nv_power.filter(|m| m.shader_cache_unlimited && m.shader_cache_bytes >= 10 << 30) {
        let size = crate::util::fmt_size(m.shader_cache_bytes);
        let mut detail = tr!("NVIDIA 驱动的全局设置里，“着色器缓存大小”设成了“无限制”（很多“游戏优化”教程会教人这样设）。着色器缓存能让游戏少卡顿，但没有上限时旧的缓存不会被清掉，只会越积越多：%LOCALAPPDATA%\\NVIDIA\\DXCache 现在占了 {size}。", size);
        if m.shader_cache_stale >= 1 << 30 {
            detail.push_str(&tr!("其中 {stale} 已经超过 30 天没有更新过，多半是更新驱动以前、或者已经不玩的游戏留下的。", stale = crate::util::fmt_size(m.shader_cache_stale)));
        }
        t.push(tip(
            "fe8fb8bf",
            "info",
            &tr!("显卡"),
            &tr!("NVIDIA 着色器缓存没有大小上限，已经占了 {size}", size),
            &detail,
            &[
                &tr!("打开 NVIDIA 控制面板 → 管理 3D 设置 → 全局设置，把“着色器缓存大小”改回“驱动程序默认值”（或者 10 GB），点“应用”"),
                &tr!("想马上腾出空间：关掉所有游戏，在文件资源管理器的地址栏输入 %LOCALAPPDATA%\\NVIDIA\\DXCache 回车，删掉里面的文件。缓存会自动重建，之后每个游戏第一次打开时会稍微卡一会儿"),
            ],
        ));
    }

    // ---- a graphics-card fan left under manual control with nothing running that drives it
    if let Some((g, s)) = h.gpus.iter().filter(|_| h.fan_tool.is_none()).find_map(|g| g.nv.as_ref().and_then(|n| n.fan_manual.map(|s| (n, s)))) {
        // a fan tool that crashes again and again will leave the fans stuck again: better let the card
        // control them (the 13900KS: MSI Afterburner 4.6.7 Beta 2, 6 crashes in 30 days)
        let crashed = h.os.fan_tool_crashes.first();
        let first = match crashed {
            Some(c) if c.count >= 2 && c.name == "MSI Afterburner" => tr!("MSI Afterburner 经常崩溃，靠它的风扇曲线不可靠：打开它，在设置的“风扇”页取消勾选“用户自定义的软件自动风扇控制”（英文界面：Enable user defined software automatic fan control），再点“确定”。风扇就回到显卡自己的温度控制，它以后再崩溃也不会把风扇卡住"),
            Some(c) if c.count >= 2 => tr!("{tool} 经常崩溃，靠它的风扇曲线不可靠：打开它，关掉自定义风扇曲线，把风扇改回自动（Auto），再点“应用”。风扇就回到显卡自己的温度控制，它以后再崩溃也不会把风扇卡住", tool = c.name),
            _ if h.gpu_tuners.is_empty() => tr!("重新打开你用来调显卡风扇的软件，它会重新按自己的风扇曲线控制；不想再用它控制风扇的话，在里面把风扇改回自动（Auto），再点“应用”"),
            _ => tr!("重新打开 {tools}：这台电脑开机会自动启动它，但它现在没有在运行。打开后它会重新按自己的风扇曲线控制；不想再用它控制风扇的话，在里面把风扇改回自动（Auto），再点“应用”", tools = h.gpu_tuners.join(&tr!("、"))),
        };
        let mut detail = tr!("NVIDIA 驱动报告 {gpu} 的风扇现在是手动控制，转速固定在 {s}%：玩游戏时显卡变热，风扇也不会加快，温度会比平时高，到上限后显卡会自动降频。现在也没有调风扇的软件在运行，这通常是这类软件（比如 MSI Afterburner 的自定义风扇曲线）退出或崩溃后留下的：它把风扇切到手动以后自己不在了，转速就一直停在最后那个值。", gpu = g.name, s);
        if let Some(c) = crashed {
            detail.push_str(&tr!("{tool} 最近 30 天崩溃了 {n} 次，最近一次在 {last}。", tool = c.name, n = c.count, last = c.last));
        }
        t.push(tip(
            "6095a156",
            "warn",
            &tr!("显卡"),
            &tr!("显卡风扇被固定在 {s}%，变热时不会自动加快", s),
            &detail,
            &[&first, &tr!("或者重启电脑：风扇会回到显卡自己的温度控制，开机自动启动的调节软件之后再按它的设置接管"), &tr!("如果是你有意把风扇固定在这个转速，可以点“不再显示”")],
        ));
    }

    // ---- displays
    let shown = |d: &crate::display::Display| if d.name.is_empty() { tr!("显示器（{conn}）", conn = d.connection) } else { d.name.clone() };
    let card = h.gpus.iter().find(|g| crate::display::integrated(&g.name, &g.vendor) == Some(false));
    let outside: Vec<_> = h.displays.iter().filter(|d| !d.internal && !d.indirect).collect();
    // a desktop with a graphics card whose monitors all hang on the board's ports (laptops are wired that way on purpose)
    if let (Some(card), false) = (card, h.board.laptop) {
        if let Some(d) = outside.first().filter(|_| outside.iter().all(|d| crate::display::integrated(&d.gpu, &d.gpu_vendor) == Some(true))) {
            t.push(tip(
                "a6a58066",
                "warn",
                &tr!("显卡"),
                &tr!("显示器接在主板的接口上，没接独立显卡"),
                &tr!("这台电脑有独立显卡 {card}，但 {monitor} 接在主板的视频接口上，由核显 {igpu} 输出画面。游戏虽然仍可以用独立显卡计算，但画面要绕道核显，帧数会降低、延迟变高，高刷新率和 FreeSync / G-SYNC 也可能用不了。", card = card.name, monitor = shown(d), igpu = d.gpu),
                &[&tr!("关机后把显示器的线从主板接口拔下来，插到独立显卡的接口上（机箱背面靠下、横着排的那一组）"), &tr!("如果是故意这样接的（比如只让核显负责显示），可以忽略这条")],
            ));
        }
    }
    for b in &h.batteries {
        // health from the battery's own fuel gauge; ignore nonsense (tiny design values, > 100 %)
        let Some(n) = b.health.filter(|n| *n < 80.0 && b.design >= 10_000) else { continue };
        let worn = n < 60.0;
        let (full, design) = (b.full as f64 / 1000.0, b.design as f64 / 1000.0);
        let replace = tr!("续航不够用、电池鼓包或机身翘起时，到{site}联系更换电池", site = maker_site(h));
        let limit = tr!("常插着电用的话，在厂商的电脑管理软件里把充电上限设到 80% 左右（很多笔记本有这个选项），能让电池老得慢一些");
        let report = tr!("在命令提示符里运行 powercfg /batteryreport，能看到 Windows 记下的容量变化");
        let mut how: Vec<&str> = vec![&limit, &report];
        if worn {
            how.insert(0, &replace);
        }
        t.push(tip(
            "5e0b7a41",
            if worn { "warn" } else { "info" },
            &tr!("电池"),
            &tr!("电池只剩出厂容量的 {n:.0}%", n),
            &tr!("现在充满是 {full:.1} Wh，出厂时是 {design:.1} Wh，续航也相应变短。锂电池会随充放电和时间老化，这是正常损耗，不是故障。", full, design),
            &how,
        ));
    }
    let win11 = h.os.build.split('.').next().and_then(|b| b.parse::<u32>().ok()).is_some_and(|b| b >= 22000);
    for d in &h.displays {
        if let Some(max) = crate::display::refresh_headroom(d) {
            let now = d.refresh.round() as u32;
            t.push(tip(
                "ae255a86",
                if d.internal { "info" } else { "warn" },
                &tr!("显示器"),
                &tr!("{monitor} 只开了 {now} Hz，它支持 {max} Hz", monitor = shown(d), now, max),
                &if d.internal {
                    tr!("刷新率越高，鼠标、滚动和游戏画面越流畅。笔记本有时为了省电故意设成低刷新率，插着电源时可以调高。")
                } else {
                    tr!("刷新率越高，鼠标、滚动和游戏画面越流畅。新接的显示器 Windows 常常只开 60 Hz，要自己调一次。")
                },
                &[&if win11 {
                    tr!("打开 设置 → 系统 → 屏幕 → 高级显示，在“选择刷新率”里选 {max} Hz", max)
                } else {
                    tr!("打开 设置 → 系统 → 显示 → 高级显示设置，在“刷新率”里选 {max} Hz", max)
                }],
            ));
        }
        if let Some(oc) = crate::display::osd_overclock(d) {
            let native = d.max_refresh;
            let mut how = vec![tr!("用显示器背面的摇杆打开它自己的菜单，在“游戏”（Gaming）一类的菜单里找“超频”（Overclocking），打开后选 {oc} Hz", oc)];
            if !d.displayport {
                how.push(tr!("超频档要用 DisplayPort 线连到显卡，HDMI 带不动"));
            }
            how.push(if win11 {
                tr!("然后打开 设置 → 系统 → 屏幕 → 高级显示，在“选择刷新率”里选 {oc} Hz", oc)
            } else {
                tr!("然后打开 设置 → 系统 → 显示 → 高级显示设置，在“刷新率”里选 {oc} Hz", oc)
            });
            // a global frame cap set for the native rate would hold games below the new one
            let cap = h.nv_power.map(|m| m.frame_cap).unwrap_or(0);
            let gsync = d.vrr.is_some_and(|v| v.possible);
            if d.vrr.is_some() && cap > 0 && cap + 3 < oc {
                let rec = oc - 3;
                how.push(if gsync {
                    tr!("NVIDIA 控制面板（管理 3D 设置 → 全局设置）里的“最大帧速率”现在是 {cap} FPS，游戏帧率最高只能到 {cap}：改成 {rec} 左右（比刷新率低 3，帧率始终在 G-SYNC 范围内）", cap, rec)
                } else {
                    tr!("NVIDIA 控制面板（管理 3D 设置 → 全局设置）里的“最大帧速率”现在是 {cap} FPS，游戏帧率最高只能到 {cap}：改成 {oc} 或者关掉", cap, oc)
                });
            }
            // DLSS dynamic frame generation aims for its own target, set in NVIDIA App
            let fg = h.nv_power.map(|m| m.fg_target).unwrap_or(0);
            if d.vrr.is_some() && fg > 0 && fg + 3 < oc {
                let rec = if gsync { oc - 3 } else { oc };
                how.push(tr!("NVIDIA App 里 DLSS 动态帧生成的目标帧率现在是 {fg} FPS，用帧生成的游戏也会停在 {fg}：一起改成 {rec}", fg, rec));
            }
            how.push(tr!("如果黑屏或画面闪烁，拔掉视频线再插上，在显示器菜单里把超频关掉或选低一档"));
            let how: Vec<&str> = how.iter().map(|s| s.as_str()).collect();
            t.push(tip(
                "383bc634",
                "info",
                &tr!("显示器"),
                &tr!("{monitor} 在它自己的菜单里打开超频后能到 {oc} Hz", monitor = shown(d), oc),
                &tr!("这台显示器的 {oc} Hz 是厂商支持的超频档，要先在显示器自己的菜单里打开，Windows 才会列出来。现在 Windows 最高只给到 {native} Hz，说明这个开关还没开。", oc, native),
                &how,
            ));
        }
        // AMD Software's per-display switch (adlx::FreeSync). ADLX calls a display supported only
        // while the display offers variable refresh, so "not supported" may just be the monitor's own
        // menu: that case gets no tip. Some VA panels flicker with it at low frame rates: info only.
        if d.freesync.is_some_and(|f| f.supported && !f.enabled) {
            t.push(tip(
                "db063235",
                "info",
                &tr!("显示器"),
                &tr!("{monitor} 支持 AMD FreeSync，但没有打开", monitor = shown(d)),
                &tr!("FreeSync（可变刷新率）让显示器的刷新率跟着游戏帧率走：帧率低于刷新率时也不撕裂、不卡顿，不用开垂直同步。显示器和显卡都支持，只是 AMD Software 里这台显示器的开关关着。"),
                &[
                    &tr!("打开 AMD Software：Adrenalin Edition，点右上角的齿轮（设置）→ 显示，把这台显示器的“AMD FreeSync”打开"),
                    &tr!("如果帧率低时画面闪烁（有些 VA 面板会这样），再关掉就好"),
                ],
            ));
        }
    }

    // ---- board / firmware
    let b = &h.board;
    // AMD's published security fixes this BIOS lacks (bios.rs: by AGESA version or BIOS date); the
    // plain age tip below is left out then, it would say the same less precisely
    let missing: Vec<crate::bios::Fix> = crate::bios::fixes(c, b).into_iter().filter(|f| f.state == "missing" && f.id.starts_with("AMD-")).collect();
    if !missing.is_empty() {
        let names = missing.iter().map(|f| format!("{} ({})", f.name, f.cve)).collect::<Vec<_>>().join(" / ");
        let level = if missing.iter().any(|f| f.severity == "high") { "warn" } else { "info" };
        let detail = tr!("AMD 公布的这些漏洞只有换上 AMD 修复版 AGESA 的 BIOS 才能修：{names}。利用它们要先有管理员权限，但能让恶意程序藏进主板固件，重装系统也清不掉。", names);
        let mut how = if b.laptop {
            // laptop makers often keep the AGESA in later BIOS versions (bios.rs: the G513QY's 335)
            vec![
                tr!("到{site}按整机型号找最新 BIOS。笔记本厂商的新 BIOS 不一定换了 AGESA，修复可能还不在里面：看更新说明再决定", site = maker_site(h)),
                tr!("刷 BIOS 时插着电源，不要合盖或关机；之前改过的 BIOS 设置会恢复默认"),
            ]
        } else {
            vec![tr!("到主板官网下载最新 BIOS，更新说明里一般写着 AGESA 版本"), tr!("刷 BIOS 时不要断电；之前改过的 BIOS 设置会恢复默认")]
        };
        how.push(tr!("“驱动更新”页的 BIOS 卡片列出了每一项和 AMD 的修复版本"));
        let how: Vec<&str> = how.iter().map(String::as_str).collect();
        t.push(tip("f741308e", level, &tr!("主板"), &tr!("BIOS 缺少 AMD 公布的安全修复"), &detail, &how));
    } else if let Some(y) = bios_year(&b.bios_date) {
        let now: i32 = chrono::Local::now().format("%Y").to_string().parse().unwrap_or(y);
        if now - y >= 2 {
            if b.laptop {
                t.push(tip(
                    "c4c05f1a",
                    "info",
                    &tr!("主板"),
                    &tr!("BIOS 是 {y} 年的", y),
                    &tr!("新 BIOS 通常会修复安全漏洞，改善稳定性、续航和散热控制。笔记本的 BIOS 更新也常通过 Windows 更新或厂商软件推送。"),
                    &[&tr!("到{site}按整机型号找最新 BIOS，看更新说明再决定", site = maker_site(h)), &tr!("刷 BIOS 时插着电源，不要合盖或关机；之前改过的 BIOS 设置会恢复默认")],
                ));
            } else {
                t.push(tip(
                    "c4c05f1a",
                    "info",
                    &tr!("主板"),
                    &tr!("BIOS 是 {y} 年的", y),
                    &tr!("新 BIOS 通常会修复安全漏洞、改善内存兼容性和稳定性。"),
                    &[&tr!("到主板官网找到同型号的最新 BIOS，看更新说明再决定"), &tr!("刷 BIOS 时不要断电；之前改过的 BIOS 设置会恢复默认")],
                ));
            }
        }
    }
    // booted the legacy way: Secure Boot needs a GPT system disk and UEFI boot first, otherwise
    // the PC no longer starts Windows once it is switched on
    let legacy = !b.firmware.is_empty() && b.firmware != "UEFI";
    // more CUDA cores than the model has: tools that open them up start before Windows, which Secure Boot stops
    let more_cores = h.gpus.iter().find_map(|g| Some((g, g.nv.as_ref()?.cores?.checked_sub(g.cores_std?).filter(|n| *n > 0)?)));
    let more_cores = more_cores.map(|(g, n)| tr!("另外，{name} 的 CUDA 核心比标准多 {n} 个，可能用工具解锁过。这类工具通常要关着安全启动才能用，打开以后可能就没法再解锁，开不开请你自己权衡。", name = g.name, n)).unwrap_or_default();
    let legacy_step = tr!("这台电脑现在是用传统 BIOS（Legacy / CSM）方式启动的，直接打开安全启动会进不了系统：先备份重要文件，用 Windows 自带的 MBR2GPT 把系统盘转成 GPT，再在 BIOS 里关掉 CSM、改成 UEFI 启动，然后才能开安全启动");
    if b.secure_boot_off && h.os.vanguard && win11 {
        // Riot: on Windows 11 Vanguard needs Secure Boot and TPM 2.0, else VAN 9003 / 9001
        // (support-valorant.riotgames.com, "Troubleshooting the VAN 9001, VAN 9003, or VAN 9090 Error on
        // Windows 11"); the 13900KS test PC has Vanguard installed with Secure Boot off
        t.push(tip(
            "c0355166",
            "warn",
            &tr!("主板"),
            &tr!("安全启动没开，《无畏契约》在 Windows 11 上进不了游戏"),
            &sentences(&[tr!("这台电脑装了 Riot Vanguard（《无畏契约》的反作弊）。在 Windows 11 上它要求打开安全启动（Secure Boot）和 TPM 2.0，没开时游戏会报 VAN 9003 错误。开了也能挡住一类启动阶段的恶意软件。"), more_cores]),
            &[
                &if legacy { legacy_step.clone() } else { tr!("BIOS 里找到 Secure Boot，把 OS Type 设为 Windows UEFI mode，密钥选默认（Install default keys）") },
                &tr!("改完重启，再打开游戏；还报 VAN 9003 的话，先把 BIOS 更新到最新：旧 BIOS 可能显示已开启，但通不过 Vanguard 的检查"),
            ],
        ));
    } else if b.secure_boot_off {
        t.push(tip(
            "f900174f",
            "info",
            &tr!("主板"),
            &tr!("安全启动（Secure Boot）没开"),
            &sentences(&[tr!("部分网游的反作弊（如《无畏契约》《战地 6》）要求开启，开了也能挡住一类启动阶段的恶意软件。"), more_cores]),
            &[&if legacy { legacy_step.clone() } else { tr!("BIOS 里找到 Secure Boot，把 OS Type 设为 Windows UEFI mode，密钥选默认（Install default keys）") }],
        ));
    }
    if b.tpm_missing {
        t.push(tip("10ba2040", "info", &tr!("主板"), &tr!("没有检测到 TPM"), &tr!("Windows 11 和一些反作弊需要 TPM 2.0，新平台的 CPU 都自带，只是 BIOS 里可能没开。"), &[&if is_intel(h) { tr!("BIOS 里打开 Intel PTT") } else { tr!("BIOS 里打开 AMD fTPM") }]));
    }

    // ---- optional: where there's usually more headroom
    if overclock {
        if b.laptop {
            // no multiplier, PBO, voltage or memory menus in laptop firmware; power and heat set the clocks
            t.push(tip(
                "20d34f6e",
                "oc",
                "CPU",
                &tr!("笔记本：性能模式比超频管用"),
                &tr!("笔记本的 BIOS 一般不开放倍频、电压和内存超频这类选项，CPU 和显卡能用多少功耗由厂商的性能模式和散热决定。插着电源用最高性能模式，频率最高；想安静、凉快就用静音模式。"),
                &[
                    &tr!("在{app}里切换性能模式；没有的话用 Windows 设置里的“电源模式”", app = maker_app(h)),
                    &tr!("CPU 降压只在厂商软件或 BIOS 自己提供这个选项时再调，每次降一小档，改完在平时用的软件和游戏里观察有没有死机"),
                ],
            ));
            t.push(tip(
                "456fe51a",
                "oc",
                "CPU",
                &tr!("笔记本：散热决定能跑多快"),
                &tr!("笔记本的 CPU 和显卡频率主要受温度限制。进风口被挡住、散热片积灰或导热硅脂老化以后，同样的性能模式下频率会明显下降。"),
                &[&tr!("用了两年以上、风扇声音变大或温度明显升高的话，清灰并更换导热硅脂；液态金属散热的机型交给售后处理")],
            ));
        } else if raptor_desktop(h) {
            t.push(tip(
                "16c24d2a",
                "oc",
                "CPU",
                &tr!("13/14 代酷睿：建议降压，不建议加压超频"),
                &tr!("这一代对高电压很敏感，加压超频会加速老化。更好的玩法是在保持频率的前提下降低电压：温度、功耗都会降，满载频率反而更稳。"),
                &[
                    &tr!("BIOS 里 AC LoadLine 从默认往下调（华硕：Lite Load / AC LL，一次降一档）"),
                    &tr!("或者 CPU Core Voltage 用 Adaptive + 负 Offset，每次 −10 mV"),
                    &tr!("每改一次跑 CPU 稳定性测试 30 分钟 + 内存测试，出错就回退一档"),
                ],
            ));
        } else if unlocked(h) && is_intel(h) {
            t.push(tip(
                "f0a4f91e",
                "oc",
                "CPU",
                &tr!("不锁倍频的 CPU：可以先调功耗墙再加倍频"),
                &tr!("大多数时候限制频率的是功耗墙和温度，不是倍频。"),
                &[&tr!("BIOS 里把长时功耗（PL1）调到和短时（PL2）一样，前提是散热压得住"), &tr!("再每次 +1 倍频（+100 MHz），跑稳定性测试，温度别超过 90 °C")],
            ));
        } else if let (true, Some(curve)) = (unlocked(h), pbo(h.cpu.family, h.cpu.model)) {
            t.push(if !curve {
                tip(
                    "b1f7a3c8",
                    "oc",
                    "CPU",
                    &tr!("锐龙：用 PBO（Precision Boost Overdrive）"),
                    &tr!("AMD 的自动超频按温度和电流余量提频。放宽功耗和电流限制后，多核负载能跑更高频率，前提是散热压得住。"),
                    &[&tr!("BIOS 里 Precision Boost Overdrive 选 Enabled 或 Advanced，功耗限制（PPT / TDC / EDC）选主板的预设"), &tr!("跑本软件的 CPU 稳定性测试 30 分钟以上，看温度和频率")],
                )
            } else { tip(
                "e632d203",
                "oc",
                "CPU",
                &tr!("锐龙：用 PBO + 曲线优化（Curve Optimizer）"),
                &tr!("AMD 的自动超频按温度和电流余量提频。给每个核心一个负的曲线偏移，等于降压，同样的温度下能跑更高频率。"),
                &[&tr!("BIOS 里 Precision Boost Overdrive 选 Advanced，Curve Optimizer 选 All Cores Negative，先从 10 开始"), &tr!("跑本软件的 CPU 稳定性测试 30 分钟以上，再长期观察是否闲置时死机（降压过头的典型症状）")],
            ) });
        }
        if let Some(m0) = m.modules.first().filter(|_| tunable(h)) {
            let (rs, rcl, _) = rated_set(&m.modules).unwrap_or_default();
            let n = m.modules.len();
            let gear1 = if is_intel(h) { tr!("Intel 12–14 代的 DDR4 在 Gear 1（内存控制器和内存同频）下一般能到 3600–4000") } else { tr!("AMD 的 DDR4 平台要让 Infinity Fabric 频率（FCLK）等于内存频率的一半，一般上限 3600–3800") };
            match m0.kind.as_str() {
                "DDR4" => t.push(tip(
                    "adabec79",
                    "oc",
                    &tr!("内存"),
                    &tr!("DDR4 {rs}{cl}：先收紧时序，再试加频", rs, cl = rcl.map(|c| format!(" CL{c}")).unwrap_or_default()),
                    &if n >= 4 {
                        tr!("{gear1}。到了这个范围，收紧次时序（特别是 tRFC）比继续加频率收益更大。插了 4 根，难度会更高一些。{chip}", gear1, chip = chip_text(h))
                    } else {
                        tr!("{gear1}。到了这个范围，收紧次时序（特别是 tRFC）比继续加频率收益更大。{chip}", gear1, chip = chip_text(h))
                    },
                    &[
                        &tr!("在 XMP 的基础上每次 +100 MT/s（不超过 {max}），时序先不动", max = if is_intel(h) { 4000 } else { 3800 }),
                        &tr!("电压（DRAM Voltage）DDR4 日常不要超过 1.45 V"),
                        &tr!("每次修改都用本软件的内存稳定性测试跑满 1 轮以上，0 错误才算稳"),
                    ],
                )),
                // four modules on AM5 run above AMD's speed as it is: no advice to go up from there
                "DDR5" if am5_four(h).is_none() => {
                    // already above the rating: don't suggest another +200 as if it ran at stock
                    let apu = c.name.to_uppercase().contains("RADEON");
                    let sweet = !is_intel(h) && mem_over.is_some_and(|(cfg, _)| cfg >= 6000);
                    // a faster kit set to the Ryzen sweet spot (9950X: DDR5-7200 at 6200): +200 would leave it
                    let now = m.modules.iter().map(|x| x.configured).filter(|x| *x > 0).min().unwrap_or(0);
                    let held_sweet = !is_intel(h) && mem_over.is_none() && (6000..=6400).contains(&now) && rs > now + 100;
                    // 9800X3D / X870E Taichi OCF (2026-12-21): a DDR5-8000 kit at its EXPO 8000, UCLK 2000 MHz =
                    // half of MEMCLK 4000, was told "frequency and timings both have room", "+200 MT/s" and that
                    // above 6400 2:1 makes latency worse, as if it ran at stock below the sweet spot. That is the
                    // high-speed way on Ryzen: 8000 in 2:1 is about as quick as 6000–6400 in 1:1, with more
                    // bandwidth, and more speed is hard to get and worth little.
                    let clocks = h.ring0.smu.as_ref().and_then(|s| s.now.uclk.zip(s.now.mclk));
                    let two_one = !is_intel(h)
                        && !apu
                        && now > 6400
                        && match clocks {
                            Some((u, m)) => u + 1.0 < m,
                            None => now >= 7000,
                        };
                    let first = match mem_over {
                        Some((cfg, _)) if two_one => tr!("先用内存稳定性测试确认现在的 {cfg} MT/s 稳定；频率已经很高，想再提升优先收紧 tRFC 等时序", cfg),
                        Some((cfg, _)) if sweet => tr!("先用内存稳定性测试确认现在的 {cfg} MT/s 稳定；已经在甜点范围，想再提升优先收紧 tRFC 等时序", cfg),
                        Some((cfg, _)) => tr!("先用内存稳定性测试确认现在的 {cfg} MT/s 稳定，再每次 +200 MT/s 或把 tRFC 往下收", cfg),
                        None if two_one => tr!("先用内存稳定性测试确认现在的 {cfg} MT/s 稳定；频率已经很高，想再提升优先收紧 tRFC 等时序", cfg = now),
                        None if held_sweet => tr!("先用内存稳定性测试确认现在的 {cfg} MT/s 稳定；已经在甜点范围，想再提升优先收紧 tRFC 等时序", cfg = now),
                        None => tr!("先确认 XMP / EXPO 稳定，再每次 +200 MT/s 或把 tRFC 往下收"),
                    };
                    // the kit's own profile may ask for more than 1.40 V (DDR5-8000 kits at 1.45 V): telling
                    // its owner to stay below 1.40 would mean not using the profile
                    let profile_volts = h.ring0.spd.iter().flat_map(|s| s.profiles.iter()).filter_map(|p| p.voltage).fold(0.0_f64, f64::max);
                    let volts = if profile_volts > 1.40 + 0.001 {
                        tr!("DDR5 的 VDD / VDDQ 日常别超过内存条 XMP / EXPO 配置里的 {v:.2} V，并注意内存温度（50 °C 以上容易出错）", v = profile_volts)
                    } else {
                        tr!("DDR5 的 VDD / VDDQ 日常不要超过 1.40 V，并注意内存温度（50 °C 以上容易出错）")
                    };
                    t.push(tip(
                        "c90caf9a",
                        "oc",
                        &tr!("内存"),
                        &match mem_over {
                            Some((cfg, _)) if sweet || two_one => tr!("DDR5 已经超频到 {cfg} MT/s（标称 {rs}）：再往上主要靠收时序", cfg, rs),
                            Some((cfg, _)) => tr!("DDR5 已经超频到 {cfg} MT/s（标称 {rs}）", cfg, rs),
                            None if two_one => tr!("DDR5 跑在 {cfg} MT/s（2:1 模式）：再往上主要靠收时序", cfg = now),
                            None if held_sweet => tr!("DDR5 跑在甜点速度 {cfg} MT/s（标称 {rs}）：再往上主要靠收时序", cfg = now, rs),
                            None => tr!("DDR5 {rs}{cl}：频率和时序都还有空间", rs, cl = rcl.map(|c| format!(" CL{c}")).unwrap_or_default()),
                        },
                        &if is_intel(h) {
                            if n >= 4 { tr!("Intel 平台 2 根 DDR5 多数能到 6400–7200（取决于主板是 2 槽还是 4 槽、CPU 内存控制器体质）。4 根的话一般 5600 左右就是极限。") } else { tr!("Intel 平台 2 根 DDR5 多数能到 6400–7200（取决于主板是 2 槽还是 4 槽、CPU 内存控制器体质）。") }
                        } else if apu {
                            tr!("带核显的锐龙（如 8000G 系列）甜点同样是 6000–6400，同时保证 UCLK = MEMCLK（1:1）。超过 6400 后通常要切到 2:1 模式，延迟反而变高。核显性能和内存带宽关系很大。")
                        } else if two_one {
                            let now_clocks = match clocks {
                                Some((u, m)) => tr!("现在 UCLK {uclk} MHz，MEMCLK {mclk} MHz。", uclk = u.round(), mclk = m.round()),
                                None => String::new(),
                            };
                            format!(
                                "{}{}",
                                now_clocks,
                                tr!("锐龙 7000 / 9000 的内存控制器（UCLK）超过 6400 MT/s 左右就跟不上内存，要用 2:1。{cfg} MT/s 的 2:1 和 6000–6400 的 1:1 延迟差不多、带宽更高；再往上加频率收益很小，也更难稳定。FCLK 在 2:1 时不用跟 UCLK 对齐，2000–2133 就好。", cfg = now)
                            )
                        } else {
                            tr!("AMD 锐龙 7000/9000 的甜点是 6000–6400，同时保证 UCLK = MEMCLK（1:1）；FCLK 可以设 2000–2133。超过 6400 后通常要切到 2:1 模式，延迟反而变高。")
                        },
                        &[&first, &volts, &tr!("每次修改都用本软件的内存稳定性测试跑满 1 轮以上")],
                    ));
                }
                _ => {}
            }
            // tRFC: the secondary timing with the biggest payoff
            if let Some(ch) = live.and_then(|l| l.channels.first()) {
                if let (Some(rfc), Some(ns)) = (ch.t.rfc, ch.t.rfc_ns) {
                    let floor = if m0.kind == "DDR5" { 295.0 } else { 260.0 };
                    if ns > floor + 20.0 {
                        t.push(tip(
                            "5909e1d6",
                            "oc",
                            &tr!("内存"),
                            &tr!("tRFC 现在是 {rfc}（{ns:.0} ns），还能收", rfc, ns),
                            &tr!("tRFC 是内存刷新时整条内存“停工”的时间，缩短它对游戏最低帧有明显帮助。主板自动值通常很保守。{hint}", hint = if m0.kind == "DDR5" { tr!("DDR5 海力士 A/M-die 多数能到 160–200 ns，其他颗粒 250–300 ns。") } else { tr!("DDR4 三星 B-die 多数能到 160–180 ns，海力士/美光颗粒一般 260–300 ns。") }),
                            &[&tr!("BIOS 内存时序里找到 tRFC（华硕：DRAM REF Cycle Time），每次减 20–30 个周期"), &tr!("每次修改都跑内存稳定性测试，出错就退回上一档")],
                        ));
                    }
                }
            }
        }
    }
    if overclock && crashes > 0 {
        t.retain(|x| x.level != "oc");
        t.push(tip(
            "c63ae863",
            "oc",
            &tr!("超频"),
            &tr!("先查清意外重启，再考虑超频"),
            &tr!("最近 30 天有 {crashes} 次意外重启。系统不稳定时继续超频或降压，只会让问题更难查。", crashes),
            &[&tr!("按上面“意外重启”那条排查"), &tr!("30 天内不再意外重启后，这里的超频建议会重新出现")],
        ));
    } else if overclock && unstable {
        t.retain(|x| x.level != "oc");
        t.push(tip(
            "b26a08dd",
            "oc",
            &tr!("超频"),
            &tr!("先查清硬件错误，再考虑超频"),
            &tr!("最近 {d} 天 Windows 记录了处理器或内存的硬件错误。系统不稳定时继续超频或降压，只会让问题更难查。", d = he.days),
            &[&tr!("按上面“稳定性”的建议排查"), &tr!("30 天内没有新的硬件错误后，这里的超频建议会重新出现")],
        ));
    }
    // the known-defect list: one warning per entry that this PC is affected by (info for a mild
    // one; the Raptor Lake microcode entry has its own tips above)
    for k in h.known.iter().filter(|k| k.state == "bad" && !k.own_tip) {
        let detail = sentences(&[tr!("本机：{device}。", device = k.device), k.detail.clone(), tr!("来源：{source}（详见“硬件信息”页的已知问题核对）", source = k.source)]);
        t.push(Tip { id: k.id.clone(), renew: String::new(), level: if k.mild { "info" } else { "warn" }.into(), area: k.area.clone(), title: k.title.clone(), detail, how: k.how.clone() });
    }
    t
}

/// What the SPD says about the memory chips, for the overclock tips.
fn chip_text(h: &HwInfo) -> String {
    let r = &h.ring0;
    if let Some(x) = r.spd.iter().find(|x| !x.chip_guess.is_empty()) {
        return tr!("从 SPD 推测颗粒：{chip}。", chip = x.chip_guess);
    }
    if let Some(x) = r.spd.iter().find(|x| !x.dram_maker.is_empty() && !x.die_rev.is_empty()) {
        return tr!("SPD 写的颗粒是 {maker} {rev}-die（{die}），能超多少还要看具体这批颗粒，只能逐步试。", maker = x.dram_maker, rev = x.die_rev, die = x.die);
    }
    if let Some(x) = r.spd.iter().find(|x| !x.dram_maker.is_empty()) {
        return tr!("SPD 显示颗粒厂是 {maker}（{die}），具体型号读不出来，能超多少只能逐步试。", maker = x.dram_maker, die = x.die);
    }
    if r.state == "ready" {
        tr!("能超多少取决于内存颗粒，这几根内存的 SPD 里没有颗粒信息，只能逐步试。")
    } else {
        tr!("能超多少取决于内存颗粒：到「设置」里装上 PawnIO 驱动后，可以直接读出颗粒和实时时序。")
    }
}

/// Desktop APUs whose processor gives the graphics slot fewer than 16 lanes: (lanes, AM5).
/// Ryzen 8000G Phoenix 1 (8700G, 8600G) x8, Phoenix 2 (8500G, 8300G) x4, Raven Ridge (2400G, 2200G)
/// x8; the GE models are the same chips. The 8700F and 8400F are Phoenix 1 with its graphics switched
/// off, so they have the same x8 (AMD: 16 usable lanes, codename Phoenix). The Ryzen AI 450G and 440G
/// have 12 usable lanes in all (amd.com, 2026-12-23), so x8 for the slot. Not the 435G: 10 usable, and
/// how many of them are the slot's isn't written there. Not the 3400G: boards differ (x8 or x16).
fn apu_gpu_lanes(cpu: &crate::hw::Cpu) -> Option<(u32, bool)> {
    if cpu.vendor != "AuthenticAMD" {
        return None;
    }
    let name = cpu.name.to_ascii_uppercase();
    let ai = name.contains("RYZEN AI");
    name.split(|c: char| !c.is_ascii_alphanumeric()).find_map(|w| {
        if matches!(w, "8700F" | "8400F") {
            return Some((8, true));
        }
        match w.strip_suffix("GE").or_else(|| w.strip_suffix('G'))? {
            "8700" | "8600" => Some((8, true)),
            "8500" | "8300" => Some((4, true)),
            "450" | "440" if ai => Some((8, true)),
            "2400" | "2200" => Some((8, false)),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    /// A 3600 pair and a 3200 pair, XMP on, all at 3200: nothing to switch on, whichever is first.
    #[test]
    fn a_mixed_kit_runs_at_its_slowest_stick() {
        let m = |part: &str, speed| crate::hw::Module { kind: "DDR4".into(), part: part.into(), speed, configured: 3200, ..Default::default() };
        for speed in [2133, 3200] {
            let (fast, slow) = (m("F4-3600C16-8GVK", speed), m("F4-3200C16-8GVK", speed));
            for mods in [[fast.clone(), slow.clone()], [slow, fast]] {
                assert_eq!(super::rated_set(&mods), Some((3200, Some(16), true)));
                let mut h = crate::hw::HwInfo::default();
                h.cpu.vendor = "AuthenticAMD".into();
                h.cpu.name = "AMD Ryzen 7 5700X 8-Core Processor".into();
                h.memory.modules = mods.to_vec();
                let t = super::tips(&h, false);
                assert!(!t.iter().any(|x| ["3c72adcd", "6b0f2a94", "f03bcdf5"].contains(&x.id.as_str())), "{t:?}");
                assert!(t.iter().any(|x| x.id == "38d88195"), "{t:?}");
            }
        }
        let p = |speed, cl| crate::spd::Profile { speed, cl, ..Default::default() };
        let spd = |profiles: Vec<crate::spd::Profile>, jedec| crate::spd::Spd { profiles, jedec: Some(p(jedec, 19)), ..Default::default() };
        let mut h = crate::hw::HwInfo::default();
        h.ring0.spd = vec![spd(vec![p(3600, 16), p(3200, 16)], 2133), spd(vec![p(3000, 16), p(3200, 16)], 2133)];
        assert_eq!(super::spd_rating(&h).map(|p| p.speed), Some(3200));
        // equal speeds: the looser timings, whichever stick is first
        for v in [[16, 18], [18, 16]] {
            h.ring0.spd = v.iter().map(|cl| spd(vec![p(3600, *cl)], 2133)).collect();
            assert_eq!(super::spd_rating(&h).map(|p| p.cl), Some(18));
        }
        // the same with equal CL
        for v in [[16, 19], [19, 16]] {
            h.ring0.spd = v.iter().map(|rcd| spd(vec![crate::spd::Profile { rcd: *rcd, rp: *rcd, ..p(3600, 16) }], 2133)).collect();
            assert_eq!(super::spd_rating(&h).map(|p| p.rcd), Some(19));
        }
        // a stick without a profile, or one that wasn't read: no rating from the SPDs
        h.ring0.spd = vec![spd(vec![p(3600, 16)], 2133), spd(vec![], 2666)];
        assert!(super::spd_rating(&h).is_none());
        h.ring0.spd = vec![spd(vec![p(3600, 16)], 2133)];
        h.memory.modules = vec![m("", 2133), m("", 2133)];
        assert!(super::spd_rating(&h).is_none());
    }

    /// A plain DDR4-2666 stick beside a 3600 XMP one, both at 2666: XMP is not "off", in either order.
    #[test]
    fn a_plain_stick_beside_an_xmp_one() {
        let m = |part: &str, speed| crate::hw::Module { kind: "DDR4".into(), part: part.into(), speed, configured: 2666, ..Default::default() };
        let (plain, xmp) = (m("M378A1K43CB2-CTD", 2666), m("F4-3600C16-8GVK", 3600));
        let p = |speed, cl| crate::spd::Profile { speed, cl, ..Default::default() };
        for mods in [[plain.clone(), xmp.clone()], [xmp, plain]] {
            let mut h = crate::hw::HwInfo::default();
            h.cpu.vendor = "GenuineIntel".into();
            h.cpu.name = "12th Gen Intel(R) Core(TM) i5-12400F".into();
            h.memory.modules = mods.to_vec();
            for spds in [false, true] {
                if spds {
                    h.ring0.spd = mods.iter().map(|x| crate::spd::Spd { profiles: if x.part.starts_with("F4") { vec![p(3600, 16)] } else { vec![] }, jedec: Some(p(if x.part.starts_with("F4") { 2133 } else { 2666 }, 19)), ..Default::default() }).collect();
                }
                let t = super::tips(&h, false);
                assert!(!t.iter().any(|x| ["3c72adcd", "6b0f2a94", "f03bcdf5"].contains(&x.id.as_str())), "{t:?}");
            }
        }
    }

    /// A DDR4-3600 kit with XMP on, one stick's profiles unread (the bus was busy): it runs at its
    /// rating, not above it. With XMP off that is still said.
    #[test]
    fn a_half_read_spd_does_not_change_the_rating() {
        let p = |speed, cl| crate::spd::Profile { speed, cl, ..Default::default() };
        for (configured, off) in [(3600, false), (2133, true)] {
            let mut h = crate::hw::HwInfo::default();
            h.cpu.vendor = "GenuineIntel".into();
            h.cpu.name = "12th Gen Intel(R) Core(TM) i5-12400F".into();
            h.memory.modules = vec![crate::hw::Module { kind: "DDR4".into(), part: "F4-3600C16-8GVK".into(), speed: 2133, configured, ..Default::default() }; 2];
            h.ring0.spd = [vec![p(3600, 16)], vec![]].map(|profiles| crate::spd::Spd { profiles, jedec: Some(p(2133, 15)), ..Default::default() }).to_vec();
            let t = super::tips(&h, false);
            assert!(!t.iter().any(|x| x.id == "f03bcdf5"), "{t:?}");
            assert_eq!(t.iter().any(|x| x.id == "3c72adcd"), off, "{t:?}");
        }
    }

    #[test]
    fn curve_optimizer_only_where_the_cpu_has_it() {
        let ids = |family, model| {
            let mut h = crate::hw::HwInfo::default();
            h.cpu.vendor = "AuthenticAMD".into();
            h.cpu.name = "AMD Ryzen 5 6-Core Processor".into();
            (h.cpu.family, h.cpu.model) = (family, model);
            super::tips(&h, true).into_iter().map(|t| t.id).filter(|i| i == "e632d203" || i == "b1f7a3c8").collect::<Vec<_>>()
        };
        assert_eq!(ids(0x17, 0x08), Vec::<String>::new()); // Ryzen 5 2600
        assert_eq!(ids(0x17, 0x71), ["b1f7a3c8"]); // Ryzen 5 3600
        assert_eq!(ids(0x19, 0x21), ["e632d203"]); // Ryzen 5 5600X
        assert_eq!(ids(0x1A, 0x44), ["e632d203"]); // Ryzen 7 9700X
    }

    use super::decode_part;

    fn intel(model: u32, name: &str, microcode: &str) -> crate::hw::HwInfo {
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "GenuineIntel".into();
        h.cpu.family = 6;
        h.cpu.model = model;
        h.cpu.name = name.into();
        h.cpu.microcode = microcode.into();
        h
    }

    #[test]
    fn turbo_above_intel_spec() {
        use crate::msr::PowerInfo;
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "4c6fcb3c");
        // the 13900KS test PC, not elevated: clock.rs measured the E-cores at 4590 MHz (spec 4.3 GHz)
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.cpu.p_max_mhz = 5390;
        h.cpu.e_max_mhz = 4590;
        let t = find(&h).expect("measured above spec");
        assert!(t.level == "warn" && t.detail.contains("能效核最高跑到 4590 MHz") && t.detail.contains("4300 MHz") && !t.detail.contains("5390") && t.detail.contains("缩缸"), "{t:?}");
        // the read at start ran beside the start-up scans (E-cores at the all-core 4.3 GHz), the
        // live monitor or a rescan saw 4.6 GHz since: the session's peak decides
        h.cpu.e_max_mhz = 4300;
        h.cpu.e_peak_mhz = 4590;
        assert!(find(&h).expect("peak above spec").detail.contains("能效核最高跑到 4590 MHz"));
        h.cpu.e_peak_mhz = 4300;
        assert!(find(&h).is_none(), "never seen above the all-core clock");
        h.cpu.e_max_mhz = 4590;
        // elevated: the BIOS's ratio limits (MSR 0x1AD / 0x650 on 2026-12-17) win over the measurement
        h.ring0.power = Some(PowerInfo { turbo_ratios: vec![61, 61, 61, 59, 59, 58, 58, 58], e_turbo_ratios: vec![46, 46, 46, 45, 43, 43, 43, 43], ..Default::default() });
        let t = find(&h).expect("BIOS ratios above spec");
        assert!(t.detail.contains("6.1 GHz") && t.detail.contains("4.6 GHz") && t.detail.contains("6.0 GHz") && t.detail.contains("4.3 GHz"), "{t:?}");
        h.ring0.power = Some(PowerInfo { turbo_ratios: vec![60, 60, 56, 56, 56, 56, 56, 56], e_turbo_ratios: vec![43; 8], ..Default::default() });
        assert!(find(&h).is_none(), "stock ratios");
        // the crash tip no longer blames a damaged chip alone when it is overclocked
        h.os.unexpected = 3;
        let crash = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "6c58effb").expect("crash tip").detail;
        assert!(!crash(&h).contains("超频不稳定"));
        h.ring0.power = None;
        assert!(crash(&h).contains("超频不稳定"));
        // within one bin of the spec, a locked chip, 14th-gen names
        h.cpu.e_max_mhz = 4320;
        assert!(find(&h).is_none());
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900", "0x12F");
        h.cpu.e_max_mhz = 4600;
        assert!(find(&h).is_none());
        assert_eq!(super::raptor_k_spec("Intel(R) Core(TM) i7-14700KF"), Some((5600, 4300)));
        assert_eq!(super::raptor_k_spec("13th Gen Intel(R) Core(TM) i9-13900K"), Some((5800, 4300)));
    }

    #[test]
    fn pcie_replays_without_whea() {
        // a PCIe 5.0 card straight in an "auto" slot, many resends, nothing in Windows' error log
        let mut h = crate::hw::HwInfo::default();
        let nv = crate::nvml::NvGpu { bus: Some(1), pcie_max: "PCIe 5.0 x16".into(), pcie_replays: Some(250), ..Default::default() };
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5080".into(), nv: Some(nv), ..Default::default() }];
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "e4b2569f");
        let r = find(&h).expect("replay tip");
        assert!(r.level == "info" && r.how.len() == 3 && r.how[1].contains("改成 Gen 4") && !r.detail.contains("已经限制"), "{r:?}");
        // a PCIe 4.0 card: no Gen 4 advice; a few resends: nothing
        h.gpus[0].nv.as_mut().unwrap().pcie_max = "PCIe 4.0 x16".into();
        assert_eq!(find(&h).expect("replay tip").how.len(), 2);
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(12);
        assert!(find(&h).is_none());
    }

    #[test]
    fn unlimited_shader_cache() {
        // the 13900KS test PC: unlimited, 28.5 GB, 27.5 GB not used for 30 days
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        let gb = |x: f64| (x * 1073741824.0) as u64;
        h.nv_power = Some(crate::nvapi::PowerMode { value: 5, shader_cache_unlimited: true, shader_cache_bytes: gb(28.5), shader_cache_stale: gb(27.5), ..Default::default() });
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "fe8fb8bf");
        let c = find(&h).expect("shader cache tip");
        assert!(c.title.contains("28.50 GB") && c.detail.contains("其中 27.50 GB") && c.detail.contains(r"%LOCALAPPDATA%\NVIDIA\DXCache") && c.how.len() == 2, "{c:?}");
        // small, or with a size limit: nothing to say
        h.nv_power.as_mut().unwrap().shader_cache_bytes = gb(4.0);
        assert!(find(&h).is_none());
        h.nv_power.as_mut().unwrap().shader_cache_bytes = gb(28.5);
        h.nv_power.as_mut().unwrap().shader_cache_unlimited = false;
        assert!(find(&h).is_none());
    }

    #[test]
    fn fan_left_in_manual_mode() {
        // the 13900KS test PC: MSI Afterburner's fan curve, Afterburner crashed, fans stuck at 49 %
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        let nv = crate::nvml::NvGpu { name: "NVIDIA GeForce RTX 5070".into(), fan_manual: Some(49), ..Default::default() };
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), nv: Some(nv), ..Default::default() }];
        let fan = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "6095a156");
        let f = fan(&h).expect("fan tip");
        assert!(f.level == "warn" && f.title.contains("49%") && f.detail.contains("RTX 5070") && f.how[0].contains("你用来调显卡风扇的软件"), "{f:?}");
        h.gpu_tuners = vec!["MSI Afterburner".into()];
        assert!(fan(&h).unwrap().how[0].contains("重新打开 MSI Afterburner"));
        // one crash: said, but reopening it is still the first step
        h.os.fan_tool_crashes = vec![crate::hw::ToolCrash { name: "MSI Afterburner".into(), count: 1, last: "2026-12-16 00:03".into() }];
        let f = fan(&h).unwrap();
        assert!(f.detail.contains("崩溃了 1 次，最近一次在 2026-12-16 00:03") && f.how[0].contains("重新打开 MSI Afterburner"), "{f:?}");
        // that PC: 6 crashes in 30 days, so let the card control its fans
        h.os.fan_tool_crashes[0].count = 6;
        let f = fan(&h).unwrap();
        assert!(f.detail.contains("崩溃了 6 次") && f.how[0].contains("经常崩溃") && f.how[0].contains("Enable user defined software automatic fan control"), "{f:?}");
        h.os.fan_tool_crashes[0].name = "FanControl".into();
        assert!(fan(&h).unwrap().how[0].starts_with("FanControl 经常崩溃"));
        h.os.fan_tool_crashes.clear();
        // the program that drives the fans is running: manual mode is its doing
        h.fan_tool = Some("MSI Afterburner".into());
        assert!(fan(&h).is_none());
        // the card's own control
        h.fan_tool = None;
        h.gpus[0].nv.as_mut().unwrap().fan_manual = None;
        assert!(fan(&h).is_none());
    }

    #[test]
    fn fan_tools_by_exe_name() {
        assert!(crate::startup::gpu_fan_tool("msiafterburner") && crate::startup::gpu_fan_tool("gputweakiii") && crate::startup::gpu_fan_tool("fancontrol"));
        // ASUS's board fan service, Armoury Crate and iCUE don't drive NVIDIA cards' fans
        assert!(!crate::startup::gpu_fan_tool("asusfancontrolservice") && !crate::startup::gpu_fan_tool("armourycrate") && !crate::startup::gpu_fan_tool("icue"));
    }

    #[test]
    fn a_held_power_button_is_no_power_cut() {
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        (h.os.held_off, h.os.held_off_last) = (3, "2026-12-13 06:24".into());
        let t = super::tips(&h, false);
        assert!(!t.iter().any(|x| x.id == "a795e380"), "not an unexpected restart");
        let x = t.iter().find(|x| x.id == "5e90c7b2").unwrap();
        assert!(x.level == "info" && x.detail.contains("2026-12-13 06:24") && x.renew == "2026-12-13 06:24", "{x:?}");
    }

    #[test]
    fn two_sticks_on_one_channel() {
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        let m = crate::hw::Module { size: 16 << 30, ..Default::default() };
        h.memory.modules = vec![m.clone(), m];
        let has = |h: &crate::hw::HwInfo| super::tips(h, false).iter().any(|x| x.id == "d1f6a083" && x.level == "warn");
        for (c, want) in [(Some(1), true), (Some(2), false), (None, false)] {
            h.memory.channel_count = c;
            assert_eq!(has(&h), want, "{c:?}");
        }
        // Intel N-series: one channel by design
        h.memory.channel_count = Some(1);
        h.cpu.name = "Intel(R) N100".into();
        assert!(!has(&h));
    }

    #[test]
    fn restarts_without_a_blue_screen_and_a_raised_power_budget() {
        // the 13900KS test PC: 9 restarts, 1 with a blue screen; RTX 5070 at 300 W (default 250 W)
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        (h.os.unexpected, h.os.unexpected_bsod) = (9, 1);
        let nv = crate::nvml::NvGpu { power_limit: Some(300.0), power_default: Some(250.0), ..Default::default() };
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), nv: Some(nv), ..Default::default() }];
        let crash = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "a795e380").expect("crash tip");
        let c = crash(&h);
        assert!(c.detail.contains("从出厂的 250 W 调到了 300 W") && !c.detail.contains("CPU 功耗没有上限"), "{c:?}");
        assert!(c.how[1].contains("恢复成出厂的 250 W") && c.how[1].contains("比如 MSI Afterburner") && c.how[1].contains("拖回 100%") && c.how.len() == 4, "{c:?}");
        assert!(!c.detail.contains("显存也超频"), "{c:?}");
        // its memory at 14201 MHz against the 14001 MHz maximum
        h.gpus[0].nv.as_mut().unwrap().mem_oc = Some(200);
        assert!(crash(&h).detail.contains("显卡的显存也超频了：比出厂最高频率高 200 MHz。"));
        // the tuning program that starts with Windows on that PC is named
        h.gpu_tuners = vec!["MSI Afterburner".into()];
        let c = crash(&h);
        assert!(c.how[1].contains("别指望“重置”按钮") && c.how[1].contains("自动启动 MSI Afterburner") && c.how[1].contains("开机启动"), "{c:?}");
        // elevated: PL1 = PL2 = 4095 W as read through PawnIO
        h.ring0.power = Some(crate::msr::PowerInfo { pl1: Some(4095.0), pl1_on: true, pl2: Some(4095.0), pl2_on: true, ..Default::default() });
        assert!(crash(&h).detail.contains("CPU 功耗没有上限，显卡功耗墙也从出厂的 250 W"));
        // every restart with a blue screen: a driver or software crash, not a power cut
        h.os.unexpected_bsod = 9;
        assert!(!crash(&h).detail.contains("像断电一样"));
        // its one real blue screen: 0x50 fetching an address one bit away from the instruction
        h.os.unexpected_bsod = 1;
        let b = crate::hw::Bsod { time: "2026-12-15 04:41".into(), code: 0x50, name: "0x50 PAGE_FAULT_IN_NONPAGED_AREA".into(), bit_flip: true, ..Default::default() };
        h.os.bsods = vec![b.clone()];
        let c = crash(&h);
        assert!(c.detail.contains("蓝屏代码：0x50 PAGE_FAULT_IN_NONPAGED_AREA。") && c.detail.contains("2026-12-15 04:41 那次蓝屏") && c.detail.contains("翻转了一位"), "{c:?}");
        assert!(!c.detail.contains("个别驱动出错"), "{c:?}");
        // two of the same code, one of them not a flip: counted, and a driver stays a suspect
        h.os.unexpected_bsod = 2;
        h.os.bsods.push(crate::hw::Bsod { bit_flip: false, ..b });
        let c = crash(&h);
        assert!(c.detail.contains("0x50 PAGE_FAULT_IN_NONPAGED_AREA（2 次）") && c.detail.contains("个别驱动出错"), "{c:?}");
    }

    #[test]
    fn dotnet_runtime_crashes() {
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "3480f51f");
        // one program crashing in the runtime: that program's problem
        (h.os.runtime_crashes, h.os.runtime_apps, h.os.runtime_last) = (5, vec!["powershell.exe".into()], "2026-12-16 11:50".into());
        assert!(find(&h).is_none());
        // the 13900KS test PC: 25 crashes in four programs, plus its unexpected restarts
        h.os.runtime_crashes = 25;
        h.os.runtime_apps = ["mscorsvw.exe", "powershell.exe", "Get-AppxVersion.exe", "wa_3rd_party_host_32.exe", "DSAUpdateService.exe"].map(String::from).to_vec();
        let t = find(&h).expect("tip");
        assert!(t.title.contains("25") && t.detail.contains("5 个不同的程序") && t.detail.contains("wa_3rd_party_host_32.exe 等") && !t.detail.contains("DSAUpdateService"), "{t:?}");
        assert!(t.how[0].contains("「系统修复」") && t.how[1].contains("CPU 稳定性测试"), "{t:?}");
        h.os.unexpected = 9;
        assert!(find(&h).unwrap().how[1].contains("意外重启"));
        assert_eq!(find(&h).unwrap().renew, "2026-12-16 11:50");
    }

    #[test]
    fn xmp_above_the_processors_memory_spec() {
        // the 13900KS test PC: 4 × 8 GB DDR4-3600 XMP (Intel: up to DDR4 3200), 9 unexpected restarts
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.board.maker = "ASUSTeK COMPUTER INC.".into();
        let m = crate::hw::Module { kind: "DDR4".into(), speed: 3600, configured: 3600, ..Default::default() };
        h.memory.modules = vec![m.clone(), m.clone(), m.clone(), m];
        let by = |h: &crate::hw::HwInfo, id: &str| super::tips(h, false).into_iter().find(|x| x.id == id);
        assert!(by(&h, "38d88195").is_some() && by(&h, "c89bbbf3").is_none(), "stable: XMP is just working");
        h.os.unexpected = 9;
        let x = by(&h, "c89bbbf3").expect("xmp tip");
        assert!(x.level == "warn" && x.title.contains("3200") && x.detail.contains("插满 4 条") && x.how[0].contains("Ai Overclock Tuner"), "{x:?}");
        assert!(by(&h, "38d88195").is_none());
        let crash = by(&h, "a795e380").expect("crash tip");
        assert!(crash.how[0].contains("关掉 XMP") && crash.how[0].contains("Intel Default Settings"), "{crash:?}");
        // DDR5, or a speed within the spec: nothing new
        h.memory.modules.iter_mut().for_each(|m| (m.speed, m.configured) = (3200, 3200));
        assert!(by(&h, "c89bbbf3").is_none());
    }

    #[test]
    fn battery_wear_tip() {
        let mut h = crate::hw::HwInfo::default();
        let worn = crate::battery::Battery { design: 90000, full: 64800, cycles: Some(520), health: Some(72.0), ..Default::default() };
        h.batteries = vec![worn.clone()];
        let t: Vec<_> = super::tips(&h, false).into_iter().filter(|t| t.id == "5e0b7a41").collect();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].level, "info");
        assert!(t[0].title.contains("72%"), "{}", t[0].title);
        h.batteries = vec![crate::battery::Battery { full: 50000, health: Some(55.6), ..worn }];
        assert_eq!(super::tips(&h, false).iter().find(|t| t.id == "5e0b7a41").map(|t| t.level.as_str()), Some("warn"));
        // the AERO 15's firmware placeholder (full == design, 0 cycles: no health) and a healthy battery: no tip
        let placeholder = crate::battery::Battery { design: 99013, full: 99013, no_wear_data: true, ..Default::default() };
        let fine = crate::battery::Battery { design: 90000, full: 85000, cycles: Some(40), health: Some(94.4), ..Default::default() };
        h.batteries = vec![placeholder, fine];
        assert!(!super::tips(&h, false).iter().any(|t| t.id == "5e0b7a41"));
    }

    fn titles(h: &crate::hw::HwInfo) -> Vec<(String, String)> {
        super::tips(h, false).into_iter().filter(|t| t.area == "CPU").map(|t| (t.level, t.title)).collect()
    }

    #[test]
    fn battery_and_sam_on_the_g513qy() {
        // ASUS ROG Strix G513QY (2026-12-17): 62.9 of 90.0 Wh; RX 6800M with SAM on (16 GB window, 12 GB)
        let mut h = crate::hw::HwInfo::default();
        h.board.laptop = true;
        h.batteries = vec![crate::battery::Battery { design: 90005, full: 62948, health: Some(69.94), ..Default::default() }];
        let mut card = crate::hw::GpuInfo { name: "AMD Radeon RX 6800M".into(), vendor: "AMD".into(), chip: "Navi 22".into(), vram: 12 << 30, bar: 16 << 30, rebar: Some(true), ..Default::default() };
        h.gpus = vec![card.clone()];
        let t = super::tips(&h, false);
        let b: Vec<_> = t.iter().filter(|x| x.id == "5e0b7a41").collect();
        assert_eq!(b.len(), 1, "{t:?}");
        assert_eq!((b[0].level.as_str(), b[0].title.as_str()), ("info", "电池只剩出厂容量的 70%"));
        assert!(b[0].detail.starts_with("现在充满是 62.9 Wh，出厂时是 90.0 Wh"), "{}", b[0].detail);
        assert!(!t.iter().any(|x| x.id == "c1feff35"));
        // the same card with the classic 256 MB window: the tip under AMD's name, info level on a laptop
        card.bar = 256 << 20;
        card.rebar = Some(false);
        h.gpus = vec![card.clone()];
        let r: Vec<_> = super::tips(&h, false).into_iter().filter(|x| x.id == "c1feff35").collect();
        assert_eq!((r[0].level.as_str(), r[0].title.as_str()), ("info", "Smart Access Memory（可调整大小 BAR）没开"));
        // cards that can't use it, or an unknown chip: nothing to switch on
        for chip in ["Navi 10", "TU106", "", "Raphael"] {
            card.chip = chip.into();
            h.gpus = vec![card.clone()];
            assert!(!super::tips(&h, false).iter().any(|x| x.id == "c1feff35"), "{chip}");
        }
        // below 60 %: a warning that starts with the replacement
        h.batteries[0].health = Some(55.0);
        let b = super::tips(&h, false).into_iter().find(|x| x.id == "5e0b7a41").unwrap();
        assert_eq!(b.level, "warn");
        assert!(b.how[0].contains("更换电池"), "{:?}", b.how);
        // a healthy battery: nothing
        h.batteries[0].health = Some(92.0);
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "5e0b7a41"));
    }

    #[test]
    fn gpu_lanes_on_an_apu() {
        // the 8700G test PC: the RX 9070 XT (PCIe 5.0 x16) runs at 4.0 x8, all the 8700G gives the slot
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 8700G w/ Radeon 780M Graphics".into();
        let card = |now| crate::hw::GpuInfo { name: "AMD Radeon RX 9070 XT".into(), vendor: "AMD".into(), link: crate::pcie::Link::new(4, now, 5, 16), ..Default::default() };
        h.gpus = vec![card(8)];
        let gpu = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().filter(|x| x.area == "显卡").map(|x| (x.level, x.title)).collect::<Vec<_>>();
        assert_eq!(gpu(&h), [("info".to_string(), "显卡跑在 PCIe x8，这是处理器的上限".to_string())]);
        // fewer lanes than the processor gives: the usual warning
        h.gpus = vec![card(4)];
        assert_eq!(gpu(&h)[0].0, "warn");
        // Phoenix 2 gives x4; Raven Ridge (AM4) x8; a Ryzen 9000 the full x16
        h.cpu.name = "AMD Ryzen 5 8500G w/ Radeon 740M Graphics".into();
        assert_eq!(gpu(&h)[0].0, "info");
        assert_eq!(super::apu_gpu_lanes(&h.cpu), Some((4, true)));
        h.cpu.name = "AMD Ryzen 5 2400GE with Radeon Vega Graphics".into();
        assert_eq!(super::apu_gpu_lanes(&h.cpu), Some((8, false)));
        for (name, lanes) in [("AMD Ryzen 7 8700F 8-Core Processor", Some((8, true))), ("AMD Ryzen 5 8400F 6-Core Processor", Some((8, true))), ("AMD Ryzen AI 7 450G w/ Radeon 860M", Some((8, true))), ("AMD Ryzen 7 5700X 8-Core Processor", None), ("AMD Ryzen 5 7500F 6-Core Processor", None)] {
            h.cpu.name = name.into();
            assert_eq!(super::apu_gpu_lanes(&h.cpu), lanes, "{name}");
        }
        h.cpu.name = "AMD Ryzen 7 9800X3D 8-Core Processor".into();
        assert_eq!(super::apu_gpu_lanes(&h.cpu), None);
        h.gpus = vec![card(8)];
        assert_eq!(gpu(&h)[0].0, "warn");
    }

    #[test]
    fn gpu_lanes_shared_with_m2_drives() {
        // the 9800X3D / ROG CROSSHAIR X670E EXTREME: the RTX 5070 Ti at PCIe 5.0 x8 of x16, the other 8 lanes
        // of the processor's graphics x16 on two M.2 drives (`pcie::lane_sharers`)
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 9800X3D 8-Core Processor".into();
        let card = |now: &str, sharers: &[&str]| crate::hw::GpuInfo {
            name: "NVIDIA GeForce RTX 5070 Ti".into(),
            vendor: "NVIDIA".into(),
            nv: Some(crate::nvml::NvGpu { pcie_now: now.into(), pcie_max: "PCIe 5.0 x16".into(), ..Default::default() }),
            lane_sharers: sharers.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let drives = ["ZHITAI TiPro9000 2TB", "WD_BLACK SN850X 4000GB"];
        h.gpus = vec![card("PCIe 5.0 x8", &drives)];
        let t: Vec<_> = super::tips(&h, false).into_iter().filter(|x| x.area == "显卡" && x.title.contains("PCIe")).collect();
        assert_eq!(t.len(), 1, "{t:?}");
        assert_eq!((t[0].id.as_str(), t[0].level.as_str(), t[0].title.as_str()), ("fc449b11", "info", "显卡跑在 PCIe x8，其余通道分给了其他设备"));
        assert!(t[0].detail.contains("ZHITAI TiPro9000 2TB、WD_BLACK SN850X 4000GB"), "{}", t[0].detail);
        assert!(t[0].detail.contains("PCIe 5.0 x8 的带宽和 PCIe 4.0 x16 一样"), "{}", t[0].detail);
        // NVIDIA's idle link (PCIe 1.1) makes no bandwidth comparison
        h.gpus = vec![card("PCIe 1.1 x8", &drives)];
        let d = super::tips(&h, false).into_iter().find(|x| x.id == "fc449b11").unwrap().detail;
        assert!(!d.contains("的带宽和"), "{d}");
        // nothing found on the other lanes, or a card down to x2: the re-seat warning stays
        h.gpus = vec![card("PCIe 5.0 x8", &[])];
        assert_eq!(super::tips(&h, false).into_iter().find(|x| x.title.contains("PCIe")).unwrap().id, "f36870df");
        h.gpus = vec![card("PCIe 5.0 x2", &drives)];
        assert_eq!(super::tips(&h, false).into_iter().find(|x| x.title.contains("PCIe")).unwrap().id, "f36870df");
    }

    #[test]
    fn gpu_lanes_on_a_multi_gpu_workstation() {
        // the 9700X / X870E HERO workstation: three RTX 5060 Ti at 5.0 x8, 5.0 x8 (CPU lanes split) and
        // 4.0 x4 (chipset slot): one info tip naming each card, no "move it to the first slot" warnings
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 9700X 8-Core Processor".into();
        let card = |n: u32, now: &str| crate::hw::GpuInfo {
            name: format!("NVIDIA GeForce RTX 5060 Ti #{n}"),
            vendor: "NVIDIA".into(),
            nv: Some(crate::nvml::NvGpu { pcie_now: now.into(), pcie_max: "PCIe 5.0 x8".into(), ..Default::default() }),
            ..Default::default()
        };
        let igpu = crate::hw::GpuInfo { name: "AMD Radeon(TM) Graphics".into(), vendor: "AMD".into(), ..Default::default() };
        h.gpus = vec![igpu, card(1, "PCIe 5.0 x8"), card(2, "PCIe 5.0 x8"), card(3, "PCIe 4.0 x4")];
        let t: Vec<_> = super::tips(&h, false).into_iter().filter(|x| x.title.contains("PCIe")).collect();
        assert_eq!(t.len(), 1, "{t:?}");
        assert_eq!((t[0].level.as_str(), t[0].title.as_str()), ("info", "3 张显卡分着用 PCIe 通道"));
        assert_eq!(t[0].how[2], "NVIDIA GeForce RTX 5060 Ti #3：PCIe 4.0 x4（显卡支持 PCIe 5.0 x8）");
        // a card down to x1 is worth a look
        h.gpus[3] = card(3, "PCIe 4.0 x1");
        assert_eq!(super::tips(&h, false).into_iter().find(|x| x.title.contains("PCIe")).unwrap().level, "warn");
        // every card at its full width: nothing to say
        h.gpus = vec![card(1, "PCIe 5.0 x8"), card(2, "PCIe 5.0 x8")];
        assert!(!super::tips(&h, false).iter().any(|x| x.title.contains("PCIe")));
        // one RTX 5060 Ti at x8 in an x16 slot is at full speed: no "move it to the first slot"
        h.gpus = vec![card(1, "PCIe 5.0 x8")];
        assert!(!super::tips(&h, false).iter().any(|x| x.title.contains("PCIe")));
    }

    #[test]
    fn display_on_the_board_and_at_60_hz() {
        // the 8700G test PC: an HDMI display on the 780M's board port at 60 Hz, an RX 9070 XT unused for output
        let mut h = crate::hw::HwInfo::default();
        h.os.build = "26300.10253".into();
        h.gpus = vec![
            crate::hw::GpuInfo { name: "AMD Radeon 780M Graphics".into(), vendor: "AMD".into(), ..Default::default() },
            crate::hw::GpuInfo { name: "AMD Radeon RX 9070 XT".into(), vendor: "AMD".into(), ..Default::default() },
        ];
        let d = crate::display::Display {
            name: "UGREEN".into(),
            connection: "HDMI".into(),
            width: 1920,
            height: 1080,
            refresh: 60.0,
            max_refresh: 120,
            gpu: "AMD Radeon 780M Graphics".into(),
            gpu_vendor: "AMD".into(),
            ..Default::default()
        };
        h.displays = vec![d.clone()];
        let t = super::tips(&h, false);
        let board = t.iter().find(|x| x.title.contains("没接独立显卡")).expect("board-port tip");
        assert!(board.level == "warn" && board.detail.contains("AMD Radeon RX 9070 XT") && board.detail.contains("UGREEN"));
        let hz = t.iter().find(|x| x.area == "显示器").expect("refresh tip");
        assert_eq!(hz.title, "UGREEN 只开了 60 Hz，它支持 120 Hz");
        assert!(hz.how[0].contains("高级显示"));
        // on the graphics card: no board-port tip; a laptop never gets it
        h.displays = vec![crate::display::Display { gpu: "AMD Radeon RX 9070 XT".into(), ..d.clone() }];
        assert!(!super::tips(&h, false).iter().any(|x| x.title.contains("没接独立显卡")));
        h.displays = vec![d];
        h.board.laptop = true;
        assert!(!super::tips(&h, false).iter().any(|x| x.title.contains("没接独立显卡")));
    }

    #[test]
    fn freesync_switched_off() {
        // the 9800X3D's 32M2V on its RX 9070 XT: AMD Software shows "AMD FreeSync Premium: Enabled"
        let mut h = crate::hw::HwInfo::default();
        h.os.build = "26300.10251".into();
        let fs = |supported, enabled| Some(crate::adlx::FreeSync { supported, enabled });
        let d = crate::display::Display {
            name: "32M2V".into(),
            connection: "DisplayPort".into(),
            displayport: true,
            width: 3840,
            height: 2160,
            refresh: 144.0,
            max_refresh: 144,
            gpu: "AMD Radeon RX 9070 XT".into(),
            gpu_vendor: "AMD".into(),
            freesync: fs(true, true),
            ..Default::default()
        };
        let off = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "db063235");
        h.displays = vec![d.clone()];
        assert!(off(&h).is_none());
        h.displays = vec![crate::display::Display { freesync: fs(true, false), ..d.clone() }];
        let t = off(&h).expect("FreeSync tip");
        assert_eq!((t.level.as_str(), t.title.as_str()), ("info", "32M2V 支持 AMD FreeSync，但没有打开"));
        assert!(t.how[0].contains("AMD FreeSync") && t.how[0].contains("显示"));
        // not offered (it may be off in the monitor's own menu) or unknown: nothing to say
        for f in [fs(false, false), None] {
            h.displays = vec![crate::display::Display { freesync: f, ..d.clone() }];
            assert!(off(&h).is_none());
        }
    }

    #[test]
    fn hardware_error_tips() {
        use crate::whea::{ErrGroup, HwErrors};
        let g = |kind: &'static str, fatal: bool, count: u32, place: &str, what: &str| ErrGroup { kind, fatal, count, last: "2026-12-04 08:16".into(), place: place.into(), what: what.into(), ..Default::default() };
        // the 13900KS test PC: boot records, one parity error on P-core 2, a flaky GPU slot, fixed microcode
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.os.hw_errors = HwErrors {
            days: 30,
            boot: 8,
            boot_last: "2026-12-13 08:13".into(),
            groups: vec![g("pcie", false, 3, "NVIDIA GeForce RTX 5070 所在的 PCIe 插槽", "接收错误、重传超时"), g("cpu", false, 1, "P 核 2", "内部奇偶校验错误")],
            ..Default::default()
        };
        let t = super::tips(&h, true);
        let find = |s: &str| t.iter().find(|x| x.title.contains(s)).unwrap_or_else(|| panic!("{s}: {t:?}"));
        assert_eq!(find("BIOS 报告了 8 次").level, "warn");
        // every tip can be ignored by a stable id; tips about events come back with a newer event
        assert!(t.iter().all(|x| x.id.len() == 8 && x.id.chars().all(|c| c.is_ascii_hexdigit())), "{t:?}");
        assert_eq!(find("BIOS 报告了 8 次").renew, "2026-12-13 08:13");
        assert_eq!(find("处理器可能之前就已受损").renew, "2026-12-13 08:13");
        assert_eq!(find("RTX 5070 所在的 PCIe 插槽").renew, "2026-12-04 08:16");
        assert!(t.iter().filter(|x| x.level == "oc" || x.level == "good").all(|x| x.renew.is_empty()), "{t:?}");
        let cpu = find("处理器最近 30 天报告了 1 次");
        assert!(cpu.level == "warn" && cpu.detail.contains("P 核 2") && cpu.detail.contains("缩缸"), "{cpu:?}");
        assert!(cpu.how[0].starts_with("先排除超频"), "{cpu:?}");
        assert_eq!(find("RTX 5070 所在的 PCIe 插槽：最近 30 天 3 次").level, "info");
        assert_eq!(find("处理器可能之前就已受损").level, "warn");
        // processor errors make overclock tips premature: one "find the errors first" tip instead
        let oc: Vec<_> = t.iter().filter(|x| x.level == "oc").map(|x| x.title.as_str()).collect();
        assert_eq!(oc, ["先查清硬件错误，再考虑超频"]);

        // a flaky PCIe link alone is no reason to hold back overclock tips; 10 or more is a warning
        h.os.hw_errors.boot = 0;
        h.os.hw_errors.groups = vec![g("pcie", false, 12, "", "重传超时")];
        let t = super::tips(&h, false);
        let p = t.iter().find(|x| x.title.starts_with("PCIe 设备：最近 30 天 12 次")).expect("pcie tip");
        assert_eq!(p.level, "warn");
        assert!(!t.iter().any(|x| x.title.contains("仍然死机")), "{t:?}");

        // the 13900KS's RTX 5070 (PCIe 5.0) on the Lian Li SUP01's PCIe 4.0 riser, the slot set to Gen 4:
        // no "set it to Gen 4" advice for a slot that already is
        let nv = crate::nvml::NvGpu { bus: Some(1), pcie_max: "PCIe 5.0 x16".into(), pcie_slot_gen: Some(4), ..Default::default() };
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), nv: Some(nv), ..Default::default() }];
        h.os.hw_errors.groups = vec![g("pcie", false, 12, "NVIDIA GeForce RTX 5070 所在的 PCIe 插槽", "重传超时")];
        h.os.hw_errors.groups[0].dev_bus = Some(1);
        let slot = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "f9142408").expect("pcie tip");
        let old = slot(&h);
        assert!(old.how[0].contains("PCIe 4.0（显卡支持 5.0）") && !old.how.iter().any(|x| x.contains("改成 Gen 4")), "{old:?}");
        assert_eq!(old.how[2], "检查显卡的供电线，两头都要插到底");
        assert_eq!(old.level, "info", "errors from before this start, the slot held at 4.0 now");
        assert!(!old.how[0].contains("重传也是 0 次"), "no replay count read: {old:?}");
        // the card's own replay counter at 0 (as on the 13900KS after two days): said as confirmation
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(0);
        assert!(slot(&h).how[0].contains("显卡驱动记录的数据重传也是 0 次"), "{:?}", slot(&h));
        // many resends since this start, but the errors Windows has are older: the replay tip shows too
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(5000);
        let t = super::tips(&h, false);
        let r = t.iter().find(|x| x.id == "e4b2569f").expect("replay tip");
        assert!(r.title == "NVIDIA GeForce RTX 5070 的 PCIe 连接这次开机以来重传了 5000 次" && r.detail.contains("已经限制在 PCIe 4.0") && r.how.len() == 2, "{r:?}");
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(0);
        // errors at the speed in use now: the riser or the seating, not the speed setting
        h.os.hw_errors.groups[0].since_boot = true;
        let now = slot(&h);
        assert!(now.how[0].contains("已经是 PCIe 4.0") && now.how[0].contains("转接线") && now.level == "warn", "{now:?}");
        // errors this start on that card: the error tip says it, no second tip about resends
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(5000);
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "e4b2569f"));
        h.gpus[0].nv.as_mut().unwrap().pcie_replays = Some(0);
        // a device that isn't that card gets the usual advice
        h.os.hw_errors.groups[0].dev_bus = Some(2);
        let other = slot(&h);
        assert!(other.how[1].contains("改成 Gen 4") && other.how[2].starts_with("显卡的话"), "{other:?}");
        assert_eq!(super::pcie_gen("PCIe 1.1 x8"), Some(1));

        // AMD: the undervolt is called Curve Optimizer; errors from a part Windows doesn't name
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.os.hw_errors = HwErrors { days: 30, groups: vec![g("cpu", false, 2, "核心 5", "缓存错误"), g("other", true, 1, "", ""), g("other", false, 4, "", "")], ..Default::default() };
        let t = super::tips(&h, false);
        let cpu = t.iter().find(|x| x.title.contains("处理器最近 30 天报告了 2 次")).expect("cpu tip");
        assert!(cpu.how[0].contains("Curve Optimizer") && cpu.detail.contains("都出在同一个核心：核心 5") && !cpu.detail.contains("缩缸"), "{cpu:?}");
        assert!(t.iter().any(|x| x.level == "warn" && x.title.contains("1 次致命硬件错误")), "{t:?}");
        assert!(t.iter().any(|x| x.level == "info" && x.title.contains("4 次已纠正的硬件错误")), "{t:?}");
    }

    #[test]
    fn memory_running_above_rating() {
        // MSI B850M POWER: SMBIOS "Speed" echoes the running 6000 for DDR5-5600 sticks
        let m = crate::hw::Module { kind: "DDR5".into(), part: "KF556C36-32".into(), speed: 6000, configured: 6000, ..Default::default() };
        assert_eq!(super::rated(&m), (5600, Some(36), true));
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.memory.modules = vec![m.clone(), m];
        let t: Vec<_> = super::tips(&h, false).into_iter().filter(|t| t.area == "内存").collect();
        assert!(t.iter().any(|x| x.level == "info" && x.title.contains("超过了标称的 5600")), "{t:?}");
        assert!(!t.iter().any(|x| x.level == "good"), "{t:?}");
        // a higher SMBIOS speed that is not the running speed still counts as the rating
        let m = crate::hw::Module { part: "KF556C36-32".into(), speed: 6400, configured: 4800, ..Default::default() };
        assert_eq!(super::rated(&m).0, 6400);
        // unknown part number: SMBIOS says JEDEC 4800 while XMP runs 6000, that is no overclock
        let m = crate::hw::Module { kind: "DDR5".into(), part: "M425R2GA3BB0-CQKOL".into(), speed: 4800, configured: 6000, ..Default::default() };
        h.memory.modules = vec![m.clone(), m];
        let t = super::tips(&h, false);
        assert!(!t.iter().any(|x| x.title.contains("超过了标称")), "{t:?}");
    }

    /// Four modules on AM5: AMD's own speed is no missing preset, a higher one is no fault, and nothing
    /// suggests going up from there.
    #[test]
    fn four_modules_on_am5() {
        // the COLORFUL X870E bench: 4 × 32 GB KF556C40-32 (XMP 5600, JEDEC 4800)
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 9 9950X 16-Core Processor".into();
        let run = |h: &mut crate::hw::HwInfo, n: usize, mhz: u32| {
            h.memory.modules = vec![crate::hw::Module { kind: "DDR5".into(), part: "KF556C40-32".into(), speed: 5600, configured: mhz, ..Default::default() }; n];
            super::tips(h, true).into_iter().filter(|t| t.area == "内存").collect::<Vec<_>>()
        };
        let four = |t: &[super::Tip]| t.iter().find(|x| x.id == "9a28dfa6").cloned();
        let t = run(&mut h, 4, 5600);
        let x = four(&t).expect("four modules");
        assert!(x.level == "info" && x.detail.contains("DDR5-3600") && x.detail.contains("5600 MT/s，比它高"), "{x:?}");
        assert!(!t.iter().any(|x| ["3c72adcd", "c90caf9a"].contains(&x.id.as_str())), "{t:?}");
        // the board's own fallback: normal, not "EXPO is off"
        let t = run(&mut h, 4, 3600);
        assert!(four(&t).unwrap().detail.contains("是正常的") && !t.iter().any(|x| x.id == "3c72adcd"), "{t:?}");
        // an unstable PC: one of the suspects, still without telling anyone to go down
        h.os.unexpected = 1;
        let x = four(&run(&mut h, 4, 5600)).unwrap();
        assert!(x.level == "warn" && x.detail.contains("怀疑对象") && x.how[0].contains("内存稳定性测试"), "{x:?}");
        assert_eq!(four(&run(&mut h, 4, 3600)).unwrap().level, "info");
        // two modules, and processors with more memory channels or an Intel one: as before
        assert!(four(&run(&mut h, 2, 4800)).is_none());
        assert!(run(&mut h, 2, 4800).iter().any(|x| x.id == "3c72adcd"));
        for name in ["AMD Ryzen Threadripper 9970X 32-Cores", "Intel(R) Core(TM) Ultra 9 285K"] {
            h.cpu.name = name.into();
            assert!(!four(&run(&mut h, 4, 5600)).unwrap().detail.contains("3600"), "{name}");
        }
    }

    #[test]
    fn faster_kit_held_at_the_ryzen_sweet_spot() {
        // the 9950X / X870E APEX: 2 × Team Group UD5-7200 (XMP 7200, JEDEC 5600) set to 6200, UCLK = MCLK
        let m = crate::hw::Module { kind: "DDR5".into(), part: "UD5-7200".into(), speed: 7200, configured: 6200, ..Default::default() };
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 9 9950X 16-Core Processor".into();
        h.memory.modules = vec![m.clone(), m];
        let p = |speed, cl| crate::spd::Profile { speed, cl, ..Default::default() };
        let spd = crate::spd::Spd { kind: "DDR5".into(), jedec: Some(p(5600, 46)), profiles: vec![p(7200, 34), p(6000, 30)], ..Default::default() };
        h.ring0.spd = vec![spd.clone(), spd];
        let now = crate::smu::PmNow { uclk: Some(3100.0), mclk: Some(3100.0), ..Default::default() };
        h.ring0.smu = Some(crate::smu::PmInfo { now, ..Default::default() });
        let mem = |h: &crate::hw::HwInfo| super::tips(h, true).into_iter().filter(|t| t.area == "内存").collect::<Vec<_>>();
        let t = mem(&h);
        assert!(!t.iter().any(|x| x.id == "3c72adcd"), "{t:?}");
        let s = t.iter().find(|x| x.id == "8e3d51c7").expect("sweet-spot tip");
        assert!(s.level == "good" && s.detail.contains("5600") && s.detail.contains("3100 MHz（1:1）"), "{s:?}");
        let oc = t.iter().find(|x| x.id == "c90caf9a").expect("DDR5 oc tip");
        assert!(oc.title.contains("甜点速度 6200") && !oc.how[0].contains("+200"), "{oc:?}");
        // the controller at half the memory clock: say how to get 1:1 back
        h.ring0.smu.as_mut().unwrap().now.uclk = Some(1550.0);
        let s = mem(&h).into_iter().find(|x| x.id == "8e3d51c7").unwrap();
        assert!(s.level == "info" && s.how[0].contains("UCLK DIV1 MODE"), "{s:?}");
        // below the sweet spot, still above JEDEC: a slower preset or a hand-set speed, not "EXPO off"
        for x in &mut h.memory.modules {
            x.configured = 5800;
        }
        let t = mem(&h);
        assert!(t.iter().any(|x| x.id == "6b0f2a94" && x.level == "info") && !t.iter().any(|x| x.id == "3c72adcd"), "{t:?}");
        // at JEDEC: the old warning
        for x in &mut h.memory.modules {
            x.configured = 5600;
        }
        assert!(mem(&h).iter().any(|x| x.id == "3c72adcd" && x.level == "warn"));
    }

    #[test]
    fn ddr5_8000_at_its_rating_in_two_to_one() {
        // the 9800X3D / X870E Taichi OCF: 2 × G.Skill F5-8000J4048G24G at EXPO 8000 CL40 (1.40 V),
        // UCLK 2000 MHz = half of MEMCLK 4000 (HWiNFO 8.60 and the SMU table, 2026-12-21)
        let m = crate::hw::Module { kind: "DDR5".into(), part: "F5-8000J4048G24G".into(), speed: 8000, configured: 8000, ..Default::default() };
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 9800X3D 8-Core Processor".into();
        h.memory.modules = vec![m.clone(), m];
        let p = |speed, cl, voltage| crate::spd::Profile { speed, cl, voltage, ..Default::default() };
        let spd = crate::spd::Spd { kind: "DDR5".into(), jedec: Some(p(5600, 46, Some(1.1))), profiles: vec![p(8000, 40, Some(1.4))], ..Default::default() };
        h.ring0.spd = vec![spd.clone(), spd];
        let now = crate::smu::PmNow { uclk: Some(2000.0), mclk: Some(4000.0), ..Default::default() };
        h.ring0.smu = Some(crate::smu::PmInfo { now, ..Default::default() });
        let oc = |h: &crate::hw::HwInfo| super::tips(h, true).into_iter().find(|x| x.id == "c90caf9a").expect("DDR5 oc tip");
        let t = oc(&h);
        assert!(t.title.contains("8000 MT/s（2:1 模式）") && !t.title.contains("还有空间"), "{t:?}");
        assert!(t.detail.contains("UCLK 2000 MHz，MEMCLK 4000 MHz") && !t.detail.contains("延迟反而变高"), "{t:?}");
        assert!(!t.how[0].contains("+200") && t.how[1].contains("1.40 V"), "{t:?}");
        // a kit whose profile asks for 1.45 V is not told to stay below 1.40
        for s in &mut h.ring0.spd {
            s.profiles[0].voltage = Some(1.45);
        }
        assert!(oc(&h).how[1].contains("1.45 V"), "{:?}", oc(&h));
        // without the SMU table (no PawnIO) 8000 still counts as 2:1
        h.ring0.smu = None;
        assert!(oc(&h).title.contains("2:1"));
        // the same kit at 6000 with the controller in step: the sweet-spot text, not the 2:1 one
        for x in &mut h.memory.modules {
            x.configured = 6000;
        }
        h.ring0.smu = Some(crate::smu::PmInfo { now: crate::smu::PmNow { uclk: Some(3000.0), mclk: Some(3000.0), ..Default::default() }, ..Default::default() });
        let t = oc(&h);
        assert!(t.title.contains("甜点速度 6000") && !t.title.contains("2:1"), "{t:?}");
    }

    #[test]
    fn juhor_kit_at_6000_is_no_overclock() {
        // the 9950X / Colorful X870E ULTRA-S without PawnIO: a 6800 CL34 kit running at 6000, whose
        // SMBIOS "Speed" (5600, JEDEC) was shown as its rating
        let m = crate::hw::Module { kind: "DDR5".into(), part: "JHE6800U3416JGRGB".into(), speed: 5600, configured: 6000, ..Default::default() };
        assert_eq!(super::rated(&m), (6800, Some(34), true));
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 9 9950X 16-Core Processor".into();
        h.memory.modules = vec![m.clone(), m];
        let t: Vec<_> = super::tips(&h, false).into_iter().filter(|t| t.area == "内存").collect();
        assert!(t.iter().any(|x| x.title.contains("6000") && x.title.contains("6800")), "{t:?}");
        assert!(!t.iter().any(|x| x.title.contains("5600") || x.title.contains("超过了标称")), "{t:?}");
    }

    #[test]
    fn faster_kit_held_at_the_sweet_spot_without_spd() {
        // the 9800X3D / ASRock X670E Taichi Carrara without PawnIO: 2 × G.Skill F5-8000J4048G24G (an
        // XMP 8000 kit), SMBIOS "Speed" 5600 (JEDEC), set to 6200 by hand
        let m = crate::hw::Module { kind: "DDR5".into(), part: "F5-8000J4048G24G".into(), speed: 5600, configured: 6200, ..Default::default() };
        assert_eq!(super::rated(&m), (8000, Some(40), true));
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 9800X3D 8-Core Processor".into();
        h.memory.modules = vec![m.clone(), m];
        let mem = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().filter(|t| t.area == "内存").collect::<Vec<_>>();
        let t = mem(&h);
        assert!(!t.iter().any(|x| x.id == "3c72adcd"), "{t:?}");
        let s = t.iter().find(|x| x.id == "8e3d51c7").expect("sweet-spot tip");
        assert!(s.level == "good" && s.detail.contains("5600"), "{s:?}");
        // SMBIOS at the running speed (MSI writes that there) says nothing about JEDEC: the old warning
        for x in &mut h.memory.modules {
            x.speed = 6200;
        }
        assert!(mem(&h).iter().any(|x| x.id == "3c72adcd" && x.level == "warn"));
        // really at JEDEC: the old warning too
        for x in &mut h.memory.modules {
            (x.speed, x.configured) = (5600, 5600);
        }
        assert!(mem(&h).iter().any(|x| x.id == "3c72adcd" && x.level == "warn"));
    }

    #[test]
    fn mushkin_kit_at_the_sweet_spot_without_spd() {
        // the 7700X / ROG STRIX B650E-I without PawnIO: 2 × Mushkin MLX5C680BGGP16G (EXPO 6800) at 6000,
        // SMBIOS "Speed" 4800. Read as "DDR5 4800: frequency and timings both have room, +200 MT/s"
        let m = crate::hw::Module { kind: "DDR5".into(), part: "MLX5C680BGGP16G".into(), speed: 4800, configured: 6000, ..Default::default() };
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 7700X 8-Core Processor".into();
        h.memory.modules = vec![m.clone(), m];
        let t: Vec<_> = super::tips(&h, true).into_iter().filter(|t| t.area == "内存").collect();
        assert!(t.iter().any(|x| x.id == "8e3d51c7" && x.level == "good"), "{t:?}");
        let oc = t.iter().find(|x| x.id == "c90caf9a").expect("DDR5 oc tip");
        assert!(oc.title.contains("甜点速度 6000") && !oc.how[0].contains("+200"), "{oc:?}");
    }

    #[test]
    fn gpu_at_two_lanes() {
        // the same PC's RTX 5070 Ti at PCIe 4.0 x2 of 5.0 x16
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 9 9950X 16-Core Processor".into();
        let nv = crate::nvml::NvGpu { bus: Some(1), pcie_now: "PCIe 4.0 x2".into(), pcie_max: "PCIe 5.0 x16".into(), pcie_slot_gen: Some(4), pcie_replays: Some(0), ..Default::default() };
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070 Ti".into(), vendor: "NVIDIA".into(), nv: Some(nv), ..Default::default() }];
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "f36870df").expect("lane tip");
        assert!(t.detail.contains("x2 多半是接触问题") && t.how.iter().any(|s| s.contains("转接线")), "{t:?}");
        // x8 of x16: no contact claim
        h.gpus[0].nv.as_mut().unwrap().pcie_now = "PCIe 5.0 x8".into();
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "f36870df").expect("lane tip");
        assert!(!t.detail.contains("接触问题"), "{t:?}");
    }

    #[test]
    fn restarts_and_overclocked_memory() {
        // the 8700G test PC: DDR5-5600 sticks at 6000, six unclean restarts without a blue screen
        let m = crate::hw::Module { kind: "DDR5".into(), part: "KF556C36-32".into(), speed: 6000, configured: 6000, ..Default::default() };
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.name = "AMD Ryzen 7 8700G w/ Radeon 780M Graphics".into();
        h.memory.modules = vec![m.clone(), m];

        // stable machine: the DDR5 overclock tip knows it already runs above the rating
        let t = super::tips(&h, true);
        let d = t.iter().find(|x| x.level == "oc" && x.area == "内存").expect("DDR5 tip");
        assert!(d.title.contains("已经超频到 6000") && d.title.contains("收时序"), "{d:?}");
        assert!(!d.how.iter().any(|s| s.starts_with("先确认 XMP")), "{d:?}");
        assert!(d.detail.contains("核显"), "{d:?}");
        assert!(!t.iter().any(|x| x.area == "稳定性"), "{t:?}");

        // unclean restarts: a warning first, the memory tip escalates, overclock tips step aside
        h.os.unexpected = 6;
        h.os.unexpected_last = "12 月 12 日 23:24".into();
        let t = super::tips(&h, true);
        let s = &t[0];
        assert!(s.level == "warn" && s.title.contains("意外重启了 6 次"), "{s:?}");
        assert!(s.detail.contains("没有蓝屏") && s.detail.contains("6000") && s.detail.contains("5600"), "{s:?}");
        assert!(s.how[0].contains("5600"), "{s:?}");
        assert!(t.iter().any(|x| x.level == "warn" && x.title.contains("超过了标称")), "{t:?}");
        let oc: Vec<_> = t.iter().filter(|x| x.level == "oc").collect();
        assert_eq!(oc.len(), 1, "{oc:?}");
        assert!(oc[0].title.contains("先查清意外重启"), "{oc:?}");

        // with PawnIO the memory controller shows CL32 against the rated CL36: both tips say so
        let ch = crate::memtiming::Channel { t: crate::memtiming::Timings { cl: 32, ..Default::default() }, ..Default::default() };
        h.ring0.timings = Some(crate::memtiming::Live { channels: vec![ch.clone(), ch], uniform: true, ..Default::default() });
        let t = super::tips(&h, false);
        assert!(t[0].detail.contains("时序 CL32 也比标称的 CL36 更紧"), "{:?}", t[0]);
        assert!(t.iter().any(|x| x.title.contains("超过了标称") && x.detail.contains("收紧到了 CL32")), "{t:?}");
        // read at a slower point (a laptop's SAGV point below full speed): CL32 there proves nothing
        h.ring0.timings.as_mut().unwrap().speed = Some(4800.0);
        let t = super::tips(&h, false);
        assert!(!t.iter().any(|x| x.detail.contains("CL32")), "{t:?}");
    }

    #[test]
    fn newer_intel_microcode() {
        let has = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|t| t.id == "48fb4f25");
        // the 13900KS test PC: 0x12F from BIOS 4505, Intel's newest is 0x137
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.cpu.stepping = 1;
        let t = has(&h).expect("tip");
        assert!(t.title.contains("0x137") && t.title.contains("0x12F"), "{}", t.title);
        assert!(t.detail.contains("0x12F") && t.how[0].contains("主板官网"), "{} / {:?}", t.detail, t.how);
        h.cpu.microcode = "0x137".into();
        assert!(has(&h).is_none());
        // older than 0x12F: the Vmin warning says to update the BIOS already
        h.cpu.microcode = "0x129".into();
        assert!(has(&h).is_none());
        // an i5 without K isn't affected by the Vmin shift, on whichever die: only the newer microcode is named
        let mut i5 = intel(0xB7, "Intel(R) Core(TM) i5-14400", "0x129");
        i5.cpu.stepping = 1;
        let t = super::tips(&i5, false);
        assert!(!t.iter().any(|x| ["27ef4c6b", "bdf662cb", "6c58effb", "0a6f3e6a"].contains(&x.id.as_str())), "{}", all_text(&t));
        let t = has(&i5).expect("tip");
        assert!(t.level == "info" && t.title.contains("0x137") && !t.detail.contains("Vmin"), "{} / {}", t.title, t.detail);
        let mut i5 = intel(0xBF, "13th Gen Intel(R) Core(TM) i5-13400", "0x3A");
        i5.cpu.stepping = 2;
        let t = has(&i5).expect("tip");
        assert!(t.title.contains("0x3E") && !t.detail.contains("Vmin"), "{} / {}", t.title, t.detail);
        // a laptop goes to its maker's site
        let mut l = intel(0x8D, "11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz", "0x50");
        l.cpu.stepping = 1;
        l.cpu.mobile = true;
        assert!(!has(&l).expect("tip").how[0].contains("主板官网"));
        // a stepping or chip not in Intel's table, or AMD
        h.cpu.microcode = "0x12F".into();
        h.cpu.stepping = 2;
        assert!(has(&h).is_none());
        let mut amd = intel(0xB7, "AMD", "0x12F");
        amd.cpu.vendor = "AuthenticAMD".into();
        amd.cpu.stepping = 1;
        assert!(has(&amd).is_none());
    }

    #[test]
    fn microcode_only_for_raptor_die() {
        // i5-13400 C0 (model 0xBF) runs Alder Lake microcode numbers: no "too old" warning
        let t = titles(&intel(0xBF, "13th Gen Intel(R) Core(TM) i5-13400", "0x37"));
        assert!(!t.iter().any(|x| x.1.contains("微码")), "{t:?}");
        let t = titles(&intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900K", "0x11F"));
        assert!(t.iter().any(|x| x.0 == "warn" && x.1.contains("微码")), "{t:?}");
    }

    #[test]
    fn power_limits() {
        use super::effective_limit as e;
        assert_eq!(e(Some(253.0), true, None), Some(253.0));
        assert_eq!(e(Some(4095.0), true, Some(253.0)), Some(253.0)); // MMIO is lower
        assert_eq!(e(Some(253.0), false, None), Some(f64::INFINITY)); // disabled limit = none
        assert_eq!(e(None, true, Some(200.0)), None);

        // the test PC: 13900KS, PL1 = PL2 = 4095 W in the MSR, MMIO limits disabled
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.ring0.power = Some(crate::msr::PowerInfo { tjmax: Some(100.0), tcc_offset: Some(10), pl1: Some(4095.0), pl1_on: true, pl2: Some(4095.0), pl2_on: true, ..Default::default() });
        let t = super::tips(&h, false);
        let p = t.iter().find(|x| x.title.contains("功耗墙")).expect("power tip");
        assert_eq!(p.level, "warn");
        assert!(p.detail.contains("253 W") && p.detail.contains("320 W") && p.detail.contains("90 °C"), "{}", p.detail);
        // only PL2 unlimited still warns; an i5 gets the generic text
        let mut h = intel(0x97, "12th Gen Intel(R) Core(TM) i5-12600K", "0x35");
        h.ring0.power = Some(crate::msr::PowerInfo { pl1: Some(125.0), pl1_on: true, pl2: Some(4095.0), pl2_on: true, ..Default::default() });
        let p = super::tips(&h, false).into_iter().find(|x| x.title.contains("功耗墙")).unwrap();
        assert_eq!(p.level, "warn");
        assert!(!p.detail.contains("253 W"));
        // both sane → good
        h.ring0.power = Some(crate::msr::PowerInfo { pl1: Some(125.0), pl1_on: true, pl2: Some(150.0), pl2_on: true, ..Default::default() });
        let p = super::tips(&h, false).into_iter().find(|x| x.title.contains("功耗墙")).unwrap();
        assert_eq!(p.level, "good");
    }

    fn ddr4(part: &str, form: &str, speed: u32, configured: u32) -> crate::hw::Module {
        crate::hw::Module { kind: "DDR4".into(), form: form.into(), form_factor: if form.starts_with("SO-DIMM") { 0x0D } else if form.starts_with("板载") { 0x0B } else { 0x09 }, part: part.into(), speed, configured, size: 16 << 30, ..Default::default() }
    }

    /// ASUS ROG Strix G513QY (the 2026-12-12 test laptop): Ryzen 9 5980HX, 2 × Kingston FURY Impact
    /// DDR4-3200 CL20 SO-DIMM, BIOS from 2021.
    #[test]
    fn nvidia_prefer_maximum_performance() {
        // the 13900KS test PC (2026-12-17): global power management mode 1, card idle in P0
        let mut h = crate::hw::HwInfo::default();
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "d2ae0fed");
        assert!(find(&h).is_none());
        h.nv_power = Some(crate::nvapi::PowerMode { value: crate::nvapi::OPTIMAL_POWER, user_set: false, sample: None, ..Default::default() });
        assert!(find(&h).is_none());
        h.nv_power = Some(crate::nvapi::PowerMode { value: crate::nvapi::PREFER_MAX, user_set: true, stays_fast: Some(true), sample: Some((0, 2572, 38.8)), ..Default::default() });
        let t = find(&h).expect("power mode tip");
        assert!(t.level == "warn" && t.title.contains("空闲时也不降频"), "{t:?}");
        assert!(t.detail.contains("占用 0%") && t.detail.contains("2572 MHz") && t.detail.contains("39 W"), "{t:?}");
        // the 7800X3D test PC (2026-12-25): the monitor on the board, the card drops to P8 all the same
        h.nv_power = Some(crate::nvapi::PowerMode { value: crate::nvapi::PREFER_MAX, user_set: true, stays_fast: Some(false), sample: Some((0, 210, 4.08)), ..Default::default() });
        let t = find(&h).expect("power mode tip");
        assert!(t.level == "info" && t.title.contains("仍会降频") && !t.title.contains("也不降频"), "{t:?}");
        assert!(t.detail.contains("210 MHz") && t.detail.contains("4 W") && !t.detail.contains("却跑在"), "{t:?}");
        // under load nothing can be seen about idle: it says so and shows no numbers
        h.nv_power = Some(crate::nvapi::PowerMode { value: crate::nvapi::PREFER_MAX, user_set: true, ..Default::default() });
        let t = find(&h).expect("power mode tip");
        assert!(t.title.contains("可能") && t.detail.contains("说不准") && !t.detail.contains("MHz"), "{t:?}");
    }

    #[test]
    fn monitor_overclock_switch() {
        // the 13900KS test PC: XG349C on DisplayPort at 143.85 Hz, overclocking off in its menu
        let mut h = crate::hw::HwInfo::default();
        h.os.build = "26300.10253".into();
        let d = crate::display::Display { name: "XG349C".into(), connection: "DisplayPort".into(), displayport: true, width: 3440, height: 1440, refresh: 143.85, max_refresh: 144, ..Default::default() };
        h.displays = vec![d.clone()];
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").expect("overclock tip");
        assert!(t.title.contains("180 Hz") && t.detail.contains("144 Hz") && t.how.len() == 3, "{t:?}");
        // over HDMI it also says to use DisplayPort
        h.displays = vec![crate::display::Display { connection: "HDMI".into(), displayport: false, ..d.clone() }];
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").expect("overclock tip");
        assert!(t.how.len() == 4 && t.how[1].contains("DisplayPort"), "{t:?}");
        // with NVIDIA's global frame cap set for 144 Hz (141 FPS, as on that PC) and G-SYNC
        let vrr = Some(crate::nvapi::Vrr { possible: true, on: true });
        h.displays = vec![crate::display::Display { vrr, ..d.clone() }];
        h.nv_power = Some(crate::nvapi::PowerMode { frame_cap: 141, ..Default::default() });
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").expect("overclock tip");
        assert!(t.how.len() == 4 && t.how[2].contains("141") && t.how[2].contains("177"), "{t:?}");
        // and DLSS dynamic frame generation aiming for 141 too (that PC's NVIDIA App override)
        h.nv_power = Some(crate::nvapi::PowerMode { frame_cap: 141, fg_target: 141, ..Default::default() });
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").expect("overclock tip");
        assert!(t.how.len() == 5 && t.how[3].contains("DLSS") && t.how[3].contains("177"), "{t:?}");
        // a cap that already allows 180 FPS, or none: no step
        h.nv_power = Some(crate::nvapi::PowerMode { frame_cap: 177, ..Default::default() });
        assert_eq!(super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").unwrap().how.len(), 3);
        h.nv_power = Some(crate::nvapi::PowerMode::default());
        assert_eq!(super::tips(&h, false).into_iter().find(|x| x.id == "383bc634").unwrap().how.len(), 3);
        // switched on and running 180 Hz: nothing to say
        h.displays = vec![crate::display::Display { refresh: 180.0, max_refresh: 180, ..d }];
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "383bc634" || x.id == "ae255a86"));
    }

    /// Made-up cards with more and with fewer cores than NVIDIA sells an RTX 5070 with.
    #[test]
    fn other_core_counts_than_the_models() {
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.board.secure_boot_off = true;
        let mut with = |cores: Option<u32>, std: Option<u32>| {
            h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), vendor: "NVIDIA".into(), cores_std: std, nv: Some(crate::nvml::NvGpu { cores, ..Default::default() }), ..Default::default() }];
            let t = super::tips(&h, false);
            (t.iter().find(|x| x.id == "5d9e27b1").map(|x| x.title.clone()), t.iter().find(|x| x.id == "f900174f").unwrap().detail.contains("多 256 个"))
        };
        assert_eq!(with(Some(6400), Some(6144)), (None, true));
        assert_eq!(with(Some(5888), Some(6144)), (Some("NVIDIA GeForce RTX 5070 的 CUDA 核心比标准少 256 个".into()), false));
        for (cores, std) in [(Some(6144), Some(6144)), (Some(6400), None), (None, Some(6144)), (Some(0), Some(6144))] {
            assert_eq!(with(cores, std), (None, false), "{cores:?} {std:?}");
        }
    }

    #[test]
    fn vanguard_needs_secure_boot() {
        // the 13900KS test PC: Windows 11, Secure Boot off, Riot Vanguard installed
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        h.board.secure_boot_off = true;
        h.os.build = "26300.10253".into();
        let ids = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().filter(|x| x.area == "主板").map(|x| (x.id, x.level)).collect::<Vec<_>>();
        assert!(ids(&h).contains(&("f900174f".into(), "info".into())), "no Vanguard: the general tip");
        h.os.vanguard = true;
        let t = ids(&h);
        assert!(t.contains(&("c0355166".into(), "warn".into())) && !t.iter().any(|x| x.0 == "f900174f"), "{t:?}");
        // Windows 10: Vanguard doesn't ask for it there
        h.os.build = "19045.6216".into();
        assert!(ids(&h).iter().any(|x| x.0 == "f900174f"));
        // Secure Boot on: nothing
        h.board.secure_boot_off = false;
        assert!(ids(&h).iter().all(|x| x.0 != "f900174f" && x.0 != "c0355166"));
    }

    #[test]
    fn high_performance_power_plan() {
        // the 13900KS test PC (2026-12-17): "High performance", minimum processor state 100 %
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13900KS", "0x12F");
        let find = |h: &crate::hw::HwInfo| super::tips(h, false).into_iter().find(|x| x.id == "153f5c73");
        h.os.power_plan = "高性能".into();
        h.os.cpu_min_state = Some(5);
        assert!(find(&h).is_none());
        h.os.cpu_min_state = Some(100);
        let t = find(&h).expect("power plan tip");
        assert!(t.level == "warn" && t.title.contains("“高性能”") && t.title.contains("100%") && t.detail.contains("Vmin"), "{t:?}");
        assert!(!t.detail.contains("过去"), "no monitor data: no measured power");
        // an i9 has Thermal Velocity Boost; no clock measured: no number
        assert!(t.detail.contains("Thermal Velocity Boost") && !t.detail.contains("实测"), "{t:?}");
        // that PC's P-cores, measured without admin rights: ~5.4 GHz against Intel's 6.0 GHz
        h.cpu.p_max_mhz = 5434;
        assert!(find(&h).unwrap().detail.contains("实测性能核最高只有 5434 MHz，Intel 规格是 6000 MHz"));
        h.cpu.p_max_mhz = 5900;
        assert!(!find(&h).unwrap().detail.contains("实测"), "close to the spec: nothing to say");
        // a cool moment since start reached 5836 MHz (TVB): "only 5434" would be untrue
        h.cpu.p_max_mhz = 5434;
        h.cpu.p_peak_mhz = 5836;
        assert!(!find(&h).unwrap().detail.contains("实测"));
        h.cpu.p_peak_mhz = 0;
        // with the live monitor's last 10 minutes (that PC: ~25 % load, ~91 W package)
        h.cpu_recent = Some((25.4, 91.2, 10));
        assert!(find(&h).unwrap().detail.contains("过去 10 分钟里 CPU 平均只占用 25%，处理器功耗平均却有 91 W"));
        // a busy PC proves nothing about light load: left out
        h.cpu_recent = Some((60.0, 180.0, 10));
        assert!(!find(&h).unwrap().detail.contains("过去"));
        h.cpu_recent = None;
        // another desktop CPU: the same advice without the Raptor Lake part
        h.cpu.model = 0x97;
        h.cpu.name = "12th Gen Intel(R) Core(TM) i7-12700K".into();
        let t = find(&h).expect("power plan tip");
        assert!(t.level == "info" && !t.detail.contains("Vmin") && !t.detail.contains("Thermal Velocity Boost"), "{t:?}");
        // laptops switch with their maker's modes
        h.board.laptop = true;
        assert!(find(&h).is_none());
    }

    #[test]
    fn frame_generation_needs_hardware_scheduling() {
        assert!(super::frame_gen_card("NVIDIA GeForce RTX 5070"));
        assert!(super::frame_gen_card("NVIDIA GeForce RTX 4060 Laptop GPU"));
        assert!(super::frame_gen_card("NVIDIA GeForce RTX 5060 Ti #2"));
        assert!(!super::frame_gen_card("NVIDIA GeForce RTX 3080 Laptop GPU"));
        assert!(!super::frame_gen_card("NVIDIA GeForce RTX 2070 SUPER"));
        assert!(!super::frame_gen_card("NVIDIA RTX A4000"));
        // the 13900KS's RTX 5070: on (Windows' default), so no tip; off would get one
        let mut h = crate::hw::HwInfo::default();
        h.os.build = "26300.10253".into();
        let card = crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 5070".into(), vendor: "NVIDIA".into(), nv: Some(Default::default()), hw_sched: Some(true), ..Default::default() };
        h.gpus = vec![card.clone()];
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "97d9e165"));
        h.gpus = vec![crate::hw::GpuInfo { hw_sched: Some(false), ..card.clone() }];
        let t = super::tips(&h, false).into_iter().find(|x| x.id == "97d9e165").expect("scheduling tip");
        assert!(t.title.contains("RTX 5070") && t.how[0].contains("高级图形设置"), "{t:?}");
        // the 9700X workstation's three RTX 5060 Ti: one tip for the one Windows setting, not three
        let ti = |n: u32| crate::hw::GpuInfo { name: format!("NVIDIA GeForce RTX 5060 Ti #{n}"), hw_sched: Some(false), ..card.clone() };
        h.gpus = vec![ti(1), ti(2), ti(3)];
        let all: Vec<_> = super::tips(&h, false).into_iter().filter(|x| x.id == "97d9e165").collect();
        assert_eq!(all.len(), 1, "{all:?}");
        assert!(all[0].title.contains('3') && !all[0].title.contains("#1"), "{:?}", all[0]);
        // an RTX 3080 has no frame generation to lose
        h.gpus = vec![crate::hw::GpuInfo { name: "NVIDIA GeForce RTX 3080".into(), hw_sched: Some(false), ..card }];
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "97d9e165"));
    }

    fn g513qy() -> crate::hw::HwInfo {
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.family = 0x19;
        h.cpu.model = 0x50;
        h.cpu.name = "AMD Ryzen 9 5980HX with Radeon Graphics".into();
        h.cpu.socket = "FP6".into();
        h.cpu.mobile = crate::hw::mobile_cpu(&h.cpu.name, &h.cpu.socket);
        h.board.system = "ASUSTeK COMPUTER INC. ROG Strix G513QY_G513QY".into();
        h.board.maker = "ASUSTeK COMPUTER INC.".into();
        h.board.bios_date = "06/09/2021".into();
        h.board.laptop = true;
        let so = "SO-DIMM 笔记本内存条";
        h.memory.modules = vec![ddr4("KF3200C20S4/16G", so, 3200, 3200), ddr4("KF3200C20S4/16G", so, 3200, 3200)];
        h
    }

    /// A desktop with the same kind of parts: Ryzen 9 5950X, DDR4-3600 CL16 kit at 3600.
    fn desktop_5950x() -> crate::hw::HwInfo {
        let mut h = crate::hw::HwInfo::default();
        h.cpu.vendor = "AuthenticAMD".into();
        h.cpu.family = 0x19;
        h.cpu.model = 0x21;
        h.cpu.name = "AMD Ryzen 9 5950X 16-Core Processor".into();
        h.cpu.socket = "AM4".into();
        h.board.maker = "ASUSTeK COMPUTER INC.".into();
        h.board.product = "ROG STRIX X570-E GAMING".into();
        h.board.bios_date = "06/09/2021".into();
        let d = "DIMM 台式机内存条";
        h.memory.modules = vec![ddr4("F4-3600C16D-16GTZNC", d, 2133, 3600), ddr4("F4-3600C16D-16GTZNC", d, 2133, 3600)];
        h
    }

    fn all_text(t: &[super::Tip]) -> String {
        t.iter().map(|x| format!("{} {} {}", x.title, x.detail, x.how.join(" "))).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn laptop_gets_no_bios_tuning() {
        let h = g513qy();
        assert!(h.cpu.mobile);
        let t = super::tips(&h, true);
        let text = all_text(&t);
        for bad in ["PBO", "Precision Boost", "Curve Optimizer", "曲线优化", "DRAM Voltage", "tRFC", "加频", "倍频（", "Ai Tweaker", "主板官网", "30 分钟"] {
            assert!(!text.contains(bad), "laptop tips mention {bad}:\n{text}");
        }
        assert!(!t.iter().any(|x| x.level == "oc" && x.area == "内存"), "{text}");
        // the replacements: the maker's performance modes, cooling, the maker's support site
        let perf = t.iter().find(|x| x.title.contains("性能模式")).expect("performance-mode tip");
        assert!(perf.how[0].contains("华硕") && perf.how[0].contains("Armoury Crate"), "{:?}", perf.how);
        assert!(t.iter().any(|x| x.title.contains("散热")));
        // its 2021 BIOS predates AMD's fixes for Cezanne laptops (bios.rs): that tip replaces the age one
        let bios = t.iter().find(|x| x.id == "f741308e").expect("BIOS fix tip");
        assert_eq!(bios.level, "warn");
        assert!(bios.how[0].contains("华硕官网的服务支持页"), "{:?}", bios.how);
        assert!(!t.iter().any(|x| x.id == "c4c05f1a"));
        // JEDEC 3200 at 3200 is fine, but it isn't XMP
        let mem = t.iter().find(|x| x.level == "good" && x.area == "内存").expect("memory ok");
        assert!(!mem.detail.contains("XMP"), "{}", mem.detail);
        // without the overclock switch there are no oc tips at all
        assert!(!super::tips(&h, false).iter().any(|x| x.level == "oc"));
    }

    #[test]
    fn bios_fix_tips() {
        // the 5950X desktop's 2021 BIOS: before AMD's fixes for Vermeer
        let t = super::tips(&desktop_5950x(), false);
        let fix = t.iter().find(|x| x.id == "f741308e").expect("fix tip");
        assert_eq!(fix.level, "warn");
        assert!(fix.detail.contains("CVE-2023-31315") && fix.detail.contains("CVE-2024-36347"), "{}", fix.detail);
        assert!(fix.how[0].contains("主板官网"), "{:?}", fix.how);
        assert!(!t.iter().any(|x| x.id == "c4c05f1a"));
        // the 8700G PC: AGESA 1.3.0.1d has both
        let mut h = desktop_5950x();
        h.cpu.model = 0x75;
        h.cpu.name = "AMD Ryzen 7 8700G w/ Radeon 780M Graphics".into();
        h.board.agesa = "ComboAm5PI 1.3.0.1d".into();
        h.board.bios_date = "09/03/2026".into();
        assert!(!super::tips(&h, false).iter().any(|x| x.id == "f741308e" || x.id == "c4c05f1a"));
        // only EntrySign missing (AMD rates it medium): info, not a warning
        h.board.agesa = "ComboAm5PI 1.2.0.2b".into();
        h.board.bios_date = "12/20/2024".into();
        let t = super::tips(&h, false);
        let fix = t.iter().find(|x| x.id == "f741308e").expect("fix tip");
        assert_eq!(fix.level, "info");
        assert!(fix.detail.contains("CVE-2024-36347") && !fix.detail.contains("CVE-2023-31315"), "{}", fix.detail);
    }

    #[test]
    fn desktop_keeps_tuning_tips() {
        let t = super::tips(&desktop_5950x(), true);
        let text = all_text(&t);
        assert!(t.iter().any(|x| x.title.contains("PBO")), "{text}");
        assert!(t.iter().any(|x| x.level == "oc" && x.area == "内存" && x.title.contains("DDR4 3600")), "{text}");
        assert!(!t.iter().any(|x| x.title.contains("性能模式") || x.title.contains("笔记本")), "{text}");
        assert!(text.contains("主板官网"), "{text}");
    }

    #[test]
    fn laptop_memory_below_rated_is_not_a_warning() {
        // XMP-rated SO-DIMMs running at JEDEC speed: a desktop would be told to enable XMP
        let mut h = g513qy();
        h.memory.modules = vec![ddr4("KF432S20IBK2/32", "SO-DIMM 笔记本内存条", 3200, 2666), ddr4("KF432S20IBK2/32", "SO-DIMM 笔记本内存条", 3200, 2666)];
        let m = super::tips(&h, false).into_iter().find(|x| x.title.contains("2666")).expect("memory speed tip");
        assert_eq!(m.level, "info");
        assert!(!m.how.iter().any(|s| s.contains("Profile 1")), "{:?}", m.how);
        h.board.laptop = false;
        h.cpu.mobile = false;
        let m = super::tips(&h, false).into_iter().find(|x| x.title.contains("2666")).unwrap();
        // the rating is SMBIOS's (the part number isn't decoded): the platform may be the limit
        assert_eq!(m.level, "info");
        h.memory.modules = vec![ddr4("F4-3600C16D-16GTZNC", "DIMM", 3600, 2666), ddr4("F4-3600C16D-16GTZNC", "DIMM", 3600, 2666)];
        let m = super::tips(&h, false).into_iter().find(|x| x.title.contains("2666")).unwrap();
        assert_eq!(m.level, "warn");
    }

    #[test]
    fn mobile_intel_and_mini_pc() {
        // Raptor Lake-HX shares model 0xB7 with the desktop i9s, but isn't affected by Vmin shift
        let mut h = intel(0xB7, "13th Gen Intel(R) Core(TM) i9-13980HX", "0x11F");
        h.cpu.mobile = true;
        h.board.laptop = true;
        h.ring0.power = Some(crate::msr::PowerInfo { pl1: Some(4095.0), pl1_on: true, pl2: Some(4095.0), pl2_on: true, ..Default::default() });
        let t = super::tips(&h, true);
        assert!(!t.iter().any(|x| x.title.contains("微码") || x.title.contains("13/14 代酷睿")), "{}", all_text(&t));
        let p = t.iter().find(|x| x.title.contains("功耗墙")).expect("power tip");
        assert_eq!(p.level, "info");
        assert!(p.how.is_empty());
        // i9-8950HK ends in K, but it's a laptop chip
        let mut h = intel(0x9E, "Intel(R) Core(TM) i9-8950HK CPU @ 2.90GHz", "0xF4");
        h.cpu.mobile = true;
        assert!(!super::tips(&h, true).iter().any(|x| x.title.contains("不锁倍频")));
        // a mini PC (not a laptop) with a laptop Ryzen: no PBO or memory overclocking either
        let mut h = g513qy();
        h.board.laptop = false;
        let t = super::tips(&h, true);
        assert!(!t.iter().any(|x| x.title.contains("PBO") || (x.level == "oc" && x.area == "内存") || x.title.contains("性能模式")), "{}", all_text(&t));
    }

    #[test]
    fn makers() {
        let mut h = crate::hw::HwInfo::default();
        for (sys, name) in [
            ("LENOVO 82JW", Some("联想")),
            ("HP OMEN by HP Laptop 16-b0xxx", Some("惠普")),
            ("Micro-Star International Co., Ltd. Raider GE76", Some("微星")),
            ("Dell Inc. Alienware m15 R6", Some("戴尔")),
            ("Acer Predator PH315-54", Some("宏碁")),
            ("CHIPSET TEST", None), // "HP" only as a whole word
            ("", None),
        ] {
            h.board.system = sys.into();
            // (control software, support site), both starting with the maker's name
            let got = super::laptop_maker(&h);
            assert_eq!(got.map(|x| x.0.split("的控制软件").next().unwrap()), name, "{sys}");
            assert_eq!(got.map(|x| x.1.split("官网").next().unwrap()), name, "{sys}");
        }
    }

    #[test]
    fn parts() {
        assert_eq!(decode_part("F4-3600C16D-16GTZNC"), Some((3600, Some(16))));
        assert_eq!(decode_part("F5-6000J3038F16GX2-TZ5RK"), Some((6000, Some(30))));
        assert_eq!(decode_part("KF436C17BBK2/16"), Some((3600, Some(17))));
        assert_eq!(decode_part("KF560C36BBEK2-32"), Some((6000, Some(36))));
        assert_eq!(decode_part("CMK16GX4M2B3200C16"), Some((3200, Some(16))));
        assert_eq!(decode_part("CMH32GX5M2B6000C30"), Some((6000, Some(30))));
        assert_eq!(decode_part("BL2K8G36C16U4B"), Some((3600, Some(16))));
        assert_eq!(decode_part("CP2K16G56C46U5"), Some((5600, Some(46))));
        assert_eq!(decode_part("AX4U360016G18I-ST50"), Some((3600, Some(18))));
        assert_eq!(decode_part("AX5U6000C3016G-DTLABRBK"), Some((6000, Some(30))));
        assert_eq!(decode_part("MLX5C680BGGP16G"), Some((6800, None)));
        assert_eq!(decode_part("ML"), None);
        assert_eq!(decode_part("JHE6800U3416JGRGB"), Some((6800, Some(34))));
        assert_eq!(decode_part("JHE6800"), None);
        assert_eq!(decode_part("JHE"), None);
        assert_eq!(decode_part("TEAMGROUP-UD4-3600"), Some((3600, None)));
        assert_eq!(decode_part("TF3D416G3600HC18JDC01"), Some((3600, Some(18))));
        assert_eq!(decode_part("M378A1K43DB2-CTD"), None);
        assert_eq!(decode_part(""), None);
    }
}
