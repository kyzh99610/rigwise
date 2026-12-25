//! Shared memory for other programs (desktop widgets, Stream Deck plugins, scripts): while the
//! setting `shared_memory` is on, the sensor sampler writes every reading of the live monitor into
//! a named section once a second. Readers can only read it: the elevated app creates it in the
//! Global namespace with a DACL that gives everyone else read access only (medium integrity and up).
//! Layout (version 1, little-endian), documented for readers in docs/shared-memory.md:
//!
//! header, 64 bytes                         record, 512 bytes each
//!   0 u32 magic "RWSM"                       0 char[64]  key (stable id, ASCII)
//!   4 u32 version = 1                       64 char[128] group (display language, UTF-8)
//!   8 u64 sequence (odd while writing)     192 char[128] label (display language, UTF-8)
//!  16 i64 update time, Unix ms (UTC)       320 char[32]  unit (UTF-8)
//!  24 u32 header size = 64                 352 f64 value, 360 min, 368 max, 376 average
//!  28 u32 record size = 512                384 u32 kind (see `kind_of`)
//!  32 u32 record count                     388 reserved (zero)
//!  36 u32 record capacity
//!  40 u32 update interval, ms
//!  44 u32 flags: 1 = administrator, 2 = low-level sensors (PawnIO) active
//!  48 u32 process id of RigWise
//!  52 reserved (zero)

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering, fence};

use serde::Serialize;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, ERROR_ALREADY_EXISTS};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile};
use windows::core::HSTRING;

use crate::sensors::Reading;

pub const MAGIC: u32 = u32::from_le_bytes(*b"RWSM");
pub const VERSION: u32 = 1;
pub const HEADER_SIZE: usize = 64;
pub const RECORD_SIZE: usize = 512;
pub const CAPACITY: usize = 256;
pub const SIZE: usize = HEADER_SIZE + RECORD_SIZE * CAPACITY;
pub const GLOBAL_NAME: &str = "Global\\RigWise_Sensors";
pub const LOCAL_NAME: &str = "Local\\RigWise_Sensors";
pub const FLAG_ADMIN: u32 = 1;
pub const FLAG_RING0: u32 = 2;

/// SYSTEM and Administrators full access, every signed-in user read-only; medium integrity label
/// with no-write-up and no-read-up, so sandboxed (low integrity) processes can't read it either.
const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)S:(ML;;NWNR;;;ME)";

/// What the reading measures, so readers don't have to parse units.
pub fn kind_of(unit: &str) -> u32 {
    match unit {
        "°C" => 1,
        "V" => 2,
        "RPM" => 3,
        "W" => 4,
        "MHz" => 5,
        "%" => 6,
        "GB" | "MB" => 7,
        "MB/s" | "/s" => 8,
        "ms" => 9,
        _ => 0,
    }
}

/// Copy `s` into `dst` as NUL-terminated UTF-8, cut at a character boundary if too long.
fn put_str(dst: &mut [u8], s: &str) {
    let max = dst.len() - 1;
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
    dst[n..].fill(0);
}

/// One record as bytes.
pub fn record(r: &Reading) -> [u8; RECORD_SIZE] {
    let mut b = [0u8; RECORD_SIZE];
    put_str(&mut b[0..64], &r.key);
    put_str(&mut b[64..192], &r.group);
    put_str(&mut b[192..320], &r.label);
    put_str(&mut b[320..352], &r.unit);
    b[352..360].copy_from_slice(&r.value.to_le_bytes());
    b[360..368].copy_from_slice(&r.min.to_le_bytes());
    b[368..376].copy_from_slice(&r.max.to_le_bytes());
    b[376..384].copy_from_slice(&r.avg.to_le_bytes());
    b[384..388].copy_from_slice(&kind_of(&r.unit).to_le_bytes());
    b
}

