//! Benchmarks with our own engines: disk (sequential / random × queue depth, unbuffered overlapped I/O),
//! memory bandwidth and latency, CPU single / multi-thread score. Read-only for the system: the disk test
//! only touches its own temporary file and deletes it afterwards.

use serde::Serialize;
use std::alloc::{Layout, alloc, dealloc};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use crate::progress::Reporter;
use crate::util;

pub static CANCEL: AtomicBool = AtomicBool::new(false);

fn cancelled() -> bool {
    CANCEL.load(Ordering::Relaxed)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

struct Aligned {
    p: *mut u8,
    layout: Layout,
}
impl Aligned {
    fn new(size: usize) -> Option<Aligned> {
        let layout = Layout::from_size_align(size, 4096).ok()?;
        let p = unsafe { alloc(layout) };
        (!p.is_null()).then_some(Aligned { p, layout })
    }
    fn slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.p, self.layout.size()) }
    }
}
impl Drop for Aligned {
    fn drop(&mut self) {
        unsafe { dealloc(self.p, self.layout) }
    }
}

// ------------------------------------------------------------------ disk

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskRow {
    pub test: String,
    pub label: String,
    pub read_mbs: f64,
    pub write_mbs: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    /// average latency, microseconds
    pub read_lat: f64,
    pub write_lat: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskBench {
    pub drive: String,
    pub size_mb: u64,
    pub rows: Vec<DiskRow>,
    pub cancelled: bool,
}

/// (test id, label translated with `i18n::t` where shown, block size, queue depth, random)
const TESTS: [(&str, &str, usize, usize, bool); 4] = [
    ("SEQ1M Q8T1", tk!("顺序读写 · 1 MB 块 · 8 队列（大文件拷贝）"), 1 << 20, 8, false),
    ("SEQ1M Q1T1", tk!("顺序读写 · 1 MB 块 · 1 队列"), 1 << 20, 1, false),
    ("RND4K Q32T1", tk!("随机读写 · 4 KB 块 · 32 队列（多任务）"), 4096, 32, true),
    ("RND4K Q1T1", tk!("随机读写 · 4 KB 块 · 1 队列（开软件、开机）"), 4096, 1, true),
];

struct H(windows::Win32::Foundation::HANDLE);
impl Drop for H {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// An overlapped, unbuffered handle on the test file, opened from its handle (never again by
/// name, which a junction could lead elsewhere).
fn reopen(file: &std::fs::File) -> Result<H, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
    use windows::Win32::Storage::FileSystem::{ReOpenFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
    unsafe {
        ReOpenFile(
            HANDLE(file.as_raw_handle()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_OVERLAPPED.0),
        )
    }
    .map(H)
    .map_err(|e| tr!("打开测试文件失败：{e}", e))
}

#[repr(C)]
struct Slot {
    ov: windows::Win32::System::IO::OVERLAPPED,
    sent: Option<Instant>,
}

/// One timed run: returns (bytes, operations, seconds, summed latency in µs).
fn run_io(file: &std::fs::File, write: bool, block: usize, qd: usize, random: bool, size: u64, dur: Duration) -> Result<(u64, u64, f64, f64), String> {
    use windows::Win32::Foundation::ERROR_IO_PENDING;
    use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED};
    let f = reopen(file)?;
    let port = H(unsafe { CreateIoCompletionPort(f.0, None, 0, 1) }.map_err(|e| e.to_string())?);
    let mut bufs: Vec<Aligned> = (0..qd).map(|_| Aligned::new(block)).collect::<Option<_>>().ok_or_else(|| tr!("内存不足"))?;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ block as u64);
    for b in bufs.iter_mut() {
        for c in b.slice().chunks_mut(8) {
            c.copy_from_slice(&rng.next().to_le_bytes()[..c.len()]);
        }
    }
    let mut slots: Vec<Slot> = (0..qd).map(|_| Slot { ov: OVERLAPPED::default(), sent: None }).collect();
    let base = slots.as_mut_ptr() as usize;
    let blocks = (size / block as u64).max(1);
    let mut seq = 0u64;
    let mut next_off = |rng: &mut Rng| -> u64 {
        if random {
            (rng.next() % blocks) * block as u64
        } else {
            let o = seq * block as u64;
            seq = (seq + 1) % blocks;
            o
        }
    };
    let submit = |i: usize, off: u64, slots: &mut Vec<Slot>, bufs: &mut Vec<Aligned>| -> Result<(), String> {
        let s = &mut slots[i];
        s.ov = OVERLAPPED::default();
        s.ov.Anonymous.Anonymous.Offset = off as u32;
        s.ov.Anonymous.Anonymous.OffsetHigh = (off >> 32) as u32;
        s.sent = Some(Instant::now());
        let ovp: *mut OVERLAPPED = &mut s.ov;
        let r = unsafe {
            if write {
                WriteFile(f.0, Some(bufs[i].slice()), None, Some(ovp))
            } else {
                ReadFile(f.0, Some(bufs[i].slice()), None, Some(ovp))
            }
        };
        match r {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => Ok(()),
            Err(e) => Err(tr!("读写失败：{e}", e)),
        }
    };
    let start = Instant::now();
    let cap = size.saturating_mul(16).max(1 << 30);
    let mut outstanding = 0usize;
    let mut err = None;
    for i in 0..qd {
        let off = next_off(&mut rng);
        if let Err(e) = submit(i, off, &mut slots, &mut bufs) {
            err = Some(e);
            break;
        }
        outstanding += 1;
    }
    let (mut bytes, mut ops, mut lat) = (0u64, 0u64, 0f64);
    let mut last = start;
    while outstanding > 0 {
        let (mut n, mut key, mut ovp) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
        let r = unsafe { GetQueuedCompletionStatus(port.0, &mut n, &mut key, &mut ovp, 15_000) };
        if ovp.is_null() {
            // Requests are still in flight: the kernel will write into `slots` and `bufs` when they finish,
            // so cancel them and wait; if the drive still doesn't answer, leak the memory instead of freeing it.
            let _ = unsafe { windows::Win32::System::IO::CancelIoEx(f.0, None) };
            let mut left = outstanding;
            while left > 0 {
                let (mut n2, mut k2, mut o2) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
                let _ = unsafe { GetQueuedCompletionStatus(port.0, &mut n2, &mut k2, &mut o2, 30_000) };
                if o2.is_null() {
                    break;
                }
                left -= 1;
            }
            if left > 0 {
                std::mem::forget(slots);
                std::mem::forget(bufs);
                std::mem::forget(port);
                std::mem::forget(f);
            }
            return Err(tr!("硬盘 15 秒没有响应，测试中止"));
        }
        outstanding -= 1;
        let i = (ovp as usize - base) / std::mem::size_of::<Slot>();
        if r.is_err() {
            err.get_or_insert_with(|| tr!("读写出错，测试中止"));
            continue;
        }
        let now = Instant::now();
        last = now;
        bytes += n as u64;
        ops += 1;
        if let Some(t) = slots[i].sent {
            lat += now.duration_since(t).as_secs_f64() * 1e6;
        }
        if err.is_none() && now.duration_since(start) < dur && bytes < cap && !cancelled() {
            let off = next_off(&mut rng);
            match submit(i, off, &mut slots, &mut bufs) {
                Ok(()) => outstanding += 1,
                Err(e) => err = Some(e),
            }
        }
    }
    if let Some(e) = err {
        return Err(e);
    }
    Ok((bytes, ops, last.duration_since(start).as_secs_f64(), lat))
}

