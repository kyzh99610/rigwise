//! 做镜像 (the data recovery page): a failing drive read out into a file on another drive, once and gently, so
//! that the search for its files reads the copy. The order is that of GNU ddrescue: first what reads well, with a
//! jump over places that don't, then the rest from the other side, and at last the bad places sector by sector.
//!
//! - The drive is opened for reading only.
//! - What couldn't be read is written down beside the image (`disk.map`, in ddrescue's own format, so either tool
//!   can go on where the other stopped), and is said wherever the image is used.
//! - An image is never made on the drive it is of, and none of the running Windows' drive: what is read changes
//!   while it is read.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::progress::Reporter;
use crate::undelete::{self, stopped, Breaker, Source, Volume};
use crate::util::{self, fmt_size, log};

const TASK_ITEM: &str = "imaging";

// ------------------------------------------------------------------ which places were read

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mark {
    /// not tried yet
    New,
    /// a block with a place in it that can't be read
    Torn,
    /// what lies between the readable ends of such a block
    Inner,
    Bad,
    Done,
}

const SIGNS: [(Mark, char); 5] = [(Mark::New, '?'), (Mark::Torn, '*'), (Mark::Inner, '/'), (Mark::Bad, '-'), (Mark::Done, '+')];

/// Every place of the drive has one mark: where a stretch begins, and which; it ends where the next begins.
#[derive(Clone, Debug, PartialEq)]
struct Map {
    size: u64,
    from: BTreeMap<u64, Mark>,
}

impl Map {
    fn new(size: u64) -> Map {
        Map { size, from: BTreeMap::from([(0, Mark::New)]) }
    }

    fn at(&self, at: u64) -> Mark {
        self.from.range(..=at).next_back().map_or(Mark::New, |e| *e.1)
    }

    fn set(&mut self, at: u64, len: u64, m: Mark) {
        let end = (at + len).min(self.size);
        if at >= end {
            return;
        }
        let after = (end < self.size).then(|| self.at(end));
        let before = at.checked_sub(1).map(|b| self.at(b));
        let inside: Vec<u64> = self.from.range(at..=end).map(|e| *e.0).collect();
        inside.iter().for_each(|k| _ = self.from.remove(k));
        if before != Some(m) {
            self.from.insert(at, m);
        }
        if let Some(a) = after.filter(|a| *a != m) {
            self.from.insert(end, a);
        }
    }

    fn all(&self) -> impl Iterator<Item = (u64, u64, Mark)> + '_ {
        let ends = self.from.keys().skip(1).copied().chain([self.size]);
        self.from.iter().zip(ends).map(|((at, m), end)| (*at, end - at, *m))
    }

    fn of(&self, m: Mark) -> Vec<(u64, u64)> {
        self.all().filter(|p| p.2 == m).map(|p| (p.0, p.1)).collect()
    }

    fn sum(&self, m: Mark) -> u64 {
        self.all().filter(|p| p.2 == m).map(|p| p.1).sum()
    }

    fn text(&self, source: &str) -> String {
        let mut s = format!("# Mapfile. Created by RigWise, readable by GNU ddrescue\n# Source: {source}\n# current_pos  current_status  current_pass\n0x00000000     {}               1\n#      pos        size  status\n", if self.sum(Mark::Done) + self.sum(Mark::Bad) == self.size { '+' } else { '?' });
        for (at, len, m) in self.all() {
            let sign = SIGNS.iter().find(|s| s.0 == m).map_or('?', |s| s.1);
            s.push_str(&format!("0x{at:08X}  0x{len:08X}  {sign}\n"));
        }
        s
    }

    /// The map, and what it says of the drive it is of ("" when ddrescue wrote it).
    fn read(text: &str) -> Option<(Map, String)> {
        let source = text.lines().find_map(|l| l.strip_prefix("# Source: ")).unwrap_or_default().trim().to_string();
        let number = |s: &str| match s.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        };
        // the first line that isn't a remark tells where it was
        let (mut from, mut end) = (BTreeMap::new(), 0u64);
        for l in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).skip(1) {
            let mut w = l.split_whitespace();
            let (at, len, sign) = (number(w.next()?)?, number(w.next()?)?, w.next()?);
            let m = SIGNS.iter().find(|s| sign.starts_with(s.1))?.0;
            if at != end || len == 0 {
                return None;
            }
            end = at.checked_add(len)?;
            if from.values().next_back() != Some(&m) {
                from.insert(at, m);
            }
        }
        (end > 0).then_some((Map { size: end, from }, source))
    }
}

