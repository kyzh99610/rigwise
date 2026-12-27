//! Files that an unexpected shutdown left holding nothing but zero bytes.
//!
//! When Windows stops without shutting down (a freeze, a power cut, a reset), NTFS has already
//! logged each file's new size, but the data written in the last seconds may still have been in the
//! cache: after the restart those files have the right size and only zero bytes. On the 9700X
//! workstation (2026-12-17) a hard freeze at 09:50:03, while winget was installing several updates,
//! left 9 of Docker Desktop's program files (com.docker.backend.exe, dockerd.exe …) and both its
//! shortcuts like that, plus winget's cached manifests (`apps::clear_zeroed_winget_cache`), the
//! certificate revocation list in Ollama's WebView2 data and a few logs and temporary files. Docker
//! Desktop then said "The file or directory is corrupted and unreadable" and didn't start.
//!
//! Which files to look at comes from each NTFS volume's change journal, read-only (admin rights):
//! the crash is the last change any journal recorded before the boot that followed the Kernel-Power
//! 41 event (there 09:50:03, the next change 18:06:17), and the files whose data changed in the ten
//! minutes before it are opened by file ID and read. File times can't tell: installers set them
//! (RigWise's own NSIS installer gives its files the build time) and the PC may sit frozen for hours
//! before it restarts. A system drive's journal is 32 MB by default, about 12 hours of that busy
//! workstation, so the check runs at the first start after a crash and its result is kept; one that
//! stopped at a full list goes on later, while the journal still holds the crash. Checking changes
//! nothing; deleting the files programs make again (temporary files, caches, logs) takes a click, and
//! only files still exactly as found are deleted.

use crate::util;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

/// how long before the crash a file's data may have changed and still been lost
const WINDOW_MS: i64 = 10 * 60 * 1000;
/// at most this many files per crash; the window says so when there were more (`Extent`)
const MAX_FILES: usize = 2000;
/// the limit up to 0.8.33, which kept nothing about having reached it. A graphics driver install that
/// was cut off on the 9950X / COLORFUL bench (2026-12-24) left about 650 empty files: the window said
/// 400, and the others were never named, not even after those 400 had been repaired
const OLD_MAX: usize = 400;
/// at most this many of them in the log
const MAX_LOGGED: usize = 400;
const STATE_FILE: &str = "crash-files.json";
/// USN_REASON_DATA_OVERWRITE | USN_REASON_DATA_EXTEND
const DATA_CHANGE: u32 = 0x1 | 0x2;
/// files up to this size are read whole; larger ones at 16 places
const FULL_READ: u64 = 64 << 20;
const CHUNK: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Damaged {
    pub path: String,
    pub size: u64,
    /// last-write time as NTFS keeps it (100 ns since 1601): the file is only touched later while it
    /// still has this time. Not sent to the window (past 2^53).
    pub written: i64,
    /// "program": a program's own files, reinstalling it brings them back; "regen": temporary files,
    /// caches and logs, which programs make again; "other": settings, data, shortcuts
    pub kind: String,
    /// for "program", the program's name
    pub program: String,
}

/// How much of a crash's files its list holds.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum Extent {
    /// kept by 0.8.33 or older, which stopped at `OLD_MAX` without noting it
    #[default]
    Unknown,
    /// every file was looked at
    Whole,
    /// the check stopped at `MAX_FILES`; it goes on once the list has room again
    Full,
    /// a journal no longer holds all of the ten minutes before the crash: files may be missing for good
    Cut,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Crash {
    /// start of the boot that followed the crash, ms since 1970 (UTC): it names the crash
    pub boot_ms: i64,
    /// the last change any change journal recorded before that boot, ms since 1970 (UTC); 0 when no
    /// journal reached back that far, so nothing could be checked
    pub crash_ms: i64,
    pub dismissed: bool,
    pub files: Vec<Damaged>,
    #[serde(default)]
    pub extent: Extent,
    /// files whose data changed then that couldn't be opened or read
    pub unreadable: u32,
}

impl Crash {
    /// Files of this crash may be missing in its list, and there is room for them.
    fn unfinished(&self) -> bool {
        let open = match self.extent {
            Extent::Unknown => true,
            Extent::Full => self.files.len() < MAX_FILES,
            Extent::Whole | Extent::Cut => false,
        };
        open && !self.dismissed && self.crash_ms > 0
    }

    /// Takes in what another look at the same crash found.
    fn add(&mut self, new: Crash) {
        let had = self.files.len();
        for f in new.files {
            if !self.files.iter().any(|o| o.path == f.path) {
                self.files.push(f);
            }
        }
        sort(&mut self.files);
        if new.extent != Extent::Cut {
            (self.extent, self.unreadable) = (new.extent, new.unreadable);
            return;
        }
        // An old version's list that isn't full counts as whole when nothing else turns up in what is
        // left of the journal: whether it was full at first can't be told any more, and hardly any was.
        let short = self.extent == Extent::Full || had >= OLD_MAX || self.files.len() > had;
        self.extent = if short { Extent::Cut } else { Extent::Whole };
    }
}

/// What to act on first, then by program and path.
fn sort(files: &mut [Damaged]) {
    let order = |k: &str| match k {
        "program" => 0,
        "other" => 1,
        "offline" => 2,
        _ => 3,
    };
    files.sort_by(|a, b| order(&a.kind).cmp(&order(&b.kind)).then_with(|| a.program.cmp(&b.program)).then_with(|| a.path.cmp(&b.path)));
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    crashes: Vec<Crash>,
}

#[derive(Serialize, Default, Clone)]
pub struct Report {
    /// the newest crash with damaged files left that the user hasn't put away
    pub crash: Option<Shown>,
    /// its local time, "2026-12-17 09:50:03"
    pub time: String,
    /// the restart that began this Windows session was unexpected, and checking needs admin rights
    pub need_admin: bool,
    /// why nothing could be checked ("" = it was)
    pub error: String,
}