const BENCH_DIR: &str = "RigWiseBench";
const OLD_BENCH_DIR: &str = "KaiUpdaterBench"; // the folder name before 0.6

fn bench_dir(drive: &str) -> PathBuf {
    let d = drive.trim_end_matches(['\\', '/']).to_uppercase();
    // %TEMP% only when it really is on the drive being tested (it may have been moved to another drive)
    let tmp = std::env::temp_dir();
    if tmp.to_string_lossy().to_uppercase().starts_with(&format!("{d}\\")) {
        tmp.join(BENCH_DIR)
    } else {
        PathBuf::from(format!("{d}\\{BENCH_DIR}"))
    }
}

/// Remove test files a benchmark could not clean up (versions before 0.8.17, whose file outlived a
/// closed window). Through handles only: these folders sit where a normal-rights program may
/// create them (a drive's root, %TEMP%), and could be a junction to somewhere else. Only a file of
/// a size those versions wrote (`old_test_size`) counts as theirs; anything else is left alone.
pub fn sweep_leftovers(drives: &[String]) {
    let mut dirs = Vec::new();
    for name in [BENCH_DIR, OLD_BENCH_DIR] {
        dirs.push(std::env::temp_dir().join(name));
        dirs.extend(drives.iter().map(|d| PathBuf::from(format!("{}\\{name}", d.trim_end_matches(['\\', '/'])))));
    }
    sweep_dirs(&dirs);
}