/// The header fields after the sequence number (offset 16 onwards).
fn header_tail(count: usize, flags: u32, now_ms: i64) -> [u8; HEADER_SIZE - 16] {
    let mut b = [0u8; HEADER_SIZE - 16];
    b[0..8].copy_from_slice(&now_ms.to_le_bytes());
    b[8..12].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    b[12..16].copy_from_slice(&(RECORD_SIZE as u32).to_le_bytes());
    b[16..20].copy_from_slice(&(count as u32).to_le_bytes());
    b[20..24].copy_from_slice(&(CAPACITY as u32).to_le_bytes());
    b[24..28].copy_from_slice(&1000u32.to_le_bytes());
    b[28..32].copy_from_slice(&flags.to_le_bytes());
    b[32..36].copy_from_slice(&std::process::id().to_le_bytes());
    b
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Status {
    /// publishing right now
    pub active: bool,
    /// section name in use (or tried)
    pub name: String,
    /// readings in the last update
    pub count: usize,
    /// why it isn't publishing ("" when fine or off)
    pub error: String,
}

static STATUS: Mutex<Status> = Mutex::new(Status { active: false, name: String::new(), count: 0, error: String::new() });

pub fn status() -> Status {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn set_status(f: impl FnOnce(&mut Status)) {
    if let Ok(mut s) = STATUS.lock() {
        f(&mut s);
    }
}

pub struct Publisher {
    handle: HANDLE,
    view: *mut u8,
    pub name: String,
    /// this copy writes the section; false for one refused because another RigWise does, whose
    /// records its Drop must then leave alone
    owned: bool,
}

// the view is only touched by the sampler thread that owns the publisher
unsafe impl Send for Publisher {}

impl Publisher {
    /// Create the section: Global (needs administrator rights) when elevated, else Local (this
    /// Windows session only).
    pub fn open(admin: bool) -> Result<Publisher, String> {
        Self::open_named(if admin { GLOBAL_NAME } else { LOCAL_NAME }, admin)
    }

    pub fn open_named(name: &str, restrict: bool) -> Result<Publisher, String> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        if restrict {
            unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(SDDL), SDDL_REVISION_1, &mut sd, None) }
                .map_err(|e| tr!("创建共享内存失败：{e}", e = e.message()))?;
        }
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let r = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, restrict.then_some(&sa as *const _), PAGE_READWRITE, 0, SIZE as u32, &HSTRING::from(name))
        };
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
        }
        let handle = r.map_err(|e| tr!("创建共享内存失败：{e}", e = e.message()))?;
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, SIZE) };
        if view.Value.is_null() {
            let e = windows::core::Error::from_thread();
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(tr!("创建共享内存失败：{e}", e = e.message()));
        }
        let mut p = Publisher { handle, view: view.Value as *mut u8, name: name.to_string(), owned: false };
        if existed && p.other_writer() {
            // `p` closes its view without touching the other copy's records
            return Err(tr!("另一个机灵已经在共享传感器数据了"));
        }
        p.owned = true;
        Ok(p)
    }

    /// The section already existed (a reader can keep an old one alive) and another live process
    /// updated it in the last few seconds.
    fn other_writer(&self) -> bool {
        let rd = |o: usize| unsafe { std::ptr::read_volatile(self.view.add(o) as *const u32) };
        if rd(0) != MAGIC {
            return false;
        }
        let pid = rd(48);
        let when = unsafe { std::ptr::read_volatile(self.view.add(16) as *const i64) };
        pid != std::process::id() && chrono::Utc::now().timestamp_millis() - when < 5000
    }

    fn seq(&self) -> &AtomicU64 {
        // the view is page aligned, so offset 8 is 8-byte aligned
        unsafe { &*(self.view.add(8) as *const AtomicU64) }
    }

    /// Write one update. Readers retry while the sequence number is odd or changed during their copy.
    /// A reading without a value right now (`Sampler::push_blank`) is left out: readers get numbers only.
    pub fn write(&mut self, readings: &[Reading], flags: u32) -> usize {
        let recs: Vec<[u8; RECORD_SIZE]> = readings.iter().filter(|r| r.value.is_finite()).take(CAPACITY).map(record).collect();
        let n = recs.len();
        let tail = header_tail(n, flags, chrono::Utc::now().timestamp_millis());
        let seq = self.seq();
        let s = seq.load(Ordering::Relaxed);
        let s = if s % 2 == 1 { s + 1 } else { s };
        seq.store(s + 1, Ordering::Relaxed);
        fence(Ordering::Release);
        unsafe {
            for (i, r) in recs.iter().enumerate() {
                std::ptr::copy_nonoverlapping(r.as_ptr(), self.view.add(HEADER_SIZE + i * RECORD_SIZE), RECORD_SIZE);
            }
            std::ptr::copy_nonoverlapping(tail.as_ptr(), self.view.add(16), tail.len());
            std::ptr::write_volatile(self.view as *mut u32, MAGIC);
            std::ptr::write_volatile(self.view.add(4) as *mut u32, VERSION);
        }
        seq.store(s + 2, Ordering::Release);
        n
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        unsafe {
            if !self.owned {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view as *mut _ });
                let _ = CloseHandle(self.handle);
                return;
            }
            // readers that keep the section open see a zero record count from now on
            let seq = self.seq();
            let s = seq.load(Ordering::Relaxed);
            let s = if s % 2 == 1 { s + 1 } else { s };
            seq.store(s + 1, Ordering::Relaxed);
            fence(Ordering::Release);
            std::ptr::write_volatile(self.view.add(32) as *mut u32, 0);
            seq.store(s + 2, Ordering::Release);
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view as *mut _ });
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(key: &str, label: &str, unit: &str, v: f64) -> Reading {
        Reading { key: key.into(), group: "处理器".into(), label: label.into(), unit: unit.into(), value: v, min: v - 1.0, max: v + 1.0, avg: v, ..Default::default() }
    }

    #[test]
    fn record_layout() {
        let b = record(&reading("cpu_temp", "CPU 封装温度", "°C", 58.5));
        assert_eq!(&b[0..9], b"cpu_temp\0");
        assert_eq!(std::str::from_utf8(&b[64..73]).unwrap(), "处理器");
        assert_eq!(b[73], 0);
        assert_eq!(f64::from_le_bytes(b[352..360].try_into().unwrap()), 58.5);
        assert_eq!(f64::from_le_bytes(b[360..368].try_into().unwrap()), 57.5);
        assert_eq!(u32::from_le_bytes(b[384..388].try_into().unwrap()), 1);
        assert!(b[388..].iter().all(|&x| x == 0));
    }

    #[test]
    fn long_text_is_cut_at_a_character() {
        let mut d = [0xFFu8; 8];
        put_str(&mut d, "温度温度");
        // 7 bytes fit before the NUL; "温" is 3 bytes, so two characters (6 bytes) remain
        assert_eq!(&d[..7], "温度\0".as_bytes());
    }

    #[test]
    fn magic_reads_as_rwsm() {
        assert_eq!(&MAGIC.to_le_bytes(), b"RWSM");
        assert_eq!(SIZE, 64 + 512 * 256);
    }

    /// Publishes under a test name in this session and reads it back through a second mapping.
    #[test]
    fn a_refused_second_writer_leaves_the_records() {
        let name = format!("Local\\RigWise_Sensors_test2_{}", std::process::id());
        let mut first = Publisher::open_named(&name, false).expect("create");
        first.write(&[reading("cpu_temp", "CPU", "°C", 50.0)], 0);
        // pretend the section belongs to another live process
        unsafe { std::ptr::write_volatile(first.view.add(48) as *mut u32, std::process::id() + 1) };
        assert!(Publisher::open_named(&name, false).is_err());
        let count = unsafe { std::ptr::read_volatile(first.view.add(32) as *const u32) };
        assert_eq!(count, 1, "the refused copy cleared the other one's records");
    }

    #[test]
    fn publish_and_read_back() {
        use windows::Win32::System::Memory::{FILE_MAP_READ, OpenFileMappingW};
        let name = format!("Local\\RigWise_Sensors_test_{}", std::process::id());
        let mut p = Publisher::open_named(&name, false).expect("create");
        let n = p.write(&[reading("cpu_temp", "CPU 封装温度", "°C", 58.5), reading("cpu_pwr", "CPU 封装功耗", "W", 87.7)], FLAG_ADMIN);
        assert_eq!(n, 2);
        let h = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name.as_str())) }.expect("open");
        let v = unsafe { MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0) };
        let b = unsafe { std::slice::from_raw_parts(v.Value as *const u8, SIZE) };
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!(u32_at(0), MAGIC);
        assert_eq!(u32_at(4), VERSION);
        assert_eq!(u64::from_le_bytes(b[8..16].try_into().unwrap()) % 2, 0);
        assert_eq!(u32_at(32), 2);
        assert_eq!(u32_at(44), FLAG_ADMIN);
        assert_eq!(u32_at(48), std::process::id());
        let r2 = HEADER_SIZE + RECORD_SIZE;
        assert_eq!(&b[r2..r2 + 8], b"cpu_pwr\0");
        assert_eq!(f64::from_le_bytes(b[r2 + 352..r2 + 360].try_into().unwrap()), 87.7);
        drop(p);
        assert_eq!(u32_at(32), 0, "closing clears the record count for readers still attached");
        unsafe {
            let _ = UnmapViewOfFile(v);
            let _ = CloseHandle(h);
        }
    }
}
