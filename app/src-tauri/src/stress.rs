//! Stability tests.
//! CPU: every logical processor runs fixed floating-point (FMA) and integer workloads and checks each
//! result against a reference computed at the start; a single mismatch means the CPU is not stable at its
//! current clocks / voltage. The real clock of every core under load is measured as it runs.
//! Memory: fills free RAM with test patterns (address, random data, moving inversions, walking bits)
//! and reads it back; every flipped bit is recorded. memgentle.rs does the same without the heat.

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

use crate::{clock, memgentle, sensors, util};

pub static STOP: AtomicBool = AtomicBool::new(false);

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Worker {
    pub id: u32,
    pub core: u32,
    pub kind: String,
    pub iters: u64,
    pub errors: u64,
    pub mhz: Option<u32>,
    pub mhz_min: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct MemError {
    pub addr: String,
    pub expected: String,
    pub got: String,
    pub bits: String,
    pub pattern: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct MemState {
    pub size: u64,
    pub locked: bool,
    pub passes: u64,
    pub tested: u64,
    pub pattern: String,
    pub errors: Vec<MemError>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Status {
    /// cpu | mem
    pub kind: String,
    pub running: bool,
    pub elapsed: u64,
    pub total: u64,
    pub errors: u64,
    pub workers: Vec<Worker>,
    pub mem: Option<MemState>,
    pub message: String,
    pub verdict: String,
    /// how the run ended, for the window's colour: "pass" (finished, no error), "fail" (errors
    /// found), "incomplete" (stopped before a first full round, so no verdict) or "error" (the
    /// test itself couldn't run: no memory, a test thread that died). Empty while it runs.
    pub outcome: String,
}

/// The verdict of a run without errors: "pass" only when every thread finished at least one full
/// round and none of them died.
/// Rounds every thread has finished: the fewest of any thread (none without threads).
fn full_rounds(per_thread: &[AtomicU64]) -> u64 {
    per_thread.iter().map(|p| p.load(Ordering::Relaxed)).min().unwrap_or(0)
}

fn clean_outcome(died: usize, done_rounds: bool) -> &'static str {
    if died > 0 {
        "error"
    } else if !done_rounds {
        "incomplete"
    } else {
        "pass"
    }
}

// ------------------------------------------------------------------ CPU

const ELEMS: usize = 4096;

#[inline(always)]
fn fp_body(seed: u64, avx: bool) -> u64 {
    let mut x = [0f64; ELEMS];
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for v in x.iter_mut() {
        *v = (r.next() >> 11) as f64 / (1u64 << 53) as f64;
    }
    // x -> a·x + b keeps every value inside [0, 1], so nothing overflows however long it runs
    let (a, b) = (0.999_999_7, 0.000_000_3);
    let reps = if avx { 6000 } else { 2000 };
    for _ in 0..reps {
        for v in x.iter_mut() {
            *v = v.mul_add(a, b);
        }
    }
    x.iter().fold(0u64, |h, v| h.rotate_left(7) ^ v.to_bits())
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn fp_avx(seed: u64) -> u64 {
    fp_body(seed, true)
}

fn fp(seed: u64, avx: bool) -> u64 {
    #[cfg(target_arch = "x86_64")]
    if avx {
        return unsafe { fp_avx(seed) };
    }
    fp_body(seed, false)
}

fn int(seed: u64) -> u64 {
    let mut s = [0u64; 512];
    let mut r = Rng(seed ^ 0x5DEE_CE66_D1CE_4E5B | 1);
    for v in s.iter_mut() {
        *v = r.next();
    }
    for _ in 0..1500 {
        for i in 0..512 {
            s[i] = s[i].wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23) ^ s[(i + 1) & 511];
        }
    }
    s.iter().fold(0u64, |h, v| h.wrapping_add(*v).rotate_left(3))
}

const SEEDS: u64 = 16;

struct Shared {
    iters: AtomicU64,
    errors: AtomicU64,
    mhz: AtomicU32,
    mhz_min: AtomicU32,
}

fn dur_text(secs: u64) -> String {
    match secs {
        0..60 => tr!("{n} 秒", n = secs),
        60..3600 => tr!("{m} 分 {s} 秒", m = secs / 60, s = secs % 60),
        _ => tr!("{h} 小时 {m} 分", h = secs / 3600, m = secs % 3600 / 60),
    }
}

/// Note added to a pass when the run ended well before the planned time.
fn short_note(st: &Status) -> String {
    if st.elapsed < 300 && (st.total == 0 || st.elapsed + 5 < st.total) { tr!("（运行时间较短，只能发现比较明显的问题，建议至少跑 30 分钟）") } else { String::new() }
}

fn emit(app: &AppHandle, s: &Status) {
    let _ = app.emit("stress", s);
}

pub fn cpu(app: &AppHandle, minutes: u64, avx: bool) -> Status {
    STOP.store(false, Ordering::Relaxed);
    let avx = avx && cfg!(target_arch = "x86_64") && std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma");
    let mut st = Status { kind: "cpu".into(), running: true, total: minutes * 60, message: tr!("正在计算参考答案…"), ..Default::default() };
    emit(app, &st);
    // reference answers, computed twice on two threads: they must agree before we trust them
    let refs = |avx: bool| -> Vec<(u64, u64)> { (0..SEEDS).map(|k| (fp(k, avx), int(k))).collect() };
    let (a, b) = std::thread::scope(|sc| {
        let h1 = sc.spawn(|| refs(avx));
        let h2 = sc.spawn(|| refs(avx));
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });
    if a != b || a.is_empty() {
        st.running = false;
        st.errors = 1;
        st.verdict = tr!("测试还没开始，两次计算参考答案就对不上：这台电脑在当前设置下已经不稳定。");
        st.outcome = "fail".into();
        emit(app, &st);
        return st;
    }
    let refs = Arc::new(a);
    sensors::hold(app, true);
    // the workers measure their own clocks; the monitor's probe would only disturb them
    let probe_was = sensors::set_probe(false);
    let lps = clock::logical();
    if lps.is_empty() {
        sensors::set_probe(probe_was);
        sensors::hold(app, false);
        st.running = false;
        st.verdict = tr!("读不到这台电脑的逻辑处理器列表，测试没有开始。");
        st.outcome = "error".into();
        emit(app, &st);
        return st;
    }
    let shared: Arc<Vec<Shared>> = Arc::new(
        lps.iter().map(|_| Shared { iters: AtomicU64::new(0), errors: AtomicU64::new(0), mhz: AtomicU32::new(0), mhz_min: AtomicU32::new(0) }).collect(),
    );
    let mut handles = vec![];
    for (i, lp) in lps.iter().cloned().enumerate() {
        let (refs, shared) = (refs.clone(), shared.clone());
        handles.push(std::thread::spawn(move || {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            clock::pin(&lp);
            let me = &shared[i];
            let mut k = i as u64;
            let mut last_probe = Instant::now();
            while !STOP.load(Ordering::Relaxed) {
                let seed = k % SEEDS;
                let (rf, ri) = refs[seed as usize];
                if fp(seed, avx) != rf {
                    me.errors.fetch_add(1, Ordering::Relaxed);
                }
                if int(seed) != ri {
                    me.errors.fetch_add(1, Ordering::Relaxed);
                }
                me.iters.fetch_add(1, Ordering::Relaxed);
                k += 1;
                if last_probe.elapsed() >= Duration::from_millis(1500) {
                    last_probe = Instant::now();
                    if let Some(m) = clock::probe(3) {
                        let m = m.round() as u32;
                        me.mhz.store(m, Ordering::Relaxed);
                        let old = me.mhz_min.load(Ordering::Relaxed);
                        if old == 0 || m < old {
                            me.mhz_min.store(m, Ordering::Relaxed);
                        }
                    }
                }
            }
        }));
    }
    let read = |st: &mut Status| {
        st.workers = lps
            .iter()
            .zip(shared.iter())
            .map(|(lp, s)| Worker {
                id: lp.id,
                core: lp.core,
                kind: lp.kind.clone(),
                iters: s.iters.load(Ordering::Relaxed),
                errors: s.errors.load(Ordering::Relaxed),
                mhz: Some(s.mhz.load(Ordering::Relaxed)).filter(|m| *m > 0),
                mhz_min: Some(s.mhz_min.load(Ordering::Relaxed)).filter(|m| *m > 0),
            })
            .collect();
        st.errors = st.workers.iter().map(|w| w.errors).sum();
    };
    let start = Instant::now();
    let mut died = 0;
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let el = start.elapsed().as_secs();
        st.elapsed = el;
        read(&mut st);
        st.message = if avx { tr!("{n} 个线程满载运行中（AVX2 + FMA 大负载）", n = lps.len()) } else { tr!("{n} 个线程满载运行中", n = lps.len()) };
        let done = STOP.load(Ordering::Relaxed) || (minutes > 0 && el >= minutes * 60);
        if done {
            STOP.store(true, Ordering::Relaxed);
            for h in handles.drain(..) {
                if h.join().is_err() {
                    died += 1;
                }
            }
            // what the threads did in their last second counts too
            read(&mut st);
            st.running = false;
            break;
        }
        emit(app, &st);
    }
    sensors::set_probe(probe_was);
    sensors::hold(app, false);
    let bad: Vec<String> = st
        .workers
        .iter()
        .filter(|w| w.errors > 0)
        .map(|w| if w.kind.is_empty() { tr!("CPU {id}（核心 {core}）", id = w.id, core = w.core) } else { tr!("CPU {id}（{kind}-核心 {core}）", id = w.id, kind = w.kind, core = w.core) })
        .collect();
    // no workers is no round (an empty iterator's all() is true)
    let rounds = !st.workers.is_empty() && st.workers.iter().all(|w| w.iters > 0);
    st.outcome = if st.errors > 0 { "fail".into() } else { clean_outcome(died, rounds).into() };
    st.verdict = if st.errors == 0 && died > 0 {
        tr!("测试没有正常结束：{n} 个测试线程意外退出，这次不能算通过。可以再试一次；如果每次都这样，请把日志发给开发者。", n = died)
    } else if st.errors == 0 && !rounds {
        tr!("已停止：还有线程没算完第一轮，这次不能算通过。")
    } else if st.errors == 0 {
        tr!("通过：{d}里所有线程的计算结果全部正确。{note}", d = dur_text(st.elapsed), note = short_note(&st))
    } else {
        let list = bad.join(&tr!("、"));
        tr!("不稳定：出现 {n} 次计算错误，出错的线程：{list}。如果超过频，请降低频率或稍微加电压；没超频的话检查散热，或者在 BIOS 里恢复默认设置。", n = st.errors, list)
    };
    util::log(&tr!("CPU 稳定性测试：{secs} 秒，错误 {n}", secs = st.elapsed, n = st.errors));
    emit(app, &st);
    st
}

// ------------------------------------------------------------------ memory

pub struct Region {
    pub p: *mut u64,
    /// words
    pub len: usize,
}
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

/// Pattern names (shown in the UI, translated with `i18n::t`).
pub const PATTERNS: [&str; 4] = [tk!("地址自检"), tk!("随机数据"), tk!("反转移动"), tk!("走位比特")];

/// Counts a wrong word and keeps the first 40 for the list. `pattern` is the untranslated name.
pub fn note_error(errs: &Mutex<Vec<MemError>>, count: &AtomicU64, addr: u64, exp: u64, got: u64, pattern: &str) {
    count.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut e) = errs.lock() {
        if e.len() < 40 {
            let x = exp ^ got;
            let bits: Vec<String> = (0..64).filter(|b| x >> b & 1 == 1).map(|b| b.to_string()).collect();
            e.push(MemError {
                addr: format!("0x{addr:012X}"),
                expected: format!("{exp:016X}"),
                got: format!("{got:016X}"),
                bits: bits.join(","),
                pattern: crate::i18n::t(pattern),
            });
        }
    }
}

