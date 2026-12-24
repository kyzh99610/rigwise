//! The gentle memory test (`stress::memory` with `gentle`): the same patterns for a PC that must not
//! get hot, such as a test bench with a small cooler.
//!
//! The full test loads every logical processor, and most of them only wait for the same two memory
//! channels: that heats the CPU, not the test. Here two threads move whole cache lines, write past
//! the caches (non-temporal stores, so what is read back comes from the modules) and rest between
//! blocks for as long as the CPU or a module is warm. A last pattern leaves the data alone for a
//! while before it is read, which costs no CPU time at all.
//! It finds less than the full test: fewer rows are open at once and the memory controller stays cool.

use std::arch::x86_64::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::sensors::Snapshot;
use crate::stress::{MemError, PATTERNS, Region, STOP, note_error};

pub const THREADS: usize = 2;
/// the full test's patterns, then the one that waits
pub const COUNT: usize = PATTERNS.len() + 1;
const HOLD_NAME: &str = tk!("静置保持");
/// how long the last pattern leaves the data alone
pub const HOLD: Duration = Duration::from_secs(30);

/// Bytes between two rests: a few milliseconds of work, and more than any single core's own caches.
const BLOCK: usize = 64 << 20;
const LINE: usize = 64;

pub fn pattern_name(i: usize) -> &'static str {
    PATTERNS.get(i).copied().unwrap_or(HOLD_NAME)
}

// ------------------------------------------------------------------ pace

/// Rest per unit of work, at most: 1/13 of the time working.
const REST_MAX: u32 = 12;
/// Without a temperature to go by: half of the time.
pub const REST_BLIND: u32 = 1;
/// Modules: JEDEC's normal range ends at 85 °C.
const DIMM_WARM: f64 = 75.0;

/// (hottest CPU reading, where that CPU starts to throttle, hottest memory module)
pub fn temperatures(s: &Snapshot) -> (Option<f64>, Option<f64>, Option<f64>) {
    let max = |it: &mut dyn Iterator<Item = f64>| it.filter(|t| t.is_finite()).fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
    let cpu = |k: &str| matches!(k, "cpu_temp" | "cpu_tctl" | "cpu_t_max");
    (
        max(&mut s.readings.iter().filter(|r| cpu(&r.key)).map(|r| r.value)),
        s.readings.iter().filter(|r| cpu(&r.key)).find_map(|r| r.throttle),
        // the PMIC voltages share the prefix
        max(&mut s.readings.iter().filter(|r| r.key.starts_with("dimm_") && r.unit == "°C").map(|r| r.value)),
    )
}

/// The rest for the next second: longer while the CPU is within 15 °C of throttling (within 10 °C: at
/// once much longer) or a module is warm, shorter once both are 5 °C below that.
pub fn next_rest(rest: u32, cpu: Option<f64>, throttle: Option<f64>, dimm: Option<f64>) -> u32 {
    let Some(cpu) = cpu else {
        // the modules alone can only slow it down: how hot the CPU is stays unknown
        return if dimm.is_some_and(|t| t >= DIMM_WARM) { (rest + 1).min(REST_MAX) } else { rest.max(REST_BLIND) };
    };
    let warm = throttle.unwrap_or(95.0) - 15.0;
    if cpu >= warm + 5.0 {
        (rest + 3).min(REST_MAX)
    } else if cpu >= warm || dimm.is_some_and(|t| t >= DIMM_WARM) {
        (rest + 1).min(REST_MAX)
    } else if cpu < warm - 5.0 && dimm.is_none_or(|t| t < DIMM_WARM - 5.0) {
        rest.saturating_sub(1)
    } else {
        rest
    }
}

/// Share of the time spent working, in percent.
pub fn duty(rest: u32) -> u32 {
    100 / (1 + rest)
}

/// Sleeps in short steps; false when the test was stopped meanwhile.
fn pause(d: Duration) -> bool {
    let end = Instant::now() + d;
    loop {
        if STOP.load(Ordering::Relaxed) {
            return false;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(200)));
    }
}

// ------------------------------------------------------------------ data, one cache line at a time

type Line = [__m128i; 4];

fn line(w: [u64; 8]) -> Line {
    // SAFETY: both are 64 bytes of plain integers
    unsafe { std::mem::transmute(w) }
}

fn words(l: Line) -> [u64; 8] {
    // SAFETY: as above
    unsafe { std::mem::transmute(l) }
}

/// What a block holds, line after line. The same start gives the same lines again for the check.
trait Lines {
    fn next(&mut self) -> Line;
}

