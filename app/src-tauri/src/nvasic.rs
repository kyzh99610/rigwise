//! "ASIC quality" of NVIDIA cards: the chip's speed value from the factory (Speedo, burnt into its
//! fuses), placed between the lowest and the highest one the driver gives for the model:
//! 100 × (Speedo − min) / (max − min). HWiNFO (8.55 and later) shows the same number under that name.
//!
//! Read-only: NvAPI_Initialize, NvAPI_EnumPhysicalGPUs, NvAPI_GPU_GetBusId and two undocumented GET
//! calls, PerfVfeVarGetInfo (the voltage / frequency equations' variables, the fuses among them)
//! and PerfVfeVarGetControl (their bounds). Nothing here sets a clock, a voltage or a power limit.
//! Ids, layouts and checks are ported from github.com/Panchovix/nvidia-asic-quality
//! (nvidia_asic_quality.py at 77126a9), whose licence follows; also in licenses/nvidia-asic-quality.txt.
//!
//! What it can't tell for sure is an error, never a number: a driver that refuses the structure,
//! a fuse whose version the driver rejects, a value an override replaced or one outside the bounds.
//! Chips known to answer: Blackwell (variable type 0xD), Ada and Ampere (type 7); not the two-die
//! server parts (type 0xE). It is no measure of overclocking headroom, only comparable between
//! cards of one model, and the page says so.
//!
//! MIT License
//!
//! Copyright (c) 2026 panchovix
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use crate::nvapi::{QueryInterface, func, with_qi};
use serde::Serialize;
use std::ffi::c_void;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Asic {
    pub speedo: i64,
    /// the driver's bounds for this model
    pub min: f64,
    pub max: f64,
    /// 0–100
    pub quality: f64,
}

// nvapi_QueryInterface ids
const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const GPU_GET_BUS_ID: u32 = 0x1BE0_B8E5;
const PERF_VFE_VAR_GET_INFO: u32 = 0xB9DA_41D6;
const PERF_VFE_VAR_GET_CONTROL: u32 = 0x5D38_7298;

/// Size, version field (size | version << 16), first entry and entry size of the two structures.
/// Both start with the version and, at 4, a 32-byte mask of the variables in use.
const INFO: Layout = Layout { size: 0x2B_9568, version: 0x2F_9568, base: 0x128, stride: 0x2BC0 };
const CONTROL: Layout = Layout { size: 0x9FC8, version: 0x2_9FC8, base: 0x68, stride: 0xA0 };
struct Layout {
    size: usize,
    version: u32,
    base: usize,
    stride: usize,
}
const MASK: std::ops::Range<usize> = 4..0x24;
/// INFO: number of dies
const DIES: usize = 0x24;
const VARIABLES: usize = 255;

/// Room behind each structure, checked after the call: a driver that writes past the size it was told
/// has another layout than this one.
const GUARD: usize = 64 * 1024;
const GUARD_BYTE: u8 = 0xCD;

/// A zeroed structure with its version filled in, 8-byte aligned, and the guard behind it.
struct Buffer {
    words: Vec<u64>,
    size: usize,
}

impl Buffer {
    fn new(l: &Layout) -> Buffer {
        let mut b = Buffer { words: vec![0; (l.size + GUARD).div_ceil(8)], size: l.size };
        let bytes = b.all();
        bytes[l.size..].fill(GUARD_BYTE);
        bytes[..4].copy_from_slice(&l.version.to_le_bytes());
        b
    }
    fn all(&mut self) -> &mut [u8] {
        // u64 has no padding and any bytes are valid ones
        unsafe { std::slice::from_raw_parts_mut(self.words.as_mut_ptr() as *mut u8, self.words.len() * 8) }
    }
    /// Calls `f` with the structure; its bytes when the driver answered and stayed inside.
    fn fill(&mut self, f: impl FnOnce(*mut c_void) -> i32, what: &str) -> Result<&[u8], String> {
        let status = f(self.words.as_mut_ptr() as *mut c_void);
        let size = self.size;
        let all = self.all();
        if all[size..].iter().any(|b| *b != GUARD_BYTE) {
            return Err(format!("{what} wrote past its structure"));
        }
        if status != 0 { Err(format!("{what} returned {status}")) } else { Ok(&all[..size]) }
    }
}