#[derive(Serialize, Default, Clone)]
pub struct Shown {
    pub boot_ms: i64,
    pub files: Vec<ShownFile>,
    pub extent: Extent,
    pub unreadable: u32,
}

#[derive(Serialize, Clone)]
pub struct ShownFile {
    pub path: String,
    pub size: u64,
    pub kind: String,
    pub program: String,
}

impl From<&Crash> for Shown {
    fn from(c: &Crash) -> Self {
        Shown {
            boot_ms: c.boot_ms,
            files: c
                .files
                .iter()
                .map(|f| {
                    // found by a version before 0.8.31, which didn't know the folder
                    let kind = if offline_copy(&f.path) { "offline".into() } else { f.kind.clone() };
                    ShownFile { path: f.path.clone(), size: f.size, kind, program: f.program.clone() }
                })
                .collect(),
            extent: c.extent,
            unreadable: c.unreadable,
        }
    }
}

#[derive(Serialize, Default)]
pub struct Deleted {
    pub deleted: u32,
    pub skipped: u32,
}

/// what the window was last shown: deleting and showing act only on these files
static OFFERED: Mutex<Option<Crash>> = Mutex::new(None);
static BUSY: Mutex<()> = Mutex::new(());

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn filetime_ms(ft: i64) -> i64 {
    (ft - 116_444_736_000_000_000) / 10_000
}

fn local(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
}

/// Checks every unexpected restart of the last 30 days that hasn't been checked yet, or not to the
/// end, then reports the newest one with damaged files left (files fixed or deleted since drop out).
pub fn check() -> Report {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let mut rep = Report::default();
    let boots = match unexpected_boots() {
        Ok(b) => b,
        Err(error) => return Report { error, ..rep },
    };
    if boots.is_empty() {
        *OFFERED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return rep;
    }
    if !util::is_admin() {
        let this_boot = now_ms() - unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } as i64;
        rep.need_admin = boots.iter().any(|b| (b - this_boot).abs() < 5 * 60_000);
        return rep;
    }
    let Some(dir) = util::private_dir() else { return Report { error: tr!("保存检查结果的文件夹没准备好"), ..rep } };
    let file = dir.join(STATE_FILE);
    let mut st: State = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let before = serde_json::to_vec(&st).unwrap_or_default();
    st.crashes.retain(|c| boots.contains(&c.boot_ms));
    for c in &mut st.crashes {
        c.files.retain(|f| still_damaged(f) != Some(false));
    }
    let todo: Vec<(i64, i64)> = boots
        .iter()
        .filter_map(|b| match st.crashes.iter().find(|c| c.boot_ms == *b) {
            None => Some((*b, 0)),
            Some(c) => c.unfinished().then_some((*b, c.crash_ms)),
        })
        .collect();
    if !todo.is_empty() {
        let t = std::time::Instant::now();
        for c in scan(&todo) {
            if c.crash_ms == 0 {
                util::log(&tr!("意外关机检查：{boot} 那次开机之前的变更日志已经被新记录覆盖，查不了", boot = local(c.boot_ms)));
            } else {
                let n = format!("{}{}", if c.extent == Extent::Whole { "" } else { "≥ " }, c.files.len());
                let (time, u, s) = (local(c.crash_ms), c.unreadable, format!("{:.1}", t.elapsed().as_secs_f64()));
                util::log(&tr!("意外关机检查：{time} 关机，之前 10 分钟写过的文件里有 {n} 个只剩零字节，{u} 个打不开（用时 {s} 秒）", time, n, u, s));
                for f in c.files.iter().take(MAX_LOGGED) {
                    util::log(&format!("  {} ({} B, {})", f.path, f.size, f.kind));
                }
            }
            match st.crashes.iter_mut().find(|o| o.boot_ms == c.boot_ms) {
                Some(kept) => kept.add(c),
                None => st.crashes.push(c),
            }
        }
    }
    st.crashes.sort_by_key(|c| c.boot_ms);
    let after = serde_json::to_vec(&st).unwrap_or_default();
    if after != before {
        if let Err(e) = util::write_atomic(&file, &after) {
            util::log(&tr!("保存 {file} 失败：{e}", file = file.display(), e));
        }
    }
    let shown = st.crashes.iter().rev().find(|c| !c.dismissed && !c.files.is_empty()).cloned();
    rep.time = shown.as_ref().map(|c| local(c.crash_ms)).unwrap_or_default();
    rep.crash = shown.as_ref().map(Shown::from);
    *OFFERED.lock().unwrap_or_else(|e| e.into_inner()) = shown;
    rep
}

/// Deletes the temporary files, caches and logs among the files last shown, each only while it is
/// still exactly as found (same size and time, still only zero bytes).
pub fn delete(paths: &[String]) -> Result<Deleted, String> {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let offered = OFFERED.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or_else(|| tr!("请重新检查后再删除"))?;
    let mut out = Deleted::default();
    let mut gone = Vec::new();
    for p in paths {
        let Some(f) = offered.files.iter().find(|f| f.path == *p && f.kind == "regen") else {
            out.skipped += 1;
            continue;
        };
        match still_damaged(f) {
            Some(true) => match std::fs::remove_file(&f.path) {
                Ok(()) => {
                    util::log(&tr!("删除了意外关机时损坏的文件：{path}", path = f.path));
                    out.deleted += 1;
                    gone.push(f.path.clone());
                }
                Err(_) => out.skipped += 1,
            },
            Some(false) => {
                out.skipped += 1;
                gone.push(f.path.clone());
            }
            None => out.skipped += 1,
        }
    }
    update_state(offered.boot_ms, |c| c.files.retain(|f| !gone.contains(&f.path)));
    Ok(out)
}