/// Fill or check one region with one pattern. Returns the bytes verified and whether the whole
/// region was checked (false when a stop cut it short).
fn sweep(r: &Region, pattern: usize, pass: u64, tid: u64, errs: &Mutex<Vec<MemError>>, count: &AtomicU64) -> (u64, bool) {
    let v = unsafe { std::slice::from_raw_parts_mut(r.p, r.len) };
    let base = r.p as usize as u64;
    let bad = |i: usize, exp: u64, got: u64| note_error(errs, count, base + i as u64 * 8, exp, got, PATTERNS[pattern]);
    let rd = |i: usize| unsafe { std::ptr::read_volatile(r.p.add(i)) };
    let stop = || STOP.load(Ordering::Relaxed);
    const STEP: usize = 1 << 20; // check the stop flag every 8 MB
    let n = v.len();
    let mut checked = 0u64;
    match pattern {
        0 => {
            let salt = pass.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for (i, x) in v.iter_mut().enumerate() {
                *x = (base + i as u64 * 8) ^ salt;
            }
            std::sync::atomic::fence(Ordering::SeqCst);
            for i in 0..n {
                if i % STEP == 0 && stop() {
                    return (checked, false);
                }
                let e = (base + i as u64 * 8) ^ salt;
                let g = rd(i);
                if g != e {
                    bad(i, e, g);
                }
            }
            checked += n as u64 * 8;
        }
        1 => {
            let seed = pass.wrapping_mul(1_000_003) ^ tid << 32 | 1;
            let mut g = Rng(seed);
            for x in v.iter_mut() {
                *x = g.next();
            }
            std::sync::atomic::fence(Ordering::SeqCst);
            let mut g = Rng(seed);
            for i in 0..n {
                if i % STEP == 0 && stop() {
                    return (checked, false);
                }
                let e = g.next();
                let got = rd(i);
                if got != e {
                    bad(i, e, got);
                }
            }
            checked += n as u64 * 8;
        }
        2 => {
            let p = Rng(pass ^ 0xA5A5_5A5A_1234_8765 | 1).next();
            v.fill(p);
            std::sync::atomic::fence(Ordering::SeqCst);
            for i in 0..n {
                if i % STEP == 0 && stop() {
                    return (checked, false);
                }
                let g = rd(i);
                if g != p {
                    bad(i, p, g);
                }
                unsafe { std::ptr::write_volatile(r.p.add(i), !p) };
            }
            for i in (0..n).rev() {
                if i % STEP == 0 && stop() {
                    return (checked, false);
                }
                let g = rd(i);
                if g != !p {
                    bad(i, !p, g);
                }
                unsafe { std::ptr::write_volatile(r.p.add(i), p) };
            }
            checked += n as u64 * 16;
        }
        _ => {
            let p = 1u64 << (pass % 64);
            for (i, x) in v.iter_mut().enumerate() {
                *x = if i & 1 == 0 { p } else { !p };
            }
            std::sync::atomic::fence(Ordering::SeqCst);
            for i in 0..n {
                if i % STEP == 0 && stop() {
                    return (checked, false);
                }
                let e = if i & 1 == 0 { p } else { !p };
                let g = rd(i);
                if g != e {
                    bad(i, e, g);
                }
            }
            checked += n as u64 * 8;
        }
    }
    (checked, true)
}