/// The same line everywhere.
struct Fixed(Line);
impl Lines for Fixed {
    #[inline(always)]
    fn next(&mut self) -> Line {
        self.0
    }
}

/// Every word its own address, XOR a salt per round.
struct Address {
    at: Line,
    salt: __m128i,
}
impl Address {
    fn new(addr: u64, salt: u64) -> Self {
        Address { at: line(std::array::from_fn(|k| addr + k as u64 * 8)), salt: unsafe { _mm_set1_epi64x(salt as i64) } }
    }
}
impl Lines for Address {
    #[inline(always)]
    fn next(&mut self) -> Line {
        // SAFETY: SSE2 is part of x86-64
        unsafe {
            let out = self.at.map(|v| _mm_xor_si128(v, self.salt));
            let step = _mm_set1_epi64x(LINE as i64);
            self.at = self.at.map(|v| _mm_add_epi64(v, step));
            out
        }
    }
}

/// Eight xorshift generators side by side.
struct Random(Line);
impl Random {
    fn new(seed: u64) -> Self {
        // splitmix64 spreads neighbouring seeds; xorshift must not start at 0
        let mix = |x: u64| {
            let x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let x = (x ^ x >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
            (x ^ x >> 31) | 1
        };
        Random(line(std::array::from_fn(|k| mix(seed.wrapping_mul(8).wrapping_add(k as u64 + 1)))))
    }
}
impl Lines for Random {
    #[inline(always)]
    fn next(&mut self) -> Line {
        // SAFETY: SSE2 is part of x86-64
        unsafe {
            self.0 = self.0.map(|x| {
                let x = _mm_xor_si128(x, _mm_slli_epi64::<13>(x));
                let x = _mm_xor_si128(x, _mm_srli_epi64::<7>(x));
                _mm_xor_si128(x, _mm_slli_epi64::<17>(x))
            });
        }
        self.0
    }
}

// ------------------------------------------------------------------ write and check
// SAFETY of the four below: `p` points to `lines` whole cache lines, aligned to 64 bytes, that
// nothing else uses. Reads are volatile, so the compiler can't answer them from what it wrote.

#[inline(always)]
unsafe fn load(p: *const __m128i) -> Line {
    unsafe { std::array::from_fn(|k| std::ptr::read_volatile(p.add(k))) }
}

#[inline(always)]
unsafe fn store(p: *mut __m128i, l: Line) {
    unsafe {
        for (k, v) in l.into_iter().enumerate() {
            _mm_stream_si128(p.add(k), v);
        }
    }
}

#[inline(always)]
fn differs(a: &Line, b: &Line) -> bool {
    // SAFETY: SSE2 is part of x86-64
    unsafe {
        let x = |k: usize| _mm_xor_si128(a[k], b[k]);
        let any = _mm_or_si128(_mm_or_si128(x(0), x(1)), _mm_or_si128(x(2), x(3)));
        _mm_movemask_epi8(_mm_cmpeq_epi32(any, _mm_setzero_si128())) != 0xFFFF
    }
}

/// `bad(word index, expected, read)`. The words are the ones that were compared, not read again:
/// a second read may well be right.
#[cold]
fn report(at: usize, got: Line, want: Line, bad: &mut dyn FnMut(usize, u64, u64)) {
    for (k, (g, w)) in words(got).into_iter().zip(words(want)).enumerate() {
        if g != w {
            bad(at * 8 + k, w, g);
        }
    }
}

unsafe fn fill(p: *mut u64, lines: usize, mut data: impl Lines) {
    let p = p as *mut __m128i;
    for i in 0..lines {
        unsafe { store(p.add(i * 4), data.next()) };
    }
    unsafe { _mm_sfence() };
}

unsafe fn check(p: *const u64, lines: usize, mut data: impl Lines, bad: &mut dyn FnMut(usize, u64, u64)) {
    let p = p as *const __m128i;
    for i in 0..lines {
        let (want, got) = (data.next(), unsafe { load(p.add(i * 4)) });
        if differs(&got, &want) {
            report(i, got, want, bad);
        }
    }
}

/// Reads `from` and writes `to` in its place, upwards or downwards.
unsafe fn turn(p: *mut u64, lines: usize, from: u64, to: u64, down: bool, bad: &mut dyn FnMut(usize, u64, u64)) {
    let p = p as *mut __m128i;
    let (from, to) = (line([from; 8]), line([to; 8]));
    for n in 0..lines {
        let i = if down { lines - 1 - n } else { n };
        let got = unsafe { load(p.add(i * 4)) };
        if differs(&got, &from) {
            report(i, got, from, bad);
        }
        unsafe { store(p.add(i * 4), to) };
    }
    unsafe { _mm_sfence() };
}

// ------------------------------------------------------------------ one pattern over one region

/// Fill and check one region with one pattern, like `stress::sweep`: the bytes verified and whether
/// the whole region was checked (false when a stop cut it short). `rest` is read before every block,
/// `hold` is the last pattern's wait.
#[allow(clippy::too_many_arguments)]
pub fn sweep(r: &Region, pattern: usize, pass: u64, tid: u64, errs: &Mutex<Vec<MemError>>, count: &AtomicU64, rest: &AtomicU32, hold: Duration) -> (u64, bool) {
    let total = r.len * 8 / LINE; // whole lines
    let per = BLOCK / LINE;
    let blocks = total.div_ceil(per);
    let mut checked = 0u64;
    // runs `f(block number, its first word, its lines)` over all blocks, with a rest after each
    let each = |down: bool, f: &mut dyn FnMut(u64, *mut u64, usize)| -> bool {
        for n in 0..blocks {
            if STOP.load(Ordering::Relaxed) {
                return false;
            }
            let b = if down { blocks - 1 - n } else { n };
            let first = b * per;
            let t = Instant::now();
            f(b as u64, unsafe { r.p.add(first * 8) }, per.min(total - first));
            if !pause(t.elapsed() * rest.load(Ordering::Relaxed)) {
                return false;
            }
        }
        true
    };
    let name = pattern_name(pattern);
    // word index within the block at `p` -> the error list
    let bad = |p: *mut u64, i: usize, want: u64, got: u64| note_error(errs, count, p as u64 + i as u64 * 8, want, got, name);
    let bytes = (total * LINE) as u64;
    match pattern {
        0 => {
            let salt = pass.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            if !each(false, &mut |_, p, n| unsafe { fill(p, n, Address::new(p as u64, salt)) })
                || !each(false, &mut |_, p, n| unsafe { check(p, n, Address::new(p as u64, salt), &mut |i, w, g| bad(p, i, w, g)) })
            {
                return (checked, false);
            }
            checked += bytes;
        }
        2 => {
            let a = words(Random::new(pass ^ 0xA5A5_5A5A_1234_8765).next())[0];
            if !each(false, &mut |_, p, n| unsafe { fill(p, n, Fixed(line([a; 8]))) }) {
                return (checked, false);
            }
            for (from, to, down) in [(a, !a, false), (!a, a, true)] {
                if !each(down, &mut |_, p, n| unsafe { turn(p, n, from, to, down, &mut |i, w, g| bad(p, i, w, g)) }) {
                    return (checked, false);
                }
                checked += bytes;
            }
        }
        3 => {
            let a = 1u64 << (pass % 64);
            let l = line([a, !a, a, !a, a, !a, a, !a]);
            if !each(false, &mut |_, p, n| unsafe { fill(p, n, Fixed(l)) })
                || !each(false, &mut |_, p, n| unsafe { check(p, n, Fixed(l), &mut |i, w, g| bad(p, i, w, g)) })
            {
                return (checked, false);
            }
            checked += bytes;
        }
        // random data, and the same again with a wait before the check
        _ => {
            let seed = |b: u64| (pass * COUNT as u64 + pattern as u64) << 40 ^ tid << 32 ^ b;
            if !each(false, &mut |b, p, n| unsafe { fill(p, n, Random::new(seed(b))) })
                || (pattern >= PATTERNS.len() && !pause(hold))
                || !each(false, &mut |b, p, n| unsafe { check(p, n, Random::new(seed(b)), &mut |i, w, g| bad(p, i, w, g)) })
            {
                return (checked, false);
            }
            checked += bytes;
        }
    }
    (checked, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(64))]
    #[derive(Clone, Copy)]
    struct Aligned(#[allow(dead_code)] [u64; 8]);

    /// Each kernel finds a flipped bit, once, with its place and both values, and nothing else.
    #[test]
    fn a_flipped_bit_is_found() {
        const N: usize = 4096; // lines
        let mut buf = vec![Aligned([0; 8]); N];
        let p = buf.as_mut_ptr() as *mut u64;
        let at = 8 * 1234 + 5;
        let flip = |bit: u32| unsafe {
            let g = std::ptr::read_volatile(p.add(at)) ^ 1 << bit;
            std::ptr::write_volatile(p.add(at), g);
            g
        };
        let mut found: Vec<(usize, u64, u64)> = vec![];
        macro_rules! both {
            ($data:expr, $bit:expr) => {{
                found.clear();
                unsafe {
                    fill(p, N, $data);
                    check(p, N, $data, &mut |i, w, g| found.push((i, w, g)));
                }
                assert!(found.is_empty(), "{found:?}");
                let g = flip($bit);
                unsafe { check(p, N, $data, &mut |i, w, g| found.push((i, w, g))) };
                assert_eq!(found, [(at, g ^ 1 << $bit, g)]);
            }};
        }
        both!(Address::new(p as u64, 0x1234_5678_9ABC_DEF0), 0);
        both!(Random::new(7), 63);
        both!(Fixed(line([1, !1, 1, !1, 1, !1, 1, !1])), 31);
        for down in [false, true] {
            found.clear();
            unsafe { fill(p, N, Fixed(line([5; 8]))) };
            let g = flip(9);
            unsafe { turn(p, N, 5, !5, down, &mut |i, w, g| found.push((i, w, g))) };
            assert_eq!(found, [(at, 5, g)]);
            // and left the other value everywhere, over the bad word too
            found.clear();
            unsafe { check(p, N, Fixed(line([!5; 8])), &mut |i, w, g| found.push((i, w, g))) };
            assert!(found.is_empty(), "{found:?}");
        }
    }

    /// Words differ from their neighbours and between seeds, and none stays at 0.
    #[test]
    fn random_lines_differ() {
        let take = |seed: u64| {
            let mut r = Random::new(seed);
            (0..64).flat_map(|_| words(r.next())).collect::<Vec<u64>>()
        };
        let mut all: Vec<u64> = (0..16).flat_map(take).collect();
        assert_eq!(take(3), take(3));
        assert!(all.iter().all(|w| *w != 0));
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
        let ones: u32 = all.iter().map(|w| w.count_ones()).sum();
        assert!((0.48..0.52).contains(&(ones as f64 / (n as f64 * 64.0))), "{ones} bits set");
    }

    #[test]
    fn rests_when_warm() {
        // Ryzen, throttles at 95: warm from 80, cool again below 75
        assert_eq!(next_rest(0, Some(80.0), Some(95.0), Some(50.0)), 1);
        assert_eq!(next_rest(0, Some(85.0), Some(95.0), Some(50.0)), 3);
        assert_eq!(next_rest(3, Some(77.0), Some(95.0), Some(50.0)), 3);
        assert_eq!(next_rest(3, Some(70.0), Some(95.0), None), 2);
        assert_eq!(next_rest(0, Some(60.0), None, None), 0);
        assert_eq!(next_rest(REST_MAX, Some(99.0), Some(95.0), None), REST_MAX);
        // a warm module counts too, whatever the CPU says
        assert_eq!(next_rest(2, Some(50.0), Some(95.0), Some(76.0)), 3);
        assert_eq!(next_rest(2, None, None, Some(76.0)), 3);
        // no CPU temperature: never faster than half of the time
        assert_eq!(next_rest(0, None, None, None), REST_BLIND);
        assert_eq!(next_rest(4, None, None, Some(40.0)), 4);
        assert_eq!((duty(0), duty(1), duty(REST_MAX)), (100, 50, 7));
    }

    /// Speed of each pattern on two threads with 2 GB each: how long a round takes.
    #[test]
    #[ignore]
    fn live_gentle_speed() {
        const GB: usize = 1 << 30;
        let rest = AtomicU32::new(std::env::var("RIGWISE_REST").ok().and_then(|x| x.parse().ok()).unwrap_or(0));
        let (errs, count) = (Mutex::new(vec![]), AtomicU64::new(0));
        let mut bufs: Vec<Vec<Aligned>> = (0..THREADS).map(|_| vec![Aligned([1; 8]); 2 * GB / 64]).collect();
        let regions: Vec<Region> = bufs.iter_mut().map(|b| Region { p: b.as_mut_ptr() as *mut u64, len: b.len() * 8 }).collect();
        for pat in 0..COUNT {
            let t = Instant::now();
            std::thread::scope(|s| {
                for (i, r) in regions.iter().enumerate() {
                    let (errs, count, rest) = (&errs, &count, &rest);
                    s.spawn(move || assert!(sweep(r, pat, 1, i as u64, errs, count, rest, Duration::from_secs(1)).1));
                }
            });
            // passes over the memory, reads and writes counted alike
            let moved = if pat == 2 { 5 } else { 2 } * 2 * THREADS;
            println!("{}: {:.2} s, {:.1} GB/s", pattern_name(pat), t.elapsed().as_secs_f64(), moved as f64 * GB as f64 / 1e9 / t.elapsed().as_secs_f64());
        }
        assert_eq!(count.load(Ordering::Relaxed), 0, "{:?}", errs.lock().unwrap().first());
    }
}