// ------------------------------------------------------------------ reading

/// The file the image goes into, or a made-up one in a test.
trait Sink {
    fn write(&mut self, at: u64, b: &[u8]) -> std::io::Result<()>;
}

impl Sink for File {
    fn write(&mut self, mut at: u64, mut b: &[u8]) -> std::io::Result<()> {
        while !b.is_empty() {
            let n = self.seek_write(b, at)?;
            if n == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            at += n as u64;
            b = &b[n..];
        }
        Ok(())
    }
}

#[derive(Debug)]
enum End {
    Finished,
    Stopped,
    /// the drive doesn't answer any more
    Gone,
    Write(std::io::Error),
}

const BLOCK: u64 = 1 << 20;
const PIECE: u64 = 64 << 10;
const SECTOR: u64 = 4096;
/// A block that took this long lies in a bad area, even when it could be read at last.
const SLOW: Duration = Duration::from_secs(3);

struct Job<'a> {
    src: &'a dyn Source,
    to: &'a mut dyn Sink,
    map: &'a mut Map,
    /// whether the drive is still there
    there: &'a dyn Fn() -> bool,
    /// (map, which round): called often, and says whether to go on
    tick: &'a mut dyn FnMut(&Map, u8) -> bool,
    slow: Duration,
    buf: Vec<u8>,
}

impl Job<'_> {
    /// Copies one piece. Ok(None): it can't be read; Ok(Some(true)): it could, but only slowly.
    fn copy(&mut self, at: u64, len: u64) -> Result<Option<bool>, End> {
        let b = &mut self.buf[..len as usize];
        let start = Instant::now();
        if self.src.read(at, b).is_err() {
            if stopped() {
                return Err(End::Stopped);
            }
            return if (self.there)() { Ok(None) } else { Err(End::Gone) };
        }
        let slow = start.elapsed() > self.slow;
        // the file is made of zeros to begin with, and takes no room for them where the drive can do that
        if b.iter().any(|x| *x != 0) {
            self.to.write(at, b).map_err(End::Write)?;
        }
        self.map.set(at, len, Mark::Done);
        Ok(Some(slow))
    }

    fn go_on(&mut self, round: u8) -> Result<(), End> {
        if (self.tick)(self.map, round) && !stopped() { Ok(()) } else { Err(End::Stopped) }
    }

    /// Goes over everything not tried yet. `jump`: over more and more after a place that can't be read, or only
    /// slowly: bad places lie together, and each try costs a dying drive minutes of its life.
    fn sweep(&mut self, back: bool, jump: bool, round: u8) -> Result<(), End> {
        let most = (self.map.size / 100).clamp(BLOCK, 1 << 30);
        let mut open = self.map.of(Mark::New);
        if back {
            open.reverse();
        }
        let mut skip = 0;
        for (from, len) in open {
            let end = from + len;
            let (mut a, mut b) = (from, end);
            while a < b {
                self.go_on(round)?;
                let n = BLOCK.min(b - a);
                let at = if back { b - n } else { a };
                let got = self.copy(at, n)?;
                if got.is_none() {
                    self.map.set(at, n, Mark::Torn);
                }
                skip = match got {
                    Some(false) => 0,
                    _ if !jump => 0,
                    _ => (skip * 2).clamp(BLOCK, most),
                };
                if back { b = at.saturating_sub(skip).max(a) } else { a = (at + n + skip).min(b) }
            }
        }
        Ok(())
    }

    /// The ends of a block that couldn't be read, up to where the bad place begins.
    fn trim(&mut self) -> Result<(), End> {
        for (from, len) in self.map.of(Mark::Torn) {
            // several of them can have grown together
            let mut at = from;
            while at < from + len {
                let end = (at - at % BLOCK + BLOCK).min(from + len);
                let (mut a, mut b) = (at, end);
                while a < b {
                    self.go_on(4)?;
                    let n = PIECE.min(b - a);
                    if self.copy(a, n)?.is_none() {
                        break;
                    }
                    a += n;
                }
                while b > a + PIECE {
                    self.go_on(4)?;
                    if self.copy(b - PIECE, PIECE)?.is_none() {
                        break;
                    }
                    b -= PIECE;
                }
                self.map.set(a, b - a, Mark::Inner);
                at = end;
            }
        }
        Ok(())
    }

    fn scrape(&mut self, what: Mark) -> Result<(), End> {
        for (from, len) in self.map.of(what) {
            let mut at = from;
            while at < from + len {
                self.go_on(5)?;
                let n = (SECTOR - at % SECTOR).min(from + len - at);
                if self.copy(at, n)?.is_none() {
                    self.map.set(at, n, Mark::Bad);
                }
                at += n;
            }
        }
        Ok(())
    }

    fn run(&mut self, again: bool) -> End {
        let mut all = || {
            self.sweep(false, true, 1)?;
            self.sweep(true, true, 2)?;
            self.sweep(false, false, 3)?;
            self.trim()?;
            self.scrape(Mark::Inner)?;
            // once more, when the user asks for it: some places read at the tenth try
            if again { self.scrape(Mark::Bad) } else { Ok(()) }
        };
        all().err().unwrap_or(End::Finished)
    }
}