/// Asks Windows to run the calling thread economically (EcoQoS: a lower clock, on hybrid CPUs the
/// efficiency cores). Moving memory waits for the modules, so the clock costs no speed: on a 9950X with
/// AMD's stock cooler two threads moved 47 GB/s at up to 77 °C with it, 40 GB/s at up to 83 °C without
/// (2026-12-24). Windows 10 before 1709 refuses, which only leaves the thread as it was.
fn low_power_thread() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadInformation, THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE, ThreadPowerThrottling,
    };
    let s = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    };
    unsafe {
        let _ = SetThreadInformation(GetCurrentThread(), ThreadPowerThrottling, &s as *const _ as *const _, size_of_val(&s) as u32);
    }
}

/// `gentle`: few economical threads that rest while the CPU or a module is warm (memgentle.rs).
pub fn memory(app: &AppHandle, size_mb: u64, minutes: u64, gentle: bool) -> Status {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx, VirtualAlloc, VirtualFree, VirtualLock};
    use windows::Win32::System::Threading::GetCurrentProcess;
    STOP.store(false, Ordering::Relaxed);
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let threads = if gentle { memgentle::THREADS.min(cpus) } else { cpus };
    let patterns = if gentle { memgentle::COUNT } else { PATTERNS.len() };
    let size = size_mb.max(256) * 1048576;
    let per = (size as usize / threads) & !(2 * 1048576 - 1);
    let mut st = Status { kind: "mem".into(), running: true, total: minutes * 60, message: tr!("正在申请测试内存…"), ..Default::default() };
    emit(app, &st);
    // try to pin the memory in RAM so Windows can't swap it out mid-test
    let want = per * threads;
    // put the process's working-set limits back afterwards, on every path out of this function
    struct WsRestore(usize, usize, u32);
    impl Drop for WsRestore {
        fn drop(&mut self) {
            unsafe {
                let _ = SetProcessWorkingSetSizeEx(GetCurrentProcess(), self.0, self.1, SETPROCESSWORKINGSETSIZEEX_FLAGS(self.2));
            }
        }
    }
    let _ws = {
        use windows::Win32::System::Memory::GetProcessWorkingSetSizeEx;
        let (mut lo, mut hi, mut fl) = (0usize, 0usize, 0u32);
        unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut lo, &mut hi, &mut fl) }.as_bool().then(|| WsRestore(lo, hi, fl))
    };
    let locked_ok = unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), want + (300 << 20), want + (600 << 20), SETPROCESSWORKINGSETSIZEEX_FLAGS(2 | 8)) }.is_ok();
    let mut regions = vec![];
    let mut locked = locked_ok;
    for _ in 0..threads {
        let p = unsafe { VirtualAlloc(None, per, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u64;
        if p.is_null() {
            break;
        }
        if locked && unsafe { VirtualLock(p as *const _, per) }.is_err() {
            locked = false;
        }
        regions.push(Region { p, len: per / 8 });
    }
    if regions.is_empty() {
        st.running = false;
        st.verdict = tr!("申请不到测试用的内存，请关掉一些程序再试，或者把测试大小调小。");
        st.outcome = "error".into();
        emit(app, &st);
        return st;
    }
    let real = regions.len() * per;
    let mem = Arc::new(Mutex::new(MemState { size: real as u64, locked, ..Default::default() }));
    let errs = Arc::new(Mutex::new(Vec::<MemError>::new()));
    let count = Arc::new(AtomicU64::new(0));
    let tested = Arc::new(AtomicU64::new(0));
    // complete rounds per thread: the test has done a round only when every thread has checked its
    // whole share with every pattern (0.8.18 review: thread 0 alone counted, and a stop during the
    // last pattern still counted the round)
    let passes: Arc<Vec<AtomicU64>> = Arc::new((0..regions.len()).map(|_| AtomicU64::new(0)).collect());
    let current = Arc::new(AtomicU64::new(0));
    let rest = Arc::new(AtomicU32::new(memgentle::REST_BLIND));
    sensors::hold(app, true);
    let regions = Arc::new(regions);
    let mut handles = vec![];
    for t in 0..regions.len() {
        let (regions, errs, count, tested, passes, current, rest) = (regions.clone(), errs.clone(), count.clone(), tested.clone(), passes.clone(), current.clone(), rest.clone());
        handles.push(std::thread::spawn(move || {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            if gentle {
                low_power_thread();
            }
            let mut pass = 0u64;
            'outer: loop {
                for pat in 0..patterns {
                    if STOP.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    if t == 0 {
                        current.store(pat as u64, Ordering::Relaxed);
                    }
                    let (b, whole) = if gentle {
                        memgentle::sweep(&regions[t], pat, pass, t as u64, &errs, &count, &rest, memgentle::HOLD)
                    } else {
                        sweep(&regions[t], pat, pass, t as u64, &errs, &count)
                    };
                    tested.fetch_add(b, Ordering::Relaxed);
                    if !whole {
                        break 'outer;
                    }
                }
                pass += 1;
                passes[t].store(pass, Ordering::Relaxed);
            }
        }));
    }
    let read = |st: &mut Status| {
        st.errors = count.load(Ordering::Relaxed);
        if let Ok(mut m) = mem.lock() {
            m.passes = full_rounds(&passes);
            m.tested = tested.load(Ordering::Relaxed);
            m.pattern = crate::i18n::t(memgentle::pattern_name(current.load(Ordering::Relaxed) as usize));
            m.errors = errs.lock().map(|e| e.clone()).unwrap_or_default();
            st.mem = Some(m.clone());
        }
    };
    let start = Instant::now();
    let mut died = 0;
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let el = start.elapsed().as_secs();
        st.elapsed = el;
        read(&mut st);
        st.message = if gentle {
            let (cpu, throttle, dimm) = sensors::latest().map(|s| memgentle::temperatures(&s)).unwrap_or_default();
            let r = memgentle::next_rest(rest.load(Ordering::Relaxed), cpu, throttle, dimm);
            rest.store(r, Ordering::Relaxed);
            let (n, size, p) = (regions.len(), util::fmt_size(real as u64), memgentle::duty(r));
            if cpu.is_some() {
                tr!("轻柔模式：{n} 个线程在测 {size}，{p}% 的时间在干活，其余在休息", n, size, p)
            } else {
                // unknown is not cool: it says so and stays at half speed
                tr!("轻柔模式：{n} 个线程在测 {size}。读不到 CPU 温度，没法按温度调快慢，只用 {p}% 的时间干活", n, size, p)
            }
        } else {
            tr!("{n} 个线程在测 {size}", n = regions.len(), size = util::fmt_size(real as u64))
        };
        let done = STOP.load(Ordering::Relaxed) || (minutes > 0 && el >= minutes * 60);
        if done {
            STOP.store(true, Ordering::Relaxed);
            for h in handles.drain(..) {
                if h.join().is_err() {
                    died += 1;
                }
            }
            read(&mut st);
            st.running = false;
            break;
        }
        emit(app, &st);
    }
    for r in regions.iter() {
        unsafe {
            let _ = VirtualFree(r.p as *mut _, 0, MEM_RELEASE);
        }
    }
    sensors::hold(app, false);
    let m = st.mem.clone().unwrap_or_default();
    st.outcome = if st.errors > 0 { "fail".into() } else { clean_outcome(died, m.passes > 0).into() };
    st.verdict = if st.errors == 0 && died > 0 {
        tr!("测试没有正常结束：{n} 个测试线程意外退出，这次不能算通过。可以再试一次；如果每次都这样，请把日志发给开发者。", n = died)
    } else if st.errors == 0 && m.passes == 0 {
        tr!("已停止：还没跑完一轮完整图案（校验了 {size}），这次不能算通过。", size = util::fmt_size(m.tested))
    } else if st.errors == 0 {
        let (d, size, note) = (dur_text(st.elapsed), util::fmt_size(m.tested), short_note(&st));
        tr!("通过：{d}内校验了 {size}（{n} 轮完整图案），没有发现任何错误。{note}", d, size, n = m.passes, note)
    } else {
        tr!("发现 {n} 处内存错误！如果开了 XMP/EXPO 或手动超频，请降低频率、放宽时序或略加电压；没超频的话可能是内存条本身有问题，可以一根一根单独测来找出坏的那根。", n = st.errors)
    };
    util::log(&tr!("内存测试：{secs} 秒，{bytes} 字节，错误 {n}", secs = st.elapsed, bytes = m.tested, n = st.errors));
    emit(app, &st);
    st
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_full_round_passes() {
        assert_eq!(super::clean_outcome(0, true), "pass");
        assert_eq!(super::clean_outcome(0, false), "incomplete");
        assert_eq!(super::clean_outcome(1, true), "error");
    }

    /// The memory test's rounds are the slowest thread's: thread 0 done with one round while
    /// thread 1 is still in its first is no round yet.
    #[test]
    fn rounds_count_every_thread() {
        use std::sync::atomic::AtomicU64;
        assert_eq!(super::full_rounds(&[AtomicU64::new(1), AtomicU64::new(0)]), 0);
        assert_eq!(super::full_rounds(&[AtomicU64::new(3), AtomicU64::new(2)]), 2);
        assert_eq!(super::full_rounds(&[]), 0);
    }

    /// Every pattern checks the whole region without false errors, and a stop in the middle of a
    /// pattern says the region wasn't checked whole (one test: STOP is shared). The gentle test's
    /// patterns too, on a region that doesn't end with one of its blocks.
    #[test]
    fn memory_patterns_have_no_false_errors() {
        use crate::memgentle as g;
        use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
        let mut big = vec![0u64; (72 << 20) / 8 + 8]; // 72 MB: a block and a bit
        let off = (big.as_ptr() as usize).wrapping_neg() % 64 / 8;
        let rg = super::Region { p: unsafe { big.as_mut_ptr().add(off) }, len: (72 << 20) / 8 };
        let rest = AtomicU32::new(0);
        let wait = std::time::Duration::from_millis(1);
        let mut buf = vec![0u64; 4 << 20]; // 32 MB
        let r = super::Region { p: buf.as_mut_ptr(), len: buf.len() };
        let errs = std::sync::Mutex::new(vec![]);
        let count = AtomicU64::new(0);
        for pat in 0..g::COUNT {
            let (b, whole) = g::sweep(&rg, pat, 1, 1, &errs, &count, &rest, wait);
            assert!(whole && b >= 72 << 20, "gentle pattern {pat} checked {b} bytes");
        }
        for pass in 0..2 {
            for pat in 0..super::PATTERNS.len() {
                let (b, whole) = super::sweep(&r, pat, pass, 0, &errs, &count);
                assert!(whole && b >= 32 << 20, "pattern {pat} checked {b} bytes");
            }
        }
        assert_eq!(count.load(Ordering::Relaxed), 0, "{:?}", errs.lock().unwrap().first());
        super::STOP.store(true, Ordering::Relaxed);
        for pat in 0..super::PATTERNS.len() {
            assert!(!super::sweep(&r, pat, 0, 0, &errs, &count).1, "pattern {pat}");
        }
        for pat in 0..g::COUNT {
            assert_eq!(g::sweep(&rg, pat, 0, 0, &errs, &count, &rest, wait), (0, false), "gentle pattern {pat}");
        }
        super::STOP.store(false, Ordering::Relaxed);
    }

    #[test]
    fn durations() {
        assert_eq!(super::dur_text(23), "23 秒");
        assert_eq!(super::dur_text(1830), "30 分 30 秒");
        assert_eq!(super::dur_text(3720), "1 小时 2 分");
    }

    #[test]
    fn reference_is_deterministic() {
        assert_eq!(super::int(3), super::int(3));
        assert_eq!(super::fp(5, false), super::fp(5, false));
        assert_ne!(super::int(3), super::int(4));
    }
}