/// Every NVIDIA card's result by PCI bus. Empty without NVIDIA's driver, and while the driver is being
/// replaced (`nvapi::with_qi`).
pub fn read() -> Vec<(u32, Result<Asic, String>)> {
    with_qi(|qi| unsafe { read_with(qi) }).unwrap_or_default()
}

/// The result for the card on this PCI bus; without a bus number the only card there is.
pub fn of(cards: &[(u32, Result<Asic, String>)], bus: Option<u32>) -> Option<Asic> {
    let card = match bus {
        Some(b) => cards.iter().find(|c| c.0 == b),
        None => cards.first().filter(|_| cards.len() == 1),
    };
    card.and_then(|c| c.1.as_ref().ok().copied())
}

type Handle = *mut c_void;
type Get = unsafe extern "C" fn(Handle, *mut c_void) -> i32;

unsafe fn read_with(qi: QueryInterface) -> Option<Vec<(u32, Result<Asic, String>)>> {
    unsafe {
        let list: unsafe extern "C" fn(*mut Handle, *mut u32) -> i32 = func(qi, ENUM_PHYSICAL_GPUS)?;
        let bus_id: unsafe extern "C" fn(Handle, *mut u32) -> i32 = func(qi, GPU_GET_BUS_ID)?;
        let info: Option<Get> = func(qi, PERF_VFE_VAR_GET_INFO);
        let control: Option<Get> = func(qi, PERF_VFE_VAR_GET_CONTROL);
        // NVAPI_MAX_PHYSICAL_GPUS
        let mut handles = [std::ptr::null_mut(); 64];
        let mut n = 0u32;
        if list(handles.as_mut_ptr(), &mut n) != 0 {
            return None;
        }
        let mut out = vec![];
        for &h in handles.iter().take(n as usize) {
            let mut bus = 0u32;
            if bus_id(h, &mut bus) != 0 {
                continue;
            }
            let r = match (info, control) {
                (Some(i), Some(c)) => card(h, i, c),
                _ => Err("the driver has no PerfVfeVar calls".into()),
            };
            if let Err(e) = &r {
                crate::util::log(&format!("ASIC quality of the NVIDIA card on PCI bus {bus}: not available ({e})"));
            }
            out.push((bus, r));
        }
        Some(out)
    }
}

unsafe fn card(h: Handle, info: Get, control: Get) -> Result<Asic, String> {
    let mut i = Buffer::new(&INFO);
    let i = i.fill(|p| unsafe { info(h, p) }, "PerfVfeVarGetInfo")?;
    let mut c = Buffer::new(&CONTROL);
    // asked for the same variables
    c.all()[MASK].copy_from_slice(&i[MASK]);
    let c = c.fill(|p| unsafe { control(h, p) }, "PerfVfeVarGetControl")?;
    parse(i, c)
}