fn sweep_dirs(dirs: &[PathBuf]) {
    for d in dirs {
        // symlink_metadata: a link named test.bin is no test file (remove_in would delete only the
        // link, but its size says nothing)
        if std::fs::symlink_metadata(d.join("test.bin")).is_ok_and(|m| m.is_file() && old_test_size(m.len())) {
            util::remove_in(d, "test.bin");
        }
    }
}

/// The sizes the benchmark's test file had: a whole number of MiB from 64 MiB to 16 GiB (`disk`'s
/// clamp). A file named test.bin of another size in these folders isn't one (0.8.18 review).
fn old_test_size(len: u64) -> bool {
    len % 1048576 == 0 && (64..=16384).contains(&(len / 1048576))
}

/// The benchmark's folder, held open until the test ends: a real folder (not a junction), which
/// nobody can rename or delete meanwhile (no delete sharing), so its test file stays where it was
/// made. `final` is its real path, as `util::final_path` gives it.
struct BenchDir {
    h: std::fs::File,
    path: PathBuf,
    real: String,
}

impl BenchDir {
    fn open(path: PathBuf) -> Result<BenchDir, String> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_LIST_DIRECTORY: u32 = 0x1;
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const DELETE: u32 = 0x0001_0000;
        const SHARE_READ_WRITE: u32 = 0x3;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let h = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | DELETE)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&path)
            .map_err(|e| tr!("没法打开测试文件夹 {path}：{e}", path = path.display(), e))?;
        if !h.metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0) {
            return Err(tr!("测试文件夹 {path} 是一个指向别处的链接，没有在里面测试。删掉它后再试", path = path.display()));
        }
        let real = util::final_path(&h).ok_or_else(|| tr!("没法打开测试文件夹 {path}：{e}", path = path.display(), e = "GetFinalPathNameByHandle"))?;
        Ok(BenchDir { h, path, real })
    }

    /// The test file, made new: when `test.bin` is there already (a stale one or something
    /// planted) it is left alone, never truncated, followed or deleted (a hard link to another file
    /// would otherwise be overwritten), and the test file takes another name. It is deleted when
    /// the last handle on it closes, also when RigWise is ended in the middle of a test.
    fn create_file(&self) -> Result<std::fs::File, String> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        const DELETE: u32 = 0x0001_0000;
        const SHARE_READ_WRITE: u32 = 0x3;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let make = |path: &Path| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true) // std refuses create_new without it; access_mode below is what is asked for
                .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE)
                .share_mode(SHARE_READ_WRITE)
                .create_new(true)
                .custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
        };
        let mut name = "test.bin".to_string();
        let mut tries = 0;
        let f = loop {
            match make(&self.path.join(&name)) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => {
                    tries += 1;
                    name = format!("test-{}-{tries}.bin", std::process::id());
                }
                r => break r,
            }
        }
        .map_err(|e| tr!("打开测试文件失败：{e}", e))?;
        if util::final_path(&f).as_deref() != Some(format!("{}\\{name}", self.real).as_str()) {
            return Err(tr!("测试文件没有建在测试文件夹 {path} 里，已经停止", path = self.path.display()));
        }
        Ok(f)
    }
}

impl Drop for BenchDir {
    /// The folder goes too when the test file was the only thing in it.
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO};
        let info = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
        let _ = unsafe { SetFileInformationByHandle(HANDLE(self.h.as_raw_handle()), FileDispositionInfo, &info as *const _ as *const _, std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32) };
    }
}