// ------------------------------------------------------------------ the drives

#[derive(Serialize, Clone, Debug, Default)]
pub struct Disk {
    pub number: u32,
    /// `disk:1`, as `undelete::partitions` and `undelete::scan` take it
    pub id: String,
    pub name: String,
    pub size: u64,
    pub removable: bool,
    pub letters: Vec<String>,
    /// why no image of it can be made, "" = one can
    pub block: String,
}

struct About {
    name: String,
    serial: String,
    removable: bool,
    usb: bool,
}

/// STORAGE_DEVICE_DESCRIPTOR, which Windows itself asks every disk for.
fn about(number: u32) -> Option<About> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const BUS_USB: u32 = 7;
    let f = crate::wipe::open_unread(&format!(r"\\.\PhysicalDrive{number}"))?;
    let b = crate::wipe::control(&f, IOCTL_STORAGE_QUERY_PROPERTY, &[0u8; 12], 2048).ok()?;
    let text = |at: usize| {
        let from = undelete::u32_at(&b, at).filter(|n| *n > 0)? as usize;
        let s = b.get(from..)?.split(|c| *c == 0).next()?;
        Some(String::from_utf8_lossy(s).trim().to_string())
    };
    let name = [text(12), text(16)].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    Some(About { name, serial: text(24).unwrap_or_default(), removable: *b.get(10)? != 0, usb: undelete::u32_at(&b, 28) == Some(BUS_USB) })
}

/// Is the drive of this volume connected by USB?
pub fn on_usb(id: &str) -> bool {
    crate::wipe::disks_of_volume(id.trim_end_matches('\\')).unwrap_or_default().iter().any(|d| about(*d).is_some_and(|a| a.usb))
}

fn disk_size(number: u32) -> Option<u64> {
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
    let f = crate::wipe::open_unread(&format!(r"\\.\PhysicalDrive{number}"))?;
    undelete::u64_at(&crate::wipe::control(&f, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256).ok()?, 24).filter(|n| *n > 0)
}