/// The chip's Speedo and its bounds out of the two structures.
fn parse(info: &[u8], control: &[u8]) -> Result<Asic, String> {
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let f32_at = |b: &[u8], o: usize| f32::from_bits(u32_at(b, o)) as f64;
    if info[DIES] > 1 {
        return Err(format!("{} dies", info[DIES]));
    }
    // the fuse variables: type 0xD (Blackwell) names the fuse by field and version field, type 7 (Ada
    // and older) by the field alone
    let used = (0..VARIABLES).filter(|v| info[MASK.start + v / 8] >> (v % 8) & 1 != 0);
    let speedos: Vec<usize> = used
        .filter(|v| {
            let e = INFO.base + v * INFO.stride;
            let (field, version) = (info[e + 0x654], info[e + 0x655]);
            match u32_at(info, e) {
                0xD => (field, version) == (0x00, 1),
                7 => field == 0x07,
                _ => false,
            }
        })
        .collect();
    let [v] = speedos[..] else { return Err(format!("{} Speedo variables", speedos.len())) };
    let (e, c) = (INFO.base + v * INFO.stride, CONTROL.base + v * CONTROL.stride);
    // the driver read the fuse, and its version is one the equations expect: otherwise the value may be
    // a default
    if info[e + 0x138] == 0 {
        return Err("the fuse wasn't read".into());
    }
    let (fuse_version, check) = (info[e + 0x114] as u32, e + 0x144);
    let (expected, is_mask, enabled) = (info[check] as u32, info[check + 1] != 0, info[check + 2] != 0);
    if enabled && !(if is_mask { expected.checked_shr(fuse_version).unwrap_or(0) & 1 == 1 } else { expected == fuse_version }) {
        return Err(format!("fuse version {fuse_version}, expected {expected:#x}"));
    }
    if info[e + 0x134] != 0 || u32_at(control, c + 0x2C) != 0 {
        return Err("an override replaces the fuse".into());
    }
    let raw = u32_at(info, e + 0x11C);
    let speedo = if info[e + 0x118] != 0 { raw as i32 as i64 } else { raw as i64 };
    let (min, max) = (f32_at(control, c + 4), f32_at(control, c + 8));
    if !(min.is_finite() && max.is_finite() && min < max && (min..=max).contains(&(speedo as f64))) {
        return Err(format!("Speedo {speedo} against bounds {min} to {max}"));
    }
    Ok(Asic { speedo, min, max, quality: 100.0 * (speedo as f64 - min) / (max - min) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two structures with one Speedo variable, as the driver fills them.
    fn card(var: usize, kind: u32, field: (u8, u8), speedo: u32, bounds: (f32, f32)) -> (Vec<u8>, Vec<u8>) {
        let (mut i, mut c) = (vec![0u8; INFO.size], vec![0u8; CONTROL.size]);
        i[DIES] = 1;
        let e = INFO.base + var * INFO.stride;
        i[MASK.start + var / 8] |= 1 << (var % 8);
        i[e..e + 4].copy_from_slice(&kind.to_le_bytes());
        (i[e + 0x654], i[e + 0x655]) = field;
        i[e + 0x11C..e + 0x120].copy_from_slice(&speedo.to_le_bytes());
        i[e + 0x138] = 1;
        // fuse version 1, checked against the mask 0xFF
        (i[e + 0x114], i[e + 0x144], i[e + 0x145], i[e + 0x146]) = (1, 0xFF, 1, 1);
        let k = CONTROL.base + var * CONTROL.stride;
        c[k + 4..k + 8].copy_from_slice(&bounds.0.to_le_bytes());
        c[k + 8..k + 12].copy_from_slice(&bounds.1.to_le_bytes());
        (i, c)
    }
    const RTX_5070: (f32, f32) = (2010.26, 2291.38);

    #[test]
    fn layouts() {
        for l in [&INFO, &CONTROL] {
            assert_eq!(l.base + VARIABLES * l.stride, l.size);
            assert_eq!(l.version as usize & !(7 << 16) | l.size & (7 << 16), l.size);
            assert_eq!(l.size % 8, 0);
        }
    }

    #[test]
    fn known_cards() {
        let q = |(i, c): (Vec<u8>, Vec<u8>)| (parse(&i, &c).unwrap().quality * 10.0).round() / 10.0;
        // the 13900KS's RTX 5070 (driver 621.47, 2026-12-22), and the project's own results
        assert_eq!(q(card(14, 0xD, (0, 1), 2185, RTX_5070)), 62.2);
        assert_eq!(q(card(14, 0xD, (0, 1), 2169, (2010.3, 2291.4))), 56.5);
        assert_eq!(q(card(200, 0xD, (0, 1), 2176, (2054.8, 2287.0))), 52.2);
        // RTX 4090: variable type 7
        assert_eq!(q(card(3, 7, (7, 0), 1903, (1874.4, 2124.3))), 11.4);
        let (i, c) = card(14, 0xD, (0, 1), 2185, RTX_5070);
        let a = parse(&i, &c).unwrap();
        assert_eq!((a.speedo, a.min.round(), a.max.round()), (2185, 2010.0, 2291.0));
    }

    /// Anything doubtful is an error, never a number.
    #[test]
    fn no_guesses() {
        let good = || card(14, 0xD, (0, 1), 2185, RTX_5070);
        let e = INFO.base + 14 * INFO.stride;
        let k = CONTROL.base + 14 * CONTROL.stride;
        let bad = |change: &dyn Fn(&mut Vec<u8>, &mut Vec<u8>)| {
            let (mut i, mut c) = good();
            change(&mut i, &mut c);
            parse(&i, &c).is_err()
        };
        assert!(!bad(&|_, _| {}));
        assert!(bad(&|i, _| i[MASK].fill(0)), "no variables");
        assert!(bad(&|i, _| i[e + 0x654] = 0x18), "another fuse");
        assert!(bad(&|i, _| i[e] = 0xE), "another kind of variable");
        assert!(bad(&|i, _| i[e + 0x138] = 0), "never read");
        assert!(bad(&|i, _| i[e + 0x144] = 0xFD), "a fuse version the driver doesn't expect");
        assert!(bad(&|i, _| i[e + 0x114] = 200), "a fuse version past the mask");
        assert!(bad(&|i, _| i[e + 0x134] = 1) && bad(&|_, c| c[k + 0x2C] = 1), "overridden");
        assert!(bad(&|i, _| i[DIES] = 2), "two dies");
        assert!(bad(&|_, c| c.fill(0)), "no bounds");
        assert!(bad(&|_, c| c[k + 8..k + 12].copy_from_slice(&f32::NAN.to_le_bytes())));
        for speedo in [0u32, 2000, 2300, u32::MAX] {
            assert!(bad(&|i, _| i[e + 0x11C..e + 0x120].copy_from_slice(&speedo.to_le_bytes())), "{speedo}");
        }
        // two variables that both claim to be it
        let (mut i, c) = good();
        let (other, _) = card(20, 0xD, (0, 1), 2100, RTX_5070);
        let o = INFO.base + 20 * INFO.stride;
        i[o..o + INFO.stride].copy_from_slice(&other[o..o + INFO.stride]);
        i[MASK.start + 2] |= 1 << 4;
        assert!(parse(&i, &c).is_err());
    }

    #[test]
    fn a_driver_that_writes_too_much() {
        let l = Layout { size: 64, version: 0x1_0040, base: 0, stride: 0 };
        assert_eq!(Buffer::new(&l).fill(|_| 0, "x").unwrap()[..4], 0x1_0040u32.to_le_bytes());
        assert!(Buffer::new(&l).fill(|_| -9, "x").unwrap_err().contains("-9"));
        assert!(Buffer::new(&l).fill(|p| unsafe { (p as *mut u8).add(64).write(0); 0 }, "x").is_err());
    }

    #[test]
    fn cards_by_bus() {
        let a = Asic { speedo: 2185, min: 2010.0, max: 2291.0, quality: 62.0 };
        let two = [(1, Ok(a)), (5, Err("x".to_string()))];
        assert_eq!((of(&two, Some(1)), of(&two, Some(5)), of(&two, Some(9)), of(&two, None)), (Some(a), None, None, None));
        assert_eq!((of(&two[..1], None), of(&[], None)), (Some(a), None));
    }

    /// cargo test --lib live_asic -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_asic() {
        println!("elevated: {}", crate::util::is_admin());
        for _ in 0..3 {
            let t = std::time::Instant::now();
            for (bus, r) in read() {
                println!("bus {bus:02x}: {r:?} ({:.1} ms)", t.elapsed().as_secs_f64() * 1000.0);
            }
        }
    }
}