/// Puts a crash's list away for good.
pub fn dismiss(boot_ms: i64) -> Result<(), String> {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    update_state(boot_ms, |c| c.dismissed = true);
    *OFFERED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

/// Shows one of the files last listed in Explorer.
pub fn reveal(path: &str) -> Result<String, String> {
    let known = OFFERED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|c| c.files.iter().any(|f| f.path == path));
    if !known {
        return Err(tr!("请重新检查后再操作"));
    }
    crate::space::show_in_explorer(path)
}

fn update_state(boot_ms: i64, f: impl FnOnce(&mut Crash)) {
    let Some(dir) = util::private_dir() else { return };
    let file = dir.join(STATE_FILE);
    let mut st: State = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let Some(c) = st.crashes.iter_mut().find(|c| c.boot_ms == boot_ms) else { return };
    f(c);
    if let Ok(b) = serde_json::to_vec(&st) {
        let _ = util::write_atomic(&file, b);
    }
    let mut o = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = o.as_mut().filter(|c| c.boot_ms == boot_ms) {
        if let Some(s) = st.crashes.iter().find(|s| s.boot_ms == boot_ms) {
            *c = s.clone();
        }
    }
}

/// Whether a file found earlier is still as it was found: Some(true) unchanged and still only zero
/// bytes, Some(false) gone or changed since, None when it can't be read now.
fn still_damaged(f: &Damaged) -> Option<bool> {
    use std::os::windows::fs::MetadataExt;
    let mut file = match std::fs::File::open(&f.path) {
        Ok(h) => h,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let m = file.metadata().ok()?;
    if m.len() != f.size || m.last_write_time() as i64 != f.written {
        return Some(false);
    }
    all_zero(&mut file, f.size)
}

/// Whether a file holds only zero bytes: read whole up to 64 MB, larger ones at 16 places.
fn all_zero(f: &mut (impl Read + Seek), size: u64) -> Option<bool> {
    let spans: Vec<(u64, u64)> = if size <= FULL_READ { vec![(0, size)] } else { (0..16u64).map(|k| (k * (size - CHUNK) / 15, CHUNK)).collect() };
    let mut buf = vec![0u8; CHUNK as usize];
    for (start, len) in spans {
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut left = len;
        while left > 0 {
            let n = f.read(&mut buf[..left.min(CHUNK) as usize]).ok()?;
            if n == 0 {
                break;
            }
            if buf[..n].iter().any(|&b| b != 0) {
                return Some(false);
            }
            left -= n as u64;
        }
    }
    Some(true)
}

/// Starts (ms since 1970, UTC) of the boots that followed an unexpected shutdown in the last 30
/// days, oldest first: each Kernel-Power 41 event belongs to the boot whose Kernel-General 12 event
/// ("the operating system started") comes last before it.
fn unexpected_boots() -> Result<Vec<i64>, String> {
    let q = "/q:*[System[((Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or (Provider[@Name='Microsoft-Windows-Kernel-General'] and EventID=12)) and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
    util::events("System", q, 5000).map(|xml| boots_from_events(&xml))
}

fn parse_time(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.timestamp_millis())
}

/// wevtutil's XML → boot starts after unexpected shutdowns.
fn boots_from_events(xml: &str) -> Vec<i64> {
    let mut starts: Vec<(i64, i64)> = Vec::new(); // (logged, boot start)
    let mut crashes: Vec<i64> = Vec::new();
    for ev in xml.split("<Event ").skip(1) {
        let id = ev.split("<EventID").nth(1).and_then(|r| r.split('>').nth(1)).and_then(|r| r.split('<').next()).and_then(|v| v.trim().parse::<u32>().ok());
        let Some(logged) = ev.split("SystemTime='").nth(1).and_then(|r| r.split('\'').next()).and_then(parse_time) else { continue };
        if id == Some(41) && ev.contains("'Microsoft-Windows-Kernel-Power'") {
            // SleepInProgress 6 without a blue screen: Windows had shut down properly, only its fast
            // startup (or hibernation) couldn't be resumed (hw::parse_kp41), so nothing in the cache was
            // lost. After a memory swap on the 9950X bench (2026-12-26) a 48-byte file that AMD's
            // graphics driver writes while shutting down was reported as damaged.
            let is = |name: &str, v: &str| ev.split(&format!("<Data Name='{name}'>")).nth(1).and_then(|r| r.split('<').next()).is_some_and(|x| x.trim() == v);
            if !(is("SleepInProgress", "6") && is("BugcheckCode", "0")) {
                crashes.push(logged);
            }
        } else if id == Some(12) && ev.contains("'Microsoft-Windows-Kernel-General'") {
            let start = ev.split("<Data Name='StartTime'>").nth(1).and_then(|r| r.split('<').next()).and_then(parse_time).unwrap_or(logged);
            starts.push((logged, start));
        }
    }
    let mut out: Vec<i64> = crashes.iter().filter_map(|t| starts.iter().filter(|(l, _)| l <= t).max_by_key(|(l, _)| *l).map(|(_, s)| *s)).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Records of a FSCTL_READ_USN_JOURNAL answer after its leading next-USN: (time in ms since 1970,
/// file reference number, reason, attributes) of every version 2 record.
fn usn_records(b: &[u8], mut f: impl FnMut(i64, u64, u32, u32) -> bool) {
    let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut off = 0usize;
    while off + 60 <= b.len() {
        let len = u32_at(off) as usize;
        if len < 60 || off + len > b.len() {
            break;
        }
        if u16_at(off + 4) == 2 && !f(filetime_ms(u64_at(off + 32) as i64), u64_at(off + 8), u32_at(off + 40), u32_at(off + 52)) {
            return;
        }
        off += len;
    }
}

struct Volume {
    letter: char,
    h: windows::Win32::Foundation::HANDLE,
}

impl Drop for Volume {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.h);
        }
    }
}

