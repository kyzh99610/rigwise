//! Real CPU clock, measured instead of estimated.
//!
//! Task Manager's "Speed" is "% Processor Performance" × base clock, which is often wrong on recent
//! Windows builds and on hybrid CPUs. Here a thread is pinned to each logical processor and runs a chain
//! of dependent register adds (exactly one per clock cycle on every x86 core); adds done ÷ time spent =
//! the clock that core really runs at. The thread's own cycle time is used, so time-slicing with other
//! busy threads (e.g. during a stress test) doesn't skew the result.

use serde::Serialize;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Debug, Default)]
pub struct Lp {
    /// Windows logical processor number (group × 64 + bit)
    pub id: u32,
    pub group: u16,
    pub bit: u8,
    /// physical core number
    pub core: u32,
    /// "P" / "E" on hybrid CPUs, "" otherwise
    pub kind: String,
}

/// Every logical processor with its core and core type.
pub fn logical() -> Vec<Lp> {
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let mut len = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
    if len == 0 {
        return vec![];
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let p = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(p), &mut len) }.is_err() {
        return vec![];
    }
    let base = buf.as_ptr() as *const u8;
    let mut off = 0usize;
    let mut cores: Vec<(u8, Vec<(u16, u8)>)> = vec![];
    while off + 8 <= len as usize {
        let rec = unsafe { &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if rec.Size == 0 {
            break;
        }
        let pr = unsafe { &rec.Anonymous.Processor };
        let masks = unsafe { std::slice::from_raw_parts(pr.GroupMask.as_ptr(), pr.GroupCount.max(1) as usize) };
        let mut lps = vec![];
        for m in masks {
            for b in 0..64u8 {
                if m.Mask >> b & 1 == 1 {
                    lps.push((m.Group, b));
                }
            }
        }
        cores.push((pr.EfficiencyClass, lps));
        off += rec.Size as usize;
    }
    let top = cores.iter().map(|c| c.0).max().unwrap_or(0);
    let hybrid = cores.iter().any(|c| c.0 != top);
    let mut out = vec![];
    for (ci, (class, lps)) in cores.iter().enumerate() {
        for (g, b) in lps {
            out.push(Lp {
                id: *g as u32 * 64 + *b as u32,
                group: *g,
                bit: *b,
                core: ci as u32,
                kind: if !hybrid { String::new() } else if *class == top { "P".into() } else { "E".into() },
            });
        }
    }
    out.sort_by_key(|l| l.id);
    out
}

#[allow(unused_unsafe)]
fn rdtsc() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe { std::arch::x86_64::_rdtsc() }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        0
    }
}

/// Time-stamp counter rate (constant on every CPU of the last 15 years).
pub fn tsc_hz() -> f64 {
    static HZ: OnceLock<f64> = OnceLock::new();
    *HZ.get_or_init(|| {
        let t = Instant::now();
        let c = rdtsc();
        std::thread::sleep(Duration::from_millis(80));
        let (c2, e) = (rdtsc(), t.elapsed().as_secs_f64());
        if e > 0.0 { (c2 - c) as f64 / e } else { 0.0 }
    })
}

const ADDS_PER_ITER: u64 = 128;

/// `iters` × 128 dependent adds: exactly that many clock cycles on any modern x86 core.
#[cfg(target_arch = "x86_64")]
#[inline(never)]
pub fn chain(iters: u64) -> u64 {
    let mut x: u64 = 0;
    let mut n = iters.max(1);
    unsafe {
        std::arch::asm!(
            "2:",
            ".rept 128",
            "add {x}, {one}",
            ".endr",
            "dec {n}",
            "jnz 2b",
            x = inout(reg) x,
            one = in(reg) 1u64,
            n = inout(reg) n,
            options(nomem, nostack),
        );
    }
    let _ = n;
    x
}

#[cfg(not(target_arch = "x86_64"))]
pub fn chain(iters: u64) -> u64 {
    std::hint::black_box(iters)
}

fn thread_cycles() -> u64 {
    let mut c = 0u64;
    unsafe {
        let _ = windows::Win32::System::WindowsProgramming::QueryThreadCycleTime(windows::Win32::System::Threading::GetCurrentThread(), &mut c);
    }
    c
}

/// Clock (MHz) of the core the calling thread runs on right now, over roughly `ms` milliseconds.
pub fn probe(ms: u64) -> Option<f64> {
    let hz = tsc_hz();
    if hz <= 0.0 {
        return None;
    }
    // ramp the core up first (boost takes a few ms to kick in)
    let warm = Instant::now();
    while warm.elapsed() < Duration::from_millis(3) {
        std::hint::black_box(chain(2000));
    }
    // size the run from a quick estimate
    let t = Instant::now();
    std::hint::black_box(chain(4000));
    let est = (4000 * ADDS_PER_ITER) as f64 / t.elapsed().as_secs_f64().max(1e-7);
    let iters = ((est * ms as f64 / 1000.0) / ADDS_PER_ITER as f64).max(1000.0) as u64;
    let (c0, w0) = (thread_cycles(), Instant::now());
    std::hint::black_box(chain(iters));
    let (c1, wall) = (thread_cycles(), w0.elapsed().as_secs_f64());
    let adds = (iters * ADDS_PER_ITER) as f64;
    let by_wall = adds / wall.max(1e-7) / 1e6;
    let ran = (c1.saturating_sub(c0)) as f64 / hz;
    let by_cycles = if ran > 0.0 { adds / ran / 1e6 } else { 0.0 };
    // not interrupted: wall time is exact; otherwise only count the time this thread actually ran
    let mhz = if by_cycles <= 0.0 || by_wall >= by_cycles * 0.93 { by_wall } else { by_cycles };
    (mhz > 100.0 && mhz < 12000.0).then_some(mhz)
}