pub fn disk(drive: &str, size_mb: u64, secs: u64, rep: &Reporter) -> Result<DiskBench, String> {
    CANCEL.store(false, Ordering::Relaxed);
    let size = size_mb.clamp(64, 16384) * 1048576;
    let (free, _) = util::free_space(drive).ok_or_else(|| tr!("读不到这个盘的剩余空间"))?;
    if free < size + 512 * 1048576 {
        return Err(tr!("{drive} 剩余空间不够（需要 {size}）", drive, size = util::fmt_size(size + 512 * 1048576)));
    }
    let dir = bench_dir(drive);
    std::fs::create_dir_all(&dir).map_err(|e| tr!("没法在 {drive} 上建测试文件夹：{e}", drive, e))?;
    // declared before the file, so the file's handle closes (and deletes it) first
    let folder = BenchDir::open(dir)?;
    let file = folder.create_file()?;
    // write the test file once (random data, so compressing controllers can't cheat)
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Storage::FileSystem::WriteFile;
        let f = H(windows::Win32::Foundation::HANDLE(file.as_raw_handle()));
        let f = std::mem::ManuallyDrop::new(f); // `file` owns the handle
        let mut b = Aligned::new(1 << 20).ok_or_else(|| tr!("内存不足"))?;
        let mut rng = Rng(42);
        for c in b.slice().chunks_mut(8) {
            c.copy_from_slice(&rng.next().to_le_bytes());
        }
        let n = size >> 20;
        for i in 0..n {
            if cancelled() {
                return Ok(DiskBench { drive: drive.into(), size_mb, cancelled: true, ..Default::default() });
            }
            if i % 64 == 0 {
                rep.progress("disk", "run", &tr!("正在准备 {size} 的测试文件…", size = util::fmt_size(size)), Some(i as f64 / n as f64 * 5.0));
            }
            unsafe { WriteFile(f.0, Some(b.slice()), None, None) }.map_err(|e| tr!("写测试文件失败：{e}", e))?;
        }
    }
    let mut out = DiskBench { drive: drive.into(), size_mb, ..Default::default() };
    let steps = (TESTS.len() * 2) as f64;
    let dur = Duration::from_secs(secs.clamp(2, 30));
    for (ti, (name, label, block, qd, random)) in TESTS.iter().enumerate() {
        let mut row = DiskRow { test: name.to_string(), label: crate::i18n::t(label), ..Default::default() };
        for (pi, write) in [false, true].into_iter().enumerate() {
            if cancelled() {
                out.cancelled = true;
                return Ok(out);
            }
            let done = (ti * 2 + pi) as f64;
            let (i, n) = (ti * 2 + pi + 1, TESTS.len() * 2);
            let msg = if write { tr!("{name}：写入测试（{i}/{n}）", name, i, n) } else { tr!("{name}：读取测试（{i}/{n}）", name, i, n) };
            rep.progress("disk", "run", &msg, Some(5.0 + done / steps * 95.0));
            std::thread::sleep(Duration::from_millis(800));
            let (bytes, ops, s, lat) = run_io(&file, write, *block, *qd, *random, size, dur)?;
            // stopped during this phase: its numbers cover only part of it
            if cancelled() {
                out.cancelled = true;
                return Ok(out);
            }
            let mbs = if s > 0.0 { bytes as f64 / s / 1e6 } else { 0.0 };
            let iops = if s > 0.0 { ops as f64 / s } else { 0.0 };
            let l = if ops > 0 { lat / ops as f64 } else { 0.0 };
            if write {
                (row.write_mbs, row.write_iops, row.write_lat) = (mbs, iops, l);
            } else {
                (row.read_mbs, row.read_iops, row.read_lat) = (mbs, iops, l);
            }
        }
        out.rows.push(row);
    }
    // keep the numbers in the log, like the CPU score, so results can be compared later
    let rows: Vec<String> =
        out.rows.iter().map(|r| tr!("{test} 读 {read:.0} 写 {write:.0} MB/s", test = r.test, read = r.read_mbs, write = r.write_mbs)).collect();
    util::log(&tr!("硬盘跑分 {drive}（{size}）：{rows}", drive, size = util::fmt_size(size), rows = rows.join("; ")));
    rep.progress("disk", "done", &tr!("硬盘测试完成"), Some(100.0));
    Ok(out)
}

// ------------------------------------------------------------------ memory

#[derive(Serialize, Clone, Debug, Default)]
pub struct MemBench {
    /// GB/s (10^9 bytes)
    pub read: f64,
    pub write: f64,
    pub copy: f64,
    pub latency_ns: f64,
    pub threads: usize,
    pub cancelled: bool,
}