/// Fixed NTFS volumes with a drive letter, opened for reading their change journal (admin rights).
fn volumes() -> Vec<Volume> {
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Storage::FileSystem::*;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for (i, letter) in ('A'..='Z').enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = windows::core::HSTRING::from(format!("{letter}:\\"));
        if unsafe { GetDriveTypeW(&root) } != 3 {
            continue; // DRIVE_FIXED
        }
        let mut fs = [0u16; 16];
        if unsafe { GetVolumeInformationW(&root, None, None, None, None, Some(&mut fs)) }.is_err() || String::from_utf16_lossy(&fs).trim_end_matches('\0') != "NTFS" {
            continue;
        }
        let dev = windows::core::HSTRING::from(format!("\\\\.\\{letter}:"));
        if let Ok(h) = unsafe { CreateFileW(&dev, GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) } {
            out.push(Volume { letter, h });
        }
    }
    out
}

/// One volume's journal: for each boot the last change recorded before it, the changes to file data
/// (time, file) up to the newest boot, and when it begins if Windows has overwritten older changes.
struct Journal {
    last_before: Vec<Option<i64>>,
    data: Vec<(i64, u64)>,
    from: Option<i64>,
}

impl Journal {
    /// Some of the ten minutes before a crash are missing in it.
    fn lacks(&self, crash: i64) -> bool {
        self.from.is_some_and(|t| t > crash - WINDOW_MS)
    }
}

fn read_journal(v: &Volume, boots: &[i64]) -> Result<Journal, String> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::*;
    let mut jd = USN_JOURNAL_DATA_V2::default();
    let mut got = 0u32;
    unsafe { DeviceIoControl(v.h, FSCTL_QUERY_USN_JOURNAL, None, 0, Some(&mut jd as *mut _ as *mut c_void), size_of::<USN_JOURNAL_DATA_V2>() as u32, Some(&mut got), None) }
        .map_err(|e| e.message())?;
    let newest = boots.iter().copied().max().unwrap_or(0);
    let overwritten = jd.FirstUsn > jd.LowestValidUsn;
    let mut j = Journal { last_before: vec![None; boots.len()], data: Vec::new(), from: None };
    let mut rd = READ_USN_JOURNAL_DATA_V1 { StartUsn: jd.FirstUsn, ReasonMask: u32::MAX, UsnJournalID: jd.UsnJournalID, MinMajorVersion: 2, MaxMajorVersion: 2, ..Default::default() };
    let mut buf = vec![0u64; 1 << 17]; // 1 MB, 8-byte aligned like the records
    loop {
        unsafe {
            DeviceIoControl(
                v.h,
                FSCTL_READ_USN_JOURNAL,
                Some(&rd as *const _ as *const c_void),
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                (buf.len() * 8) as u32,
                Some(&mut got),
                None,
            )
        }
        .map_err(|e| e.message())?;
        let b = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got as usize) };
        if b.len() <= 8 {
            break;
        }
        let next = i64::from_le_bytes(b[..8].try_into().unwrap());
        let mut past = false;
        usn_records(&b[8..], |t, id, reason, attrs| {
            if overwritten && j.from.is_none() {
                j.from = Some(t);
            }
            if t > newest {
                past = true;
                return false;
            }
            for (k, boot) in boots.iter().enumerate() {
                if t < *boot && j.last_before[k].is_none_or(|l| t > l) {
                    j.last_before[k] = Some(t);
                }
            }
            if reason & DATA_CHANGE != 0 && attrs & 0x10 == 0 {
                j.data.push((t, id));
            }
            true
        });
        if past || next <= rd.StartUsn || next >= jd.NextUsn {
            break;
        }
        rd.StartUsn = next;
    }
    Ok(j)
}

enum Look {
    Fine,
    Unreadable,
    Zero(Damaged),
}

/// Opens a file by its ID and tells whether it holds only zero bytes. Files written again since
/// `boot_ms`, empty files, cloud placeholders (reading would download them), sparse files and
/// files that are all zeros by design are fine.
fn inspect(v: &Volume, id: u64, boot_ms: i64) -> Look {
    use std::mem::size_of;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Storage::FileSystem::*;
    let desc = FILE_ID_DESCRIPTOR { dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 } };
    let h = match unsafe { OpenFileById(v.h, &desc, FILE_GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN) } {
        Ok(h) => h,
        // access denied, in use: it exists but can't be read; anything else (most often an invalid
        // parameter) means the file was deleted since
        Err(e) => return if matches!(e.code().0 as u32 & 0xFFFF, 5 | 32 | 33) { Look::Unreadable } else { Look::Fine },
    };
    let mut file = unsafe { std::fs::File::from_raw_handle(h.0 as _) };
    let mut basic = FILE_BASIC_INFO::default();
    let mut std_info = FILE_STANDARD_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(h, FileBasicInfo, &mut basic as *mut _ as *mut _, size_of::<FILE_BASIC_INFO>() as u32).is_ok()
            && GetFileInformationByHandleEx(h, FileStandardInfo, &mut std_info as *mut _ as *mut _, size_of::<FILE_STANDARD_INFO>() as u32).is_ok()
    };
    if !ok {
        return Look::Unreadable;
    }
    // directory, sparse, reparse point, offline, recall on open / on data access
    const SKIP: u32 = 0x10 | 0x200 | 0x400 | 0x1000 | 0x40000 | 0x400000;
    let size = std_info.EndOfFile.max(0) as u64;
    if std_info.Directory || std_info.DeletePending || basic.FileAttributes & SKIP != 0 || size == 0 || filetime_ms(basic.LastWriteTime) >= boot_ms {
        return Look::Fine;
    }
    let mut name = vec![0u16; 32768];
    let n = unsafe { GetFinalPathNameByHandleW(h, &mut name, GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0)) } as usize;
    if n == 0 || n >= name.len() {
        return Look::Unreadable;
    }
    let full = String::from_utf16_lossy(&name[..n]);
    let path = full.strip_prefix(r"\\?\").unwrap_or(&full).to_string();
    if zero_by_design(&path) {
        return Look::Fine;
    }
    match all_zero(&mut file, size) {
        Some(true) => Look::Zero(Damaged { path, size, written: basic.LastWriteTime, kind: String::new(), program: String::new() }),
        Some(false) => Look::Fine,
        None => Look::Unreadable,
    }
}