/// Pin the current thread to one logical processor.
pub fn pin(lp: &Lp) -> bool {
    use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    let a = GROUP_AFFINITY { Mask: 1usize << lp.bit, Group: lp.group, Reserved: [0; 3] };
    let ok = unsafe { SetThreadGroupAffinity(GetCurrentThread(), &a, None) }.as_bool();
    if ok {
        std::thread::yield_now();
    }
    ok
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CoreClock {
    pub id: u32,
    pub core: u32,
    pub kind: String,
    pub mhz: u32,
}

/// The highest clock measured per core type ("P", "E", "" on CPUs with one type) since RigWise
/// started, by the hardware read and the live monitor. One read alone says little about the top
/// clocks: the board picks the turbo ratio by how many cores are busy, and the hardware read at
/// start shares the CPU with the start-up scans (13900KS, 2026-12-17, not elevated: E-cores 4.3 GHz,
/// the all-core ratio, while the scans ran; 4.6 GHz, the 1–3-core ratio, when idle; P-cores
/// 5377 / 5464 MHz).
static PEAK: std::sync::Mutex<Vec<(String, u32)>> = std::sync::Mutex::new(Vec::new());

/// Notes a measured clock for `peak`.
pub fn note_peak(kind: &str, mhz: u32) {
    if let Ok(mut p) = PEAK.lock() {
        match p.iter_mut().find(|(k, _)| k == kind) {
            Some((_, m)) => *m = (*m).max(mhz),
            None => p.push((kind.to_string(), mhz)),
        }
    }
}

/// The highest clock measured on this core type since start (0: none yet).
pub fn peak(kind: &str) -> u32 {
    PEAK.lock().ok().and_then(|p| p.iter().find(|(k, _)| k == kind).map(|(_, m)| *m)).unwrap_or(0)
}

/// Measure every logical processor in turn (about 15 ms each).
pub fn measure_all(ms: u64) -> Vec<CoreClock> {
    let lps = logical();
    std::thread::spawn(move || {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
        lps.iter()
            .filter_map(|lp| {
                if !pin(lp) {
                    return None;
                }
                let m = probe(ms)?;
                note_peak(&lp.kind, m.round() as u32);
                Some(CoreClock { id: lp.id, core: lp.core, kind: lp.kind.clone(), mhz: m.round() as u32 })
            })
            .collect()
    })
    .join()
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn live_cross_check() {
        // LP 2 (a P-core) and the first E-core on hybrid Intel (LP 16 on a 13900KS), otherwise the
        // last logical processor: a 16-thread Ryzen 7 8700G has no LP 16
        let lps = super::logical();
        let other = lps.iter().find(|l| l.kind != lps[0].kind).or(lps.last()).map(|l| l.id).unwrap();
        for target in [2u32.min(other), other] {
            let lp = lps.iter().find(|l| l.id == target).cloned().unwrap();
            let h = std::thread::spawn(move || {
                super::pin(&lp);
                let t = std::time::Instant::now();
                let mut m = vec![];
                while t.elapsed().as_millis() < 1500 {
                    m.push(super::probe(50).unwrap_or(0.0));
                }
                m.iter().sum::<f64>() / m.len() as f64
            });
            let mut q = crate::pdh::Query::new().unwrap();
            q.add("p", &format!(r"\Processor Information(0,{target})\% Processor Performance"));
            q.add("f", r"\Processor Information(_Total)\Processor Frequency");
            std::thread::sleep(std::time::Duration::from_millis(300));
            q.collect();
            std::thread::sleep(std::time::Duration::from_millis(1000));
            q.collect();
            let pdh = q.value("p").unwrap_or(0.0) * q.value("f").unwrap_or(0.0) / 100.0;
            let ours = h.join().unwrap();
            println!("CPU {target}: chain {ours:.0} MHz, kernel counter {pdh:.0} MHz");
        }
    }

    #[test]
    #[ignore]
    fn live_clocks() {
        println!("tsc = {:.0} MHz", super::tsc_hz() / 1e6);
        let a = super::measure_all(15);
        let b = super::measure_all(120);
        for (c, d) in a.iter().zip(b.iter()) {
            println!("CPU {:>2} core {:>2} {:<1} {} MHz (15ms) / {} MHz (120ms)", c.id, c.core, c.kind, c.mhz, d.mhz);
        }
    }
}