/// What tells a drive from another one, as a number that says nothing about it.
pub fn identity(number: u32) -> String {
    use sha2::{Digest, Sha256};
    let a = about(number);
    let (name, serial) = a.map(|a| (a.name, a.serial)).unwrap_or_default();
    let sum = Sha256::digest(format!("{name}\n{serial}\n{}", disk_size(number).unwrap_or(0)));
    sum.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// The disks of this PC.
pub fn disks() -> Vec<Disk> {
    let system = crate::wipe::disks_of_volume(&format!(r"\\.\{}", util::system_drive())).unwrap_or_default();
    let letters: Vec<(u32, String)> = undelete::volume_ids()
        .iter()
        .filter_map(|v| Some((crate::wipe::letter_of(v).filter(|l| !l.is_empty())?, crate::wipe::disks_of_volume(v.trim_end_matches('\\'))?)))
        .flat_map(|(l, all)| all.into_iter().map(move |d| (d, l.clone())))
        .collect();
    let mut out = vec![];
    for number in 0..64 {
        let (Some(a), Some(size)) = (about(number), disk_size(number)) else { continue };
        let mut own: Vec<String> = letters.iter().filter(|l| l.0 == number).map(|l| l.1.clone()).collect();
        own.sort();
        out.push(Disk {
            number,
            id: format!("disk:{number}"),
            name: a.name,
            size,
            removable: a.removable,
            letters: own,
            block: if system.contains(&number) { tr!("Windows 正在这块盘上运行，边读边变，做出来的镜像前后对不上。要救它，请把它接到另一台电脑上再做。") } else { String::new() },
        });
    }
    out
}

// ------------------------------------------------------------------ the images

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub path: String,
    /// how large the drive was
    pub size: u64,
    /// read out so far
    pub done: u64,
    /// tried, and couldn't be read
    pub bad: u64,
    /// everything was tried
    pub over: bool,
    /// the drive it is of is connected: its number
    pub disk: Option<u32>,
}

const FOLDER: &str = "RigWise-Image";

fn map_of(image: &Path) -> PathBuf {
    image.with_extension("map")
}

fn look(image: &Path) -> Option<Image> {
    let text = std::fs::read(map_of(image)).ok().filter(|b| b.len() < 64 << 20)?;
    let (map, _) = Map::read(&String::from_utf8_lossy(&text))?;
    (std::fs::metadata(image).ok()?.len() == map.size).then(|| {
        let (done, bad) = (map.sum(Mark::Done), map.sum(Mark::Bad));
        Image { path: image.to_string_lossy().into_owned(), size: map.size, done, bad, over: done + bad == map.size, disk: None }
    })
}

/// The images RigWise made, on every drive that has a letter.
pub fn images() -> Vec<Image> {
    let mut out = vec![];
    for d in undelete::drives().iter().filter(|d| !d.letter.is_empty() && !d.raw) {
        let Ok(all) = std::fs::read_dir(format!("{}\\", d.letter)) else { continue };
        for e in all.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(FOLDER)) {
            let image = e.path().join("disk.img");
            let Some(mut one) = look(&image) else { continue };
            if !one.over || one.bad > 0 {
                let source = source_of(&image);
                one.disk = disks().iter().find(|d| d.block.is_empty() && identity(d.number) == source).map(|d| d.number);
            }
            out.push(one);
        }
    }
    out
}

fn source_of(image: &Path) -> String {
    std::fs::read_to_string(map_of(image)).ok().and_then(|t| Map::read(&t)).map(|m| m.1).unwrap_or_default()
}