#[inline(always)]
fn sum_body(s: &[u64]) -> u64 {
    let mut a = [0u64; 8];
    for c in s.chunks_exact(8) {
        for k in 0..8 {
            a[k] = a[k].wrapping_add(c[k]);
        }
    }
    a.iter().fold(0, |x, y| x.wrapping_add(*y))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn sum_avx2(s: &[u64]) -> u64 {
    sum_body(s)
}

fn sum(s: &[u64]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return unsafe { sum_avx2(s) };
    }
    sum_body(s)
}

/// Write with non-temporal (streaming) stores, the usual way to measure write bandwidth: the data goes
/// straight to memory instead of first reading every cache line in.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn fill_nt(s: &mut [u64], v: u64) {
    use std::arch::x86_64::*;
    unsafe {
        let x = _mm256_set1_epi64x(v as i64);
        let p = s.as_mut_ptr();
        let mut i = 0;
        while i < s.len() && (p.add(i) as usize) % 32 != 0 {
            *p.add(i) = v;
            i += 1;
        }
        while i + 4 <= s.len() {
            _mm256_stream_si256(p.add(i) as *mut __m256i, x);
            i += 4;
        }
        while i < s.len() {
            *p.add(i) = v;
            i += 1;
        }
        _mm_sfence();
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_nt(src: &[u64], dst: &mut [u64]) {
    use std::arch::x86_64::*;
    unsafe {
        let n = src.len().min(dst.len());
        let (s, d) = (src.as_ptr(), dst.as_mut_ptr());
        let mut i = 0;
        while i < n && (d.add(i) as usize) % 32 != 0 {
            *d.add(i) = *s.add(i);
            i += 1;
        }
        while i + 4 <= n {
            let x = _mm256_loadu_si256(s.add(i) as *const __m256i);
            _mm256_stream_si256(d.add(i) as *mut __m256i, x);
            i += 4;
        }
        while i < n {
            *d.add(i) = *s.add(i);
            i += 1;
        }
        _mm_sfence();
    }
}

fn fill(b: &mut [u64], v: u64) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return unsafe { fill_nt(b, v) };
    }
    b.fill(v);
}

fn copy(src: &[u64], dst: &mut [u64]) {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return unsafe { copy_nt(src, dst) };
    }
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
}