/// Files that are all zero bytes by design: SQLite's shared-memory index (rebuilt from the log),
/// Chromium's preallocated spare metrics file, ESE reserve logs, CLFS log containers (the registry's
/// transaction logs) and registry hive logs, which Windows preallocates.
fn zero_by_design(path: &str) -> bool {
    let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
    name.ends_with("-shm") || name.ends_with("-spare.pma") || [".jrs", ".blf", ".regtrans-ms", ".log1", ".log2"].iter().any(|e| name.ends_with(e))
}

/// Folders whose files programs make again when they are missing.
const REGEN_DIRS: &[&str] = &[
    "temp", "tmp", "prefetch", "cache", "caches", "inetcache", "code cache", "gpucache", "grshadercache", "shadercache", "dxcache", "dawncache", "dawngraphitecache", "dawnwebgpucache",
    "crashpad", "crashdumps", "crashes", "logs", "log", "diagoutputdir", "browsermetrics", "component_crx_cache",
];
const REGEN_EXT: &[&str] = &["tmp", "temp", "log", "etl", "pf", "pma", "dmp", "old"];

/// In the folder where Defender puts copies of its own files when an offline scan is started. The
/// 7700X's restart into one left 7 of them empty (MsMpEng.exe, MpSvc.dll …), and the overview told the
/// user to restore them from a backup or to install the program again (2026-12-23): Defender itself
/// runs from its own folder, whose files were whole.
fn offline_copy(path: &str) -> bool {
    path.to_ascii_lowercase().contains(r"\microsoft\windows defender\offline scanner\")
}

/// Sorts a damaged file: ("regen" | "program" | "offline" | "other", program name). `apps` are install
/// folders (lower case, ending in a backslash) with the program's name, the longest first.
fn classify(path: &str, apps: &[(String, String)], program_roots: &[String]) -> (&'static str, String) {
    // ASCII lower case keeps every byte where it was, so `path` can be sliced at `lower`'s offsets
    let lower = path.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('\\').collect();
    let name = parts.pop().unwrap_or("");
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if offline_copy(path) {
        return ("offline", String::new());
    }
    if REGEN_EXT.contains(&ext) || parts.iter().any(|p| REGEN_DIRS.contains(p)) {
        return ("regen", String::new());
    }
    if let Some((_, app)) = apps.iter().find(|(d, _)| lower.starts_with(d.as_str())) {
        return ("program", app.clone());
    }
    for root in program_roots {
        if let Some(rest) = lower.strip_prefix(root.as_str()) {
            if let Some(first) = rest.split('\\').next().filter(|f| !f.is_empty() && rest.len() > f.len()) {
                // the folder's own spelling, not the lower-case copy
                return ("program", path[root.len()..root.len() + first.len()].to_string());
            }
        }
    }
    ("other", String::new())
}

fn program_roots() -> Vec<String> {
    let mut v: Vec<String> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"].iter().map(|k| util::env(k)).collect();
    v.push(format!("{}\\Programs", util::env("LOCALAPPDATA")));
    v.into_iter().filter(|r| r.len() > 3).map(|r| format!("{}\\", r.trim_end_matches('\\').to_ascii_lowercase())).collect()
}

fn app_dirs() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = crate::apps::installed_apps()
        .into_iter()
        .filter(|a| !a.dir.is_empty() && !crate::apps::is_shared_dir(&a.dir))
        .map(|a| (format!("{}\\", a.dir.trim_end_matches(['\\', '/']).replace('/', "\\").to_ascii_lowercase()), a.name))
        .collect();
    v.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
    v
}

/// When the crash before a boot happened: the last change any journal recorded before that boot (one
/// entry per journal), or `known` from an earlier check (0 = there was none) while some journal still
/// reaches into the ten minutes before it. The system drive's is overwritten first, and what a data
/// drive recorded last may be hours older, so another look mustn't take the time from there.
fn crash_time(last: &[Option<i64>], known: i64) -> Option<i64> {
    let mut times = last.iter().flatten().copied();
    if known == 0 {
        return times.max();
    }
    times.any(|t| (known - WINDOW_MS..=known).contains(&t)).then_some(known)
}