/// How many bytes of an image are holes because the drive couldn't be read there. 0: all of it was, or nobody
/// wrote down what wasn't.
pub fn unread(image: &str) -> u64 {
    look(Path::new(image)).map_or(0, |i| i.size - i.done)
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Made {
    pub image: Image,
    pub stopped: bool,
    /// why it ended early, "" = it didn't, or the user stopped it
    pub why: String,
}

/// the last image that was made: the only one `show` opens
static LAST: Mutex<String> = Mutex::new(String::new());

pub fn show() -> Result<String, String> {
    let f = LAST.lock().unwrap_or_else(|e| e.into_inner()).clone();
    crate::space::show_in_explorer(&f)
}

/// Whether an image of `size` bytes fits on a drive: "yes", "no", or "maybe" where zeros take no room.
fn fits(size: u64, d: &undelete::Drive) -> &'static str {
    match d.fs.as_str() {
        "FAT" | "FAT32" if size > u32::MAX as u64 => "no",
        _ if d.free > size + (64 << 20) => "yes",
        "NTFS" if d.free > 1 << 30 => "maybe",
        _ => "no",
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Target {
    pub letter: String,
    pub label: String,
    pub free: u64,
    pub fits: &'static str,
}

/// The drives an image of this disk can go to.
pub fn targets(number: u32) -> Result<Vec<Target>, String> {
    let size = disk_size(number).ok_or_else(gone)?;
    let elsewhere = |d: &undelete::Drive| crate::wipe::disks_of_volume(d.id.trim_end_matches('\\')).is_some_and(|all| !all.contains(&number));
    Ok(undelete::drives().into_iter().filter(|d| !d.letter.is_empty() && !d.raw && d.block.is_empty() && elsewhere(d)).map(|d| Target { fits: fits(size, &d), letter: d.letter, label: d.label, free: d.free }).collect())
}

fn gone() -> String {
    tr!("找不到这块盘了，它可能断开了。重新插好再试。")
}

fn sparse(f: &File) -> bool {
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    crate::wipe::control(f, FSCTL_SET_SPARSE, &[], 0).is_ok()
}

/// Reads a disk out into a new image on the drive `letter`.
pub fn make(number: u32, letter: &str, rep: &Reporter) -> Result<Made, String> {
    let d = disks().into_iter().find(|d| d.number == number).ok_or_else(gone)?;
    if !d.block.is_empty() {
        return Err(d.block);
    }
    let to = targets(number)?.into_iter().find(|t| t.letter.eq_ignore_ascii_case(letter)).ok_or_else(|| tr!("找不到要存到的那个盘了，请重新选一个。"))?;
    if to.fits == "no" {
        return Err(tr!("{letter} 放不下这个镜像：它最大要 {need}，那里只剩 {free}；FAT32 格式的盘也存不下 4 GB 以上的文件。", letter = to.letter, need = fmt_size(d.size), free = fmt_size(to.free)));
    }
    let folder = PathBuf::from(format!("{}\\", to.letter)).join(format!("{FOLDER} {}", chrono::Local::now().format("%Y-%m-%d %H%M%S")));
    let said = |e: std::io::Error| tr!("没能在 {letter} 上建镜像：{e}", letter = to.letter.clone(), e);
    std::fs::create_dir(&folder).map_err(said)?;
    let image = folder.join("disk.img");
    let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&image).map_err(said)?;
    let holes = sparse(&f);
    if let Err(e) = f.set_len(d.size) {
        drop(f);
        let _ = std::fs::remove_file(&image);
        let _ = std::fs::remove_dir(&folder);
        return Err(said(e));
    }
    log(&format!("Image of disk {number} ({}, {}) on {}, sparse {holes}", d.name, fmt_size(d.size), to.letter));
    read_out(&d, f, &image, Map::new(d.size), false, rep)
}

/// Goes on with an image that isn't finished, or tries the bad places of a finished one once more.
pub fn resume(path: &str, rep: &Reporter) -> Result<Made, String> {
    let image = images().into_iter().find(|i| i.path == path).ok_or_else(|| tr!("找不到这个镜像了，请重新查看。"))?;
    let d = image.disk.and_then(|n| disks().into_iter().find(|d| d.number == n && d.size == image.size)).ok_or_else(|| tr!("这个镜像是从另一块盘读出来的，那块盘现在没接上。接好它再继续。"))?;
    let file = PathBuf::from(path);
    let (map, _) = std::fs::read_to_string(map_of(&file)).ok().and_then(|t| Map::read(&t)).ok_or_else(|| tr!("镜像旁边的记录读不懂了，没法接着做。请重新做一个。"))?;
    let f = std::fs::OpenOptions::new().read(true).write(true).open(&file).map_err(|e| tr!("打不开这个镜像：{e}", e))?;
    // a link in its place would lead this process' writing somewhere else
    if util::final_path(&f).is_none_or(|p| !p.trim_start_matches(r"\\?\").eq_ignore_ascii_case(path)) {
        return Err(tr!("打不开这个镜像：{e}", e = path));
    }
    log(&format!("Going on with an image of disk {} ({}): {} read, {} bad", d.number, d.name, fmt_size(image.done), fmt_size(image.bad)));
    read_out(&d, f, &file, map, image.over, rep)
}

fn read_out(d: &Disk, mut f: File, image: &Path, mut map: Map, again: bool, rep: &Reporter) -> Result<Made, String> {
    undelete::begin();
    let _breaker = Breaker::new();
    let source = identity(d.number);
    let src = Volume::open(&format!(r"\\.\PhysicalDrive{}", d.number)).map_err(|e| tr!("打不开这块盘：{e}", e))?;
    let write_map = |m: &Map| util::write_atomic(&map_of(image), m.text(&source));
    write_map(&map).map_err(|e| tr!("没能在 {letter} 上建镜像：{e}", letter = image.to_string_lossy().chars().take(2).collect::<String>(), e))?;
    let (start, first) = (Instant::now(), map.sum(Mark::Done));
    let (mut shown, mut saved) = (Instant::now(), Instant::now());
    let mut tick = |m: &Map, round: u8| {
        if shown.elapsed() > Duration::from_millis(500) {
            shown = Instant::now();
            let (done, bad, all) = (m.sum(Mark::Done), m.sum(Mark::Bad), fmt_size(m.size));
            let secs = start.elapsed().as_secs_f64();
            let read = fmt_size(done);
            let text = match round {
                1 if secs > 10.0 && done > first => {
                    let left = (m.size - done) as f64 * secs / (done - first) as f64;
                    tr!("先读好读的地方：{read} / {all}，大约还要 {m} 分钟…", read, all, m = (left / 60.0).ceil() as u64)
                }
                1 => tr!("先读好读的地方：{read} / {all}…", read, all),
                2 | 3 => tr!("再读刚才跳过的地方：{read} / {all}…", read, all),
                _ => tr!("一小块一小块读有坏道的地方：还剩 {left}，读不出来的 {bad}…", left = fmt_size(m.size - done - bad), bad = fmt_size(bad)),
            };
            rep.progress(TASK_ITEM, "run", &text, Some((done + bad) as f64 * 100.0 / m.size as f64));
        }
        if saved.elapsed() > Duration::from_secs(20) {
            saved = Instant::now();
            let _ = write_map(m);
        }
        true
    };
    let there = || Volume::open(&format!(r"\\.\PhysicalDrive{}", d.number)).is_ok_and(|v| v.size() == d.size) && identity(d.number) == source;
    let end = Job { src: &src, to: &mut f, map: &mut map, there: &there, tick: &mut tick, slow: SLOW, buf: vec![0; BLOCK as usize] }.run(again);
    let kept = f.sync_all().and_then(|_| write_map(&map));
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = image.to_string_lossy().into_owned();
    let (done, bad) = (map.sum(Mark::Done), map.sum(Mark::Bad));
    log(&format!("  {end:?}: {} read, {} bad, {} s", fmt_size(done), fmt_size(bad), start.elapsed().as_secs()));
    let why = match (&end, kept) {
        (End::Gone, _) => tr!("这块盘读到一半断开了。已经读出来的都留着：重新插好它，再点“接着做”。"),
        (End::Write(e), _) => tr!("镜像写不下去了：{e}。已经读出来的都留着，腾出地方以后再点“接着做”。", e),
        (_, Err(e)) => tr!("没能把哪些地方读过记下来：{e}", e),
        _ => String::new(),
    };
    let image = Image { path: image.to_string_lossy().into_owned(), size: map.size, done, bad, over: done + bad == map.size, disk: Some(d.number) };
    Ok(Made { image, stopped: matches!(end, End::Stopped), why })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    impl Sink for Vec<u8> {
        fn write(&mut self, at: u64, b: &[u8]) -> std::io::Result<()> {
            if at as usize + b.len() > self.len() {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            self[at as usize..][..b.len()].copy_from_slice(b);
            Ok(())
        }
    }

    /// A drive with bad places, and one that counts how often it was asked.
    struct Dying {
        d: Vec<u8>,
        bad: Vec<std::ops::Range<u64>>,
        asked: Cell<u64>,
        /// gone after so many reads
        dies: u64,
    }

    impl Source for Dying {
        fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.asked.set(self.asked.get() + 1);
            if self.asked.get() > self.dies || self.bad.iter().any(|r| at < r.end && at + buf.len() as u64 > r.start) {
                return Err(std::io::ErrorKind::Other.into());
            }
            self.d.read(at, buf)
        }

        fn size(&self) -> u64 {
            self.d.len() as u64
        }
    }

    fn dying(size: usize, bad: &[std::ops::Range<u64>]) -> Dying {
        let d = (0..size).map(|i| if i >> 20 & 7 == 5 { 0 } else { (i / 5) as u8 | 1 }).collect();
        Dying { d, bad: bad.to_vec(), asked: Cell::new(0), dies: u64::MAX }
    }

    fn run(src: &Dying, out: &mut Vec<u8>, map: &mut Map, again: bool, most: u64) -> End {
        let there = || src.asked.get() <= src.dies;
        let mut n = 0;
        let mut tick = |_: &Map, _: u8| {
            n += 1;
            n <= most
        };
        Job { src, to: out, map, there: &there, tick: &mut tick, slow: SLOW, buf: vec![0; BLOCK as usize] }.run(again)
    }

    #[test]
    fn only_bad_sectors_are_missing() {
        undelete::begin();
        // one sector, a stretch over the edge of a block, the very end
        let size = (40 << 20) + 5000;
        let src = dying(size, &[(3 << 20) + 9000..(3 << 20) + 9010, (20 << 20) - 6000..(20 << 20) + 90_000, size as u64 - 10..size as u64]);
        let (mut out, mut map) = (vec![0; size], Map::new(size as u64));
        assert!(matches!(run(&src, &mut out, &mut map, false, u64::MAX), End::Finished));
        let bad = map.of(Mark::Bad);
        assert_eq!(bad, [((3 << 20) + 8192, 4096), ((20 << 20) - 8192, 8192 + 90_112), ((40 << 20) + 4096, 904)]);
        assert_eq!(map.sum(Mark::Bad) + map.sum(Mark::Done), size as u64);
        for (at, len, m) in map.all() {
            let r = at as usize..(at + len) as usize;
            if m == Mark::Done { assert!(out[r.clone()] == src.d[r]) } else { assert!(out[r].iter().all(|b| *b == 0)) }
        }
        // a second round asks for the bad places only
        let asked = src.asked.get();
        assert!(matches!(run(&src, &mut out, &mut map, true, u64::MAX), End::Finished));
        assert_eq!(src.asked.get() - asked, bad.iter().map(|b| b.1.div_ceil(4096)).sum::<u64>());
    }

    #[test]
    fn it_goes_on_where_it_stopped() {
        undelete::begin();
        let size = 30 << 20;
        let bad = [(10 << 20)..(10 << 20) + 1];
        let mut src = dying(size, &bad);
        let (mut out, mut map) = (vec![0; size], Map::new(size as u64));
        assert!(matches!(run(&src, &mut out, &mut map, false, 5), End::Stopped));
        assert_eq!((map.of(Mark::Done), map.of(Mark::New)), (vec![(0, 5 << 20)], vec![(5 << 20, 25 << 20)]));
        // the drive drops out: what comes after isn't called bad
        src.dies = src.asked.get() + 3;
        assert!(matches!(run(&src, &mut out, &mut map, false, u64::MAX), End::Gone));
        assert_eq!((map.sum(Mark::Done), map.sum(Mark::Torn), map.sum(Mark::Bad)), (8 << 20, 0, 0));
        // what was written down is enough to go on
        let (mut map, source) = Map::read(&map.text("abc")).unwrap();
        assert_eq!(source, "abc");
        src.dies = u64::MAX;
        assert!(matches!(run(&src, &mut out, &mut map, false, u64::MAX), End::Finished));
        assert_eq!(map.of(Mark::Bad), [(10 << 20, 4096)]);
        // no room on the other drive
        let mut short = vec![0; 3 << 20];
        assert!(matches!(run(&dying(size, &[]), &mut short, &mut Map::new(size as u64), false, u64::MAX), End::Write(_)));
    }

    #[test]
    fn bad_areas_are_jumped_over_first() {
        undelete::begin();
        let size = 400 << 20;
        // a fourth of it can't be read
        let src = dying(size, &[(100 << 20)..(200 << 20)]);
        let mut map = Map::new(size as u64);
        let mut early = 0;
        let mut out = vec![0; size];
        let mut tick = |m: &Map, round: u8| {
            early = m.sum(Mark::Done);
            round < 2
        };
        let end = Job { src: &src, to: &mut out, map: &mut map, there: &|| true, tick: &mut tick, slow: SLOW, buf: vec![0; BLOCK as usize] }.run(false);
        assert!(matches!(end, End::Stopped));
        // nearly all that is good was read before the bad area was looked into
        assert!(early >= 296 << 20 && map.sum(Mark::Torn) <= 30 << 20, "{early} {}", map.sum(Mark::Torn));
    }

    #[test]
    fn a_map_of_ddrescue() {
        let text = "# Mapfile. Created by GNU ddrescue version 1.27\n# Command line: ddrescue /dev/sdb disk.img disk.map\n# current_pos  current_status  current_pass\n0x00120000     ?               1\n#      pos        size  status\n0x00000000  0x00100000  +\n0x00100000  0x00010000  *\n0x00110000  0x00001000  -\n0x00111000  0x000EF000  ?\n";
        let (m, source) = Map::read(text).unwrap();
        assert_eq!((m.size, m.sum(Mark::Done), m.sum(Mark::Bad), source.as_str()), (0x20_0000, 0x10_0000, 0x1000, ""));
        assert_eq!(Map::read(&m.text("x")).unwrap().0, m);
        assert_eq!(Map::read("nothing"), None);
        assert_eq!(Map::read(&text.replace("0x00110000", "0x00110001")), None, "a gap");
    }

    #[test]
    fn marks_stay_in_one_row() {
        let mut m = Map::new(100);
        for (at, len, k) in [(10, 10, Mark::Done), (20, 10, Mark::Done), (15, 30, Mark::Bad), (0, 100, Mark::Done), (90, 50, Mark::Torn), (95, 5, Mark::Done), (0, 0, Mark::Bad)] {
            m.set(at, len, k);
            assert_eq!(m.all().map(|p| p.1).sum::<u64>(), 100);
            let marks: Vec<Mark> = m.from.values().copied().collect();
            assert!(marks.windows(2).all(|w| w[0] != w[1]), "{m:?}");
        }
        assert_eq!(m.of(Mark::Torn), [(90, 5)]);
    }

    /// Reads only: the disks, the images that are there, and where one of RIGWISE_IMAGE_DISK could go.
    #[test]
    #[ignore]
    fn live_imaging() {
        disks().iter().for_each(|d| println!("{} {} {} removable {} {:?} | {}", d.number, d.name, fmt_size(d.size), d.removable, d.letters, d.block));
        images().iter().for_each(|i| println!("{i:?}"));
        let Some(n) = std::env::var("RIGWISE_IMAGE_DISK").ok().and_then(|n| n.parse().ok()) else { return };
        println!("{:?}", targets(n));
        // RIGWISE_IMAGE_TO=<letter> makes one there
        if let Ok(to) = std::env::var("RIGWISE_IMAGE_TO") {
            println!("{:?}", make(n, &to, &Reporter::silent("test")));
        }
    }
}