/// All threads run `work` on their own buffer for `dur`; returns total bytes / second.
fn mem_pass(bufs: &mut [Vec<u64>], dur: Duration, kind: u8) -> f64 {
    let n = bufs.len();
    let barrier = Arc::new(Barrier::new(n));
    let total = Arc::new(AtomicU64::new(0));
    let secs: Vec<f64> = std::thread::scope(|sc| {
        let hs: Vec<_> = bufs
            .iter_mut()
            .map(|b| {
                let (barrier, total) = (barrier.clone(), total.clone());
                sc.spawn(move || {
                    barrier.wait();
                    let t = Instant::now();
                    let mut bytes = 0u64;
                    let len = b.len();
                    while t.elapsed() < dur {
                        match kind {
                            0 => {
                                std::hint::black_box(sum(b));
                                bytes += len as u64 * 8;
                            }
                            1 => {
                                fill(b, bytes);
                                std::hint::black_box(&b);
                                bytes += len as u64 * 8;
                            }
                            _ => {
                                let (x, y) = b.split_at_mut(len / 2);
                                copy(x, y);
                                std::hint::black_box(&y);
                                bytes += (len / 2) as u64 * 8;
                            }
                        }
                    }
                    total.fetch_add(bytes, Ordering::Relaxed);
                    t.elapsed().as_secs_f64()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or(1.0)).collect()
    });
    let s = secs.iter().cloned().fold(0.0, f64::max);
    if s > 0.0 { total.load(Ordering::Relaxed) as f64 / s / 1e9 } else { 0.0 }
}

pub fn memory(rep: &Reporter) -> MemBench {
    CANCEL.store(false, Ordering::Relaxed);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    // 1 GB in total (well past any CPU cache), split across threads
    let per = (1usize << 30) / threads / 8;
    rep.progress("mem", "run", &tr!("正在准备测试内存…"), Some(2.0));
    // try_reserve: report "not enough memory" instead of aborting the whole app
    let alloc = move |i: usize| -> Vec<u64> {
        let mut v = Vec::new();
        if v.try_reserve_exact(per).is_ok() {
            v.resize(per, i as u64);
        }
        v
    };
    let mut bufs: Vec<Vec<u64>> = std::thread::scope(|sc| {
        (0..threads).map(|i| sc.spawn(move || alloc(i))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if bufs.iter().any(|b| b.len() < per) {
        rep.progress("mem", "done", &tr!("可用内存不够，内存跑分没有进行"), Some(100.0));
        return out_of_memory(threads);
    }
    let mut out = MemBench { threads, ..Default::default() };
    let dur = Duration::from_millis(2500);
    for (k, pct) in [(0u8, 10.0), (1, 35.0), (2, 60.0)] {
        if cancelled() {
            out.cancelled = true;
            return out;
        }
        let msg = match k {
            0 => tr!("正在测读取带宽（{n} 个线程同时跑）…", n = threads),
            1 => tr!("正在测写入带宽（{n} 个线程同时跑）…", n = threads),
            _ => tr!("正在测复制带宽（{n} 个线程同时跑）…", n = threads),
        };
        rep.progress("mem", "run", &msg, Some(pct));
        let v = mem_pass(&mut bufs, dur, k);
        match k {
            0 => out.read = v,
            1 => out.write = v,
            _ => out.copy = v,
        }
    }
    drop(bufs);
    rep.progress("mem", "run", &tr!("正在测访问延迟（随机跳着读 256 MB）…"), Some(85.0));
    out.latency_ns = latency();
    util::log(&tr!("内存跑分：读 {read:.1} 写 {write:.1} 复制 {copy:.1} GB/s，延迟 {lat:.1} ns（{threads} 线程）",
        read = out.read,
        write = out.write,
        copy = out.copy,
        lat = out.latency_ns,
        threads
    ));
    rep.progress("mem", "done", &tr!("内存测试完成"), Some(100.0));
    out
}

fn out_of_memory(threads: usize) -> MemBench {
    MemBench { threads, cancelled: true, ..Default::default() }
}

/// Random pointer chasing over 256 MB: every read depends on the previous one and misses the caches.
fn latency() -> f64 {
    const NODES: usize = 256 * 1024 * 1024 / 64;
    let stride = 8; // u64 slots per 64-byte line
    let mut buf: Vec<u64> = Vec::new();
    if buf.try_reserve_exact(NODES * stride).is_err() {
        return 0.0;
    }
    buf.resize(NODES * stride, 0);
    // Sattolo's shuffle: one single cycle through all nodes
    let mut order: Vec<u32> = (0..NODES as u32).collect();
    let mut rng = Rng(0xDEAD_BEEF_1234_5678);
    for i in (1..NODES).rev() {
        let j = (rng.next() % i as u64) as usize;
        order.swap(i, j);
    }
    for i in 0..NODES {
        let from = order[i] as usize;
        let to = order[(i + 1) % NODES] as usize;
        buf[from * stride] = (to * stride) as u64;
    }
    drop(order);
    let p = buf.as_ptr();
    let chase = |n: usize| -> u64 {
        let mut i = 0u64;
        for _ in 0..n {
            i = unsafe { *p.add(i as usize) };
        }
        i
    };
    std::hint::black_box(chase(2_000_000));
    let n = 20_000_000;
    let t = Instant::now();
    std::hint::black_box(chase(n));
    t.elapsed().as_secs_f64() * 1e9 / n as f64
}

// ------------------------------------------------------------------ CPU

#[derive(Serialize, Clone, Debug, Default)]
pub struct CpuBench {
    pub single: u32,
    pub multi: u32,
    pub threads: usize,
    pub cancelled: bool,
}

/// Integer work: sort 64K pseudo-random numbers.
fn int_unit(seed: u64) -> u64 {
    let mut r = Rng(seed | 1);
    let mut v: Vec<u32> = (0..65536).map(|_| r.next() as u32).collect();
    v.sort_unstable();
    v[1000] as u64 ^ v[60000] as u64
}

/// Floating-point work: a 128×128 Mandelbrot tile.
fn fp_unit(seed: u64) -> u64 {
    let off = (seed % 7) as f64 * 0.001;
    let mut n = 0u64;
    for y in 0..128 {
        for x in 0..128 {
            let (cr, ci) = (-2.0 + off + x as f64 * (2.5 / 128.0), -1.25 + y as f64 * (2.5 / 128.0));
            let (mut zr, mut zi, mut k) = (0.0f64, 0.0f64, 0u32);
            while k < 200 && zr * zr + zi * zi < 4.0 {
                let t = zr * zr - zi * zi + cr;
                zi = 2.0 * zr * zi + ci;
                zr = t;
                k += 1;
            }
            n += k as u64;
        }
    }
    n
}

/// Units per second on `threads` threads, each workload for `dur`.
fn cpu_rate(threads: usize, dur: Duration, fp: bool) -> f64 {
    let barrier = Arc::new(Barrier::new(threads));
    let res: Vec<(u64, f64)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..threads)
            .map(|i| {
                let b = barrier.clone();
                sc.spawn(move || {
                    b.wait();
                    let t = Instant::now();
                    let mut units = 0u64;
                    while t.elapsed() < dur && !cancelled() {
                        std::hint::black_box(if fp { fp_unit(units + i as u64) } else { int_unit(units + i as u64) });
                        units += 1;
                    }
                    (units, t.elapsed().as_secs_f64())
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or((0, 1.0))).collect()
    });
    res.iter().map(|(u, s)| *u as f64 / s.max(1e-6)).sum()
}

/// Scale so one performance core of a Core i9-13900KS (5.3–5.6 GHz) scores about 1000.
const CPU_SCALE: f64 = 1000.0 / 845.0;

pub fn cpu(rep: &Reporter) -> CpuBench {
    CANCEL.store(false, Ordering::Relaxed);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let dur = Duration::from_secs(3);
    let mut out = CpuBench { threads, ..Default::default() };
    rep.progress("cpu", "run", &tr!("单核：整数运算…"), Some(5.0));
    let si = cpu_rate(1, dur, false);
    rep.progress("cpu", "run", &tr!("单核：浮点运算…"), Some(25.0));
    let sf = cpu_rate(1, dur, true);
    rep.progress("cpu", "run", &tr!("多核（{n} 线程）：整数运算…", n = threads), Some(50.0));
    let mi = cpu_rate(threads, dur, false);
    rep.progress("cpu", "run", &tr!("多核（{n} 线程）：浮点运算…", n = threads), Some(75.0));
    let mf = cpu_rate(threads, dur, true);
    if cancelled() {
        out.cancelled = true;
        return out;
    }
    out.single = ((si * sf).sqrt() * CPU_SCALE).round() as u32;
    out.multi = ((mi * mf).sqrt() * CPU_SCALE).round() as u32;
    util::log(&tr!("CPU 跑分原始值：单核 int {si:.1} fp {sf:.1}；多核 int {mi:.1} fp {mf:.1}", si, sf, mi, mf));
    rep.progress("cpu", "done", &tr!("CPU 测试完成"), Some(100.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test file is made new and deleted with its last handle, a stale one is left alone (the
    /// test file takes another name), a hard link to another file is never written through, a
    /// junction is no test folder, and the start-up sweep takes only files of a test file's size.
    #[test]
    fn the_test_file_stays_in_its_folder() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("rw-bench-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("RigWiseBench");
        std::fs::create_dir_all(&dir).unwrap();
        // a stale test file and, beside it, a file it is a hard link to
        let victim = base.join("victim.txt");
        std::fs::write(&victim, b"keep me").unwrap();
        std::fs::hard_link(&victim, dir.join("test.bin")).unwrap();
        {
            let folder = BenchDir::open(dir.clone()).unwrap();
            let mut f = folder.create_file().unwrap();
            let made = dir.join(format!("test-{}-1.bin", std::process::id()));
            assert!(made.exists(), "the test file took another name");
            let _ = f.flush();
            let h = reopen(&f).unwrap();
            drop(h);
            drop(f);
            assert!(!made.exists(), "deleted with its last handle");
        }
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep me", "the hard link's other name was written through");
        assert!(dir.join("test.bin").exists(), "the file that was there stays");
        std::fs::remove_file(dir.join("test.bin")).unwrap();
        {
            let folder = BenchDir::open(dir.clone()).unwrap();
            let f = folder.create_file().unwrap();
            assert!(dir.join("test.bin").exists());
            drop(f);
        }
        assert!(!dir.exists(), "file and empty folder are gone with the handles");

        // a junction in the folder's place is refused
        let target = base.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        let o = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dir).arg(&target).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        assert!(BenchDir::open(dir.clone()).is_err());
        std::fs::write(target.join("test.bin"), b"theirs").unwrap();
        sweep_dirs(&[dir.clone()]);
        assert_eq!(std::fs::read(target.join("test.bin")).unwrap(), b"theirs", "the sweep followed the junction");
        std::fs::remove_dir(&dir).unwrap(); // the junction itself
        // a file of another size is nobody's test file: it stays at start-up
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test.bin"), b"old").unwrap();
        sweep_dirs(&[dir.clone()]);
        assert_eq!(std::fs::read(dir.join("test.bin")).unwrap(), b"old");
        // a real leftover (64 MiB, the smallest test file) goes, with its folder
        std::fs::OpenOptions::new().write(true).open(dir.join("test.bin")).unwrap().set_len(64 << 20).unwrap();
        sweep_dirs(&[dir.clone()]);
        assert!(!dir.exists());
        assert!(old_test_size(1 << 30) && !old_test_size(3) && !old_test_size((64 << 20) + 1) && !old_test_size(32 << 20));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn live_bench() {
        let threads = std::thread::available_parallelism().unwrap().get();
        let d = std::time::Duration::from_secs(2);
        println!("single int {:.1}/s fp {:.1}/s", super::cpu_rate(1, d, false), super::cpu_rate(1, d, true));
        println!("multi  int {:.1}/s fp {:.1}/s ({threads} threads)", super::cpu_rate(threads, d, false), super::cpu_rate(threads, d, true));
        println!("latency {:.1} ns", super::latency());
        let per = (1usize << 30) / threads / 8;
        let mut bufs: Vec<Vec<u64>> = (0..threads).map(|i| vec![i as u64; per]).collect();
        for k in 0..3u8 {
            println!("mem kind {k}: {:.1} GB/s", super::mem_pass(&mut bufs, d, k));
        }
    }

    /// Which writes are slow: sequential 1 MB writes at several queue depths, in an order that tells
    /// "the first write test after the file was written" apart from "queue depth 8". Writes about
    /// 3 s at each step to a 1 GB file on RIGWISE_DISK (default A:), then deletes it.
    /// cargo test --lib live_disk_write_order -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_disk_write_order() {
        let drive = std::env::var("RIGWISE_DISK").unwrap_or_else(|_| "A:".into());
        let size = 1u64 << 30;
        let dir = super::bench_dir(&drive);
        std::fs::create_dir_all(&dir).unwrap();
        let folder = super::BenchDir::open(dir).unwrap();
        let file = folder.create_file().unwrap();
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Storage::FileSystem::WriteFile;
            let f = std::mem::ManuallyDrop::new(super::H(windows::Win32::Foundation::HANDLE(file.as_raw_handle())));
            let mut b = super::Aligned::new(1 << 20).unwrap();
            let mut rng = super::Rng(42);
            for c in b.slice().chunks_mut(8) {
                c.copy_from_slice(&rng.next().to_le_bytes());
            }
            for _ in 0..(size >> 20) {
                unsafe { WriteFile(f.0, Some(b.slice()), None, None) }.unwrap();
            }
        }
        for (qd, write) in [(8, false), (8, true), (8, true), (1, true), (8, true), (2, true), (4, true), (16, true), (8, true)] {
            std::thread::sleep(std::time::Duration::from_millis(800));
            let (bytes, ops, s, lat) = super::run_io(&file, write, 1 << 20, qd, false, size, std::time::Duration::from_secs(3)).unwrap();
            println!("{} Q{qd:<2} {:>8.0} MB/s  avg {:>7.0} us", if write { "write" } else { "read " }, bytes as f64 / s / 1e6, lat / ops.max(1) as f64);
        }
        drop(file); // deletes the file, then the folder goes with `folder`
    }

    #[test]
    #[ignore]
    fn live_disk_bench() {
        let r = super::disk("C:", 512, 3, &crate::progress::Reporter::silent("bench")).unwrap();
        for x in &r.rows {
            println!("{:<12} read {:>8.1} MB/s {:>9.0} IOPS {:>8.1} us | write {:>8.1} MB/s {:>9.0} IOPS {:>8.1} us", x.test, x.read_mbs, x.read_iops, x.read_lat, x.write_mbs, x.write_iops, x.write_lat);
        }
        assert!(!super::bench_dir("C:").join("test.bin").exists(), "test file removed");
    }
}