/// Checks the crashes before these boots: each with the crash's time by an earlier check, or 0.
/// `crash_ms` 0 in the answer: no journal holds that crash (any more).
fn scan(todo: &[(i64, i64)]) -> Vec<Crash> {
    let boots: Vec<i64> = todo.iter().map(|t| t.0).collect();
    let vols = volumes();
    let journals: Vec<(&Volume, Journal)> = vols
        .iter()
        .filter_map(|v| match read_journal(v, &boots) {
            Ok(j) => Some((v, j)),
            Err(e) => {
                util::log(&tr!("读不了 {drive}: 的变更日志：{e}", drive = v.letter, e));
                None
            }
        })
        .collect();
    let mut apps: Option<Vec<(String, String)>> = None;
    let roots = program_roots();
    todo.iter()
        .enumerate()
        .map(|(k, &(boot, known))| {
            let mut c = Crash { boot_ms: boot, extent: Extent::Cut, ..Default::default() };
            let last: Vec<Option<i64>> = journals.iter().map(|(_, j)| j.last_before[k]).collect();
            let Some(crash) = crash_time(&last, known) else { return c };
            c.crash_ms = crash;
            if !journals.iter().any(|(_, j)| j.lacks(crash)) {
                c.extent = Extent::Whole;
            }
            'vols: for (v, j) in &journals {
                let mut ids: Vec<u64> = j.data.iter().filter(|(t, _)| (crash - WINDOW_MS..=crash).contains(t)).map(|(_, id)| *id).collect();
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    match inspect(v, id, boot) {
                        Look::Zero(mut d) => {
                            let apps = apps.get_or_insert_with(app_dirs);
                            let (kind, program) = classify(&d.path, apps, &roots);
                            d.kind = kind.to_string();
                            d.program = program;
                            c.files.push(d);
                            if c.files.len() >= MAX_FILES {
                                c.extent = Extent::Full;
                                break 'vols;
                            }
                        }
                        Look::Unreadable => c.unreadable += 1,
                        Look::Fine => {}
                    }
                }
            }
            sort(&mut c.files);
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boots_after_unexpected_shutdowns() {
        // as wevtutil printed them on the 9700X workstation (2026-12-17), trimmed
        let ev = |id: u32, prov: &str, t: &str, start: &str| {
            format!("<Event xmlns='x'><System><Provider Name='{prov}'/><EventID>{id}</EventID><TimeCreated SystemTime='{t}'/></System><EventData>{start}</EventData></Event>")
        };
        let kg = |t: &str, s: &str| ev(12, "Microsoft-Windows-Kernel-General", t, &format!("<Data Name='StartTime'>{s}</Data>"));
        let kp = |t: &str| ev(41, "Microsoft-Windows-Kernel-Power", t, "<Data Name='BugcheckCode'>0</Data>");
        let xml = [
            kg("2026-12-12T12:32:08.8074080Z", "2026-12-12T12:32:08.5000000Z"),
            kg("2026-12-17T07:30:51.8074042Z", "2026-12-17T07:30:51.5000000Z"),
            kp("2026-12-17T07:31:25.2185387Z"),
            kg("2026-12-18T01:05:44.8062570Z", "2026-12-18T01:05:44.5000000Z"),
            kp("2026-12-18T01:06:17.5954743Z"),
        ]
        .concat();
        let b = boots_from_events(&xml);
        assert_eq!(b, vec![parse_time("2026-12-17T07:30:51.5Z").unwrap(), parse_time("2026-12-18T01:05:44.5Z").unwrap()]);
        // a fast startup that couldn't be resumed after a proper shutdown isn't one (9950X bench,
        // 2026-12-26, new memory), a blue screen on the way is, and so is a power cut during sleep
        let after = |data: &str| {
            boots_from_events(&[kg("2026-12-27T05:55:46.8Z", "2026-12-27T05:55:46.5Z"), ev(41, "Microsoft-Windows-Kernel-Power", "2026-12-27T05:55:51.1Z", data)].concat()).len()
        };
        assert_eq!(after("<Data Name='BugcheckCode'>0</Data><Data Name='SleepInProgress'>6</Data><Data Name='BootAppStatus'>3221225684</Data>"), 0);
        assert_eq!(after("<Data Name='BugcheckCode'>0</Data><Data Name='SleepInProgress'>0</Data><Data Name='BootAppStatus'>0</Data>"), 1);
        assert_eq!(after("<Data Name='BugcheckCode'>159</Data><Data Name='SleepInProgress'>6</Data>"), 1);
        assert_eq!(after("<Data Name='BugcheckCode'>0</Data><Data Name='SleepInProgress'>4</Data>"), 1);
        // a restart without a Kernel-Power 41 isn't one
        assert!(boots_from_events(&kg("2026-12-12T12:32:08.8Z", "2026-12-12T12:32:08.5Z")).is_empty());
    }

    #[test]
    fn journal_records() {
        let rec = |ft: i64, id: u64, reason: u32, attrs: u32, major: u16| {
            let mut r = vec![0u8; 64];
            r[0..4].copy_from_slice(&64u32.to_le_bytes());
            r[4..6].copy_from_slice(&major.to_le_bytes());
            r[8..16].copy_from_slice(&id.to_le_bytes());
            r[32..40].copy_from_slice(&ft.to_le_bytes());
            r[40..44].copy_from_slice(&reason.to_le_bytes());
            r[52..56].copy_from_slice(&attrs.to_le_bytes());
            r
        };
        // 2026-12-17 16:50:03 UTC as FILETIME
        let ft = 134_104_050_030_000_000i64;
        let b = [rec(ft, 7, 0x2, 0x20, 2), rec(ft, 8, 0x100, 0x10, 3), rec(ft + 10_000_000, 9, 0x1, 0x20, 2)].concat();
        let mut seen = Vec::new();
        usn_records(&b, |t, id, reason, attrs| {
            seen.push((t, id, reason, attrs));
            true
        });
        // the version 3 record is skipped
        assert_eq!(seen, vec![(filetime_ms(ft), 7, 0x2, 0x20), (filetime_ms(ft) + 1000, 9, 0x1, 0x20)]);
        assert_eq!(local(filetime_ms(ft)).len(), 19);
        // a cut-off record ends the walk
        let mut n = 0;
        usn_records(&b[..100], |_, _, _, _| {
            n += 1;
            true
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn sorts_damaged_files() {
        let apps = vec![(r"c:\program files\docker\docker\".to_string(), "Docker Desktop".to_string())];
        let roots = vec![r"c:\program files\".to_string(), r"c:\users\x\appdata\local\programs\".to_string()];
        let c = |p: &str| classify(p, &apps, &roots);
        assert_eq!(c(r"C:\Program Files\Docker\Docker\resources\com.docker.backend.exe"), ("program", "Docker Desktop".into()));
        assert_eq!(c(r"C:\Program Files\Foo Bar\foo.dll"), ("program", "Foo Bar".into()));
        assert_eq!(c(r"C:\Users\x\AppData\Local\Programs\cursor\Cursor.exe"), ("program", "cursor".into()));
        // a file right in Program Files belongs to no program
        assert_eq!(c(r"C:\Program Files\desktop.ini").0, "other");
        assert_eq!(c(r"C:\Users\x\AppData\Local\Programs\cursor\is-6NQQV.tmp").0, "regen");
        assert_eq!(c(r"C:\Windows\Prefetch\INSTALLERCLI.EXE-2820F435.pf").0, "regen");
        assert_eq!(c(r"C:\Users\x\AppData\Local\Temp\is-J442V.tmp\_isetup\_setup64.tmp").0, "regen");
        assert_eq!(c(r"C:\ProgramData\DockerDesktop\install-cli-log-admin.txt").0, "other");
        assert_eq!(c(r"C:\Users\x\AppData\Local\Packages\P\LocalState\DiagOutputDir\WinGet-1.log").0, "regen");
        assert_eq!(c(r"C:\ProgramData\Microsoft\Windows\Start Menu\Docker Desktop.lnk").0, "other");
        assert_eq!(c(r"C:\Users\x\AppData\Roaming\ollama app.exe\EBWebView\CertificateRevocation\6498\crl-set").0, "other");
        // Defender's copies for its offline scan, also those an older version filed under "other"
        let copy = r"C:\ProgramData\Microsoft\Windows Defender\Offline Scanner\MsMpEng.exe";
        assert_eq!(c(copy).0, "offline");
        assert_eq!(c(r"C:\ProgramData\Microsoft\Windows Defender\Platform\4.18.26110.10-0\MsMpEng.exe").0, "other");
        let old = Crash { files: vec![Damaged { path: copy.into(), size: 1, written: 0, kind: "other".into(), program: String::new() }], ..Default::default() };
        assert_eq!(Shown::from(&old).files[0].kind, "offline");
        assert!(zero_by_design(r"C:\Users\x\AppData\Local\Ollama\db.sqlite-shm"));
        assert!(zero_by_design(r"C:\x\EBWebView\BrowserMetrics-spare.pma"));
        assert!(!zero_by_design(r"C:\x\EBWebView\BrowserMetrics\BrowserMetrics-6B241247-2BE4.pma"));
    }

    fn zero(path: &str, kind: &str) -> Damaged {
        Damaged { path: path.into(), size: 3, written: 4, kind: kind.into(), program: String::new() }
    }

    /// 0.8.33 stopped at 400 files without noting it and never looked again: after the driver was
    /// installed once more the bench's list was down to 13, and three empty files had never been in it.
    /// Such a list is looked through once more, and one that was full whenever it has room.
    #[test]
    fn lists_that_were_cut_off_are_completed() {
        let kept = r#"{"crashes":[{"boot_ms":9,"crash_ms":5,"dismissed":false,"files":[{"path":"C:\\x\\a.dll","size":3,"written":4,"kind":"program","program":"x"}],"unreadable":0}]}"#;
        let old = serde_json::from_str::<State>(kept).unwrap().crashes.remove(0);
        assert!(old.unfinished() && old.extent == Extent::Unknown);
        assert!(!Crash { dismissed: true, ..old.clone() }.unfinished() && !Crash { crash_ms: 0, ..old.clone() }.unfinished());

        // the second look finds one more and gets to the end
        let found = |files: Vec<Damaged>, extent| Crash { boot_ms: 9, crash_ms: 5, files, extent, unreadable: 2, ..Default::default() };
        let mut c = old.clone();
        c.add(found(vec![zero("C:\\x\\a.dll", "program"), zero("C:\\y\\b.cat", "other")], Extent::Whole));
        assert_eq!(c.files.iter().map(|f| (f.path.as_str(), f.program.as_str())).collect::<Vec<_>>(), [("C:\\x\\a.dll", "x"), ("C:\\y\\b.cat", "")]);
        assert_eq!((c.extent, c.unfinished(), c.unreadable), (Extent::Whole, false, 2));

        // a full list waits until some of its files are repaired, and stays incomplete when the journal
        // has been overwritten by then
        let many = |n: usize| (0..n).map(|i| zero(&format!("C:\\z\\{i}"), "other")).collect::<Vec<_>>();
        let mut full = found(many(MAX_FILES), Extent::Full);
        assert!(!full.unfinished());
        full.files.truncate(10);
        assert!(full.unfinished());
        full.add(Crash { boot_ms: 9, extent: Extent::Cut, ..Default::default() });
        assert_eq!((full.extent, full.unfinished(), full.files.len(), full.crash_ms), (Extent::Cut, false, 10, 5));

        // the same for an old version's list, unless nothing hints at more files
        for (had, again, extent) in [(1, vec![], Extent::Whole), (OLD_MAX, vec![], Extent::Cut), (1, vec![zero("D:\\b", "other")], Extent::Cut)] {
            let n = had + again.len();
            let mut c = Crash { files: many(had), ..old.clone() };
            c.add(found(again, Extent::Cut));
            assert_eq!((c.extent, c.unfinished(), c.files.len(), c.unreadable), (extent, false, n, 0));
            // the state file and the window get it
            assert_eq!(serde_json::from_str::<Crash>(&serde_json::to_string(&c).unwrap()).unwrap().extent, extent);
            assert!(serde_json::to_string(&Shown::from(&c)).unwrap().contains(&format!(r#""extent":"{extent:?}""#)));
        }
    }

    #[test]
    fn time_of_the_crash() {
        assert_eq!(crash_time(&[Some(50), None, Some(70)], 0), Some(70));
        assert_eq!(crash_time(&[None, None], 0), None);
        // looked at again: the system drive's journal still holds it, or a data drive's change shortly
        // before it is left, or only one from hours before
        let known = 100 * WINDOW_MS;
        assert_eq!(crash_time(&[Some(known), None], known), Some(known));
        assert_eq!(crash_time(&[None, Some(known - WINDOW_MS)], known), Some(known));
        assert_eq!(crash_time(&[None, Some(known - WINDOW_MS - 1)], known), None);

        // journals: never overwritten, back to the ten minutes' start, and one second too short
        let j = |from| Journal { last_before: Vec::new(), data: Vec::new(), from };
        assert!(!j(None).lacks(known) && !j(Some(known - WINDOW_MS)).lacks(known) && j(Some(known - WINDOW_MS + 1000)).lacks(known));
    }

    #[test]
    fn zero_detection() {
        let mut z = std::io::Cursor::new(vec![0u8; 3 << 20]);
        assert_eq!(all_zero(&mut z, 3 << 20), Some(true));
        let mut v = vec![0u8; 3 << 20];
        v[(2 << 20) + 5] = 1;
        assert_eq!(all_zero(&mut std::io::Cursor::new(v), 3 << 20), Some(false));
        // a large file is sampled: the last byte is always read
        let mut big = vec![0u8; (FULL_READ + 4096) as usize];
        *big.last_mut().unwrap() = 9;
        assert_eq!(all_zero(&mut std::io::Cursor::new(big), FULL_READ + 4096), Some(false));
    }

    #[test]
    fn window_report_leaves_out_file_times() {
        let f = Damaged { path: "C:\\a".into(), size: 1, written: 134_104_050_030_000_123, kind: "regen".into(), program: String::new() };
        let c = Crash { files: vec![f.clone()], ..Default::default() };
        let r = Report { crash: Some(Shown::from(&c)), ..Default::default() };
        let w = serde_json::to_string(&r).unwrap();
        assert!(!w.contains("written") && w.contains("need_admin"));
        // the state file keeps them
        assert!(serde_json::to_string(&c).unwrap().contains("134104050030000123"));
    }

    /// Pretends the PC crashed just now: plants a zero-filled file in a temporary folder, under
    /// %LOCALAPPDATA%\Programs and in the profile, checks the last ten minutes and lists everything
    /// found (also what normal work leaves all zero, to see what would be shown wrongly). Elevated:
    /// cargo test --lib live_crash_files_planted -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_crash_files_planted() {
        if !util::is_admin() {
            println!("not elevated");
            return;
        }
        let planted = [
            std::env::temp_dir().join("rigwise-zero-test.tmp"),
            std::path::PathBuf::from(util::env("LOCALAPPDATA")).join(r"Programs\RigWiseZeroTest\zero.dll"),
            std::path::PathBuf::from(util::env("USERPROFILE")).join("rigwise-zero-test.dat"),
        ];
        for p in &planted {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![0u8; 5000]).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let t = std::time::Instant::now();
        let boot = now_ms();
        let c = scan(&[(boot, 0)]).remove(0);
        println!("crash {} files {} unreadable {} in {:.1} s", local(c.crash_ms), c.files.len(), c.unreadable, t.elapsed().as_secs_f64());
        for f in &c.files {
            println!("  {:7} {:>10} {} [{}]", f.kind, f.size, f.path, f.program);
        }
        for p in &planted {
            let ps = p.to_string_lossy().to_string();
            let hit = c.files.iter().find(|f| f.path.eq_ignore_ascii_case(&ps));
            println!("planted {ps}: {:?}", hit.map(|f| (&f.kind, &f.program)));
            assert!(hit.is_some());
        }
        // a list that lacks two of them is completed by a second look at the same crash
        let mut short = Crash { files: c.files.iter().filter(|f| f.path.ends_with(".tmp")).cloned().collect(), extent: Extent::Unknown, ..c.clone() };
        assert!(short.unfinished());
        short.add(scan(&[(boot, c.crash_ms)]).remove(0));
        println!("again: {} files, {:?}", short.files.len(), short.extent);
        for p in &planted {
            assert!(short.files.iter().any(|f| f.path.eq_ignore_ascii_case(&p.to_string_lossy())), "{}", p.display());
            let _ = std::fs::remove_file(p);
        }
        assert_eq!(scan(&[(boot, 1)]).remove(0).crash_ms, 0, "a crash that no journal holds");
        let _ = std::fs::remove_dir(planted[1].parent().unwrap());
    }

    /// What the check finds on this PC (elevated): cargo test --lib live_crash_files -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_crash_files() {
        let boots = unexpected_boots().unwrap();
        println!("boots after unexpected shutdowns: {:?}", boots.iter().map(|b| local(*b)).collect::<Vec<_>>());
        if !util::is_admin() {
            println!("not elevated: the change journals can't be read");
            return;
        }
        let t = std::time::Instant::now();
        for c in scan(&boots.iter().map(|b| (*b, 0)).collect::<Vec<_>>()) {
            println!("boot {} crash {} files {} {:?} unreadable {}", local(c.boot_ms), if c.crash_ms > 0 { local(c.crash_ms) } else { "not in the journals".into() }, c.files.len(), c.extent, c.unreadable);
            for f in &c.files {
                println!("  {:7} {:>10} {} {}", f.kind, f.size, f.path, f.program);
            }
        }
        println!("{:.1} s", t.elapsed().as_secs_f64());
    }
}
