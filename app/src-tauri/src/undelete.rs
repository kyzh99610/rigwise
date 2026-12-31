//! 找回误删的文件 (the disk page): what a volume still knows about deleted files, and their content copied to
//! another drive. The maintainer's wish, 2026-12-30.
//!
//! - The volume is opened for reading only; nothing on it changes, by the search or by the copying.
//! - Found files are never written to the volume they come from: that could take the place of the next one.
//! - A place that another file uses by now, or that an SSD has emptied (TRIM), is said to be gone, never offered.
//!   Whether a file is really whole nobody can know, so the page says "probably".
//! - Names of files stay in memory: the log gets numbers only.
//!
//! undel_ntfs.rs and undel_fat.rs read what the file system remembers, undel_raw.rs looks for photos, videos and
//! documents by what is in them, undel_parts.rs finds volumes that Windows doesn't open any more, and imaging.rs
//! copies a failing drive, so that the search reads the copy.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::progress::Reporter;
use crate::util::{self, fmt_size, log};
use crate::undel_parts::{self, Boot, Window};
use crate::{undel_fat, undel_ntfs, undel_raw};

const TASK_ITEM: &str = "undelete";

// ------------------------------------------------------------------ what the readers share

/// Somewhere to read bytes from: a volume, or a made-up one in a test.
///
/// What is read may be damaged, or a stick somebody made up to harm: the readers take no length and no place for
/// granted, so nothing asks for more memory than the volume can fill, and every long loop can be stopped.
pub trait Source {
    fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()>;
    fn size(&self) -> u64;
    /// So many bytes couldn't be read: whoever counts them can say so.
    fn missed(&self, _bytes: u64) {}
}

/// Reads around the places that can't be read, down to pieces of `least` bytes; those stay zeros. The answer is
/// how many bytes that were.
pub fn read_most(src: &dyn Source, at: u64, buf: &mut [u8], least: usize) -> u64 {
    // behind the end there is nothing that could be lost: an old list may name places a smaller volume no longer has
    let room = src.size().saturating_sub(at).min(buf.len() as u64) as usize;
    let (buf, beyond) = buf.split_at_mut(room);
    beyond.fill(0);
    if room == 0 {
        return 0;
    }
    if src.read(at, buf).is_ok() {
        return 0;
    }
    if buf.len() <= least || stopped() {
        buf.fill(0);
        src.missed(buf.len() as u64);
        return buf.len() as u64;
    }
    let half = (buf.len() / 2).next_multiple_of(least);
    let (a, b) = buf.split_at_mut(half);
    read_most(src, at, a, least) + read_most(src, at + half as u64, b, least)
}

/// Counts what couldn't be read.
struct Counted<'a> {
    src: &'a dyn Source,
    missed: std::cell::Cell<u64>,
}

impl Source for Counted<'_> {
    fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.src.read(at, buf)
    }

    fn size(&self) -> u64 {
        self.src.size()
    }

    fn missed(&self, bytes: u64) {
        self.missed.set(self.missed.get() + bytes);
    }
}

impl Source for Vec<u8> {
    fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let b = usize::try_from(at).ok().and_then(|at| self.get(at..at.checked_add(buf.len())?)).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(b);
        Ok(())
    }

    fn size(&self) -> u64 {
        self.len() as u64
    }
}

/// A volume, a disk or an image of one, opened for reading. Windows reads whole sectors only.
pub struct Volume {
    file: File,
    size: u64,
}

const SECTOR: u64 = 4096;

impl Volume {
    pub fn open(id: &str) -> std::io::Result<Volume> {
        const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
        const FSCTL_ALLOW_EXTENDED_DASD_IO: u32 = 0x0009_0083;
        let file = crate::wipe::open(id.trim_end_matches('\\'), false)?;
        if !id.starts_with(r"\\") {
            let size = file.metadata()?.len();
            return Ok(Volume { file, size });
        }
        // NTFS keeps the copy of its boot sector behind the end of what a volume lets others read
        let _ = crate::wipe::control(&file, FSCTL_ALLOW_EXTENDED_DASD_IO, &[], 0);
        let b = crate::wipe::control(&file, IOCTL_DISK_GET_LENGTH_INFO, &[], 8)?;
        Ok(Volume { size: u64_at(&b, 0).unwrap_or(0), file })
    }
}

impl Source for Volume {
    fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let end = at.checked_add(buf.len() as u64).filter(|e| *e <= self.size).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        let whole = |mut at: u64, mut b: &mut [u8]| {
            while !b.is_empty() {
                let n = self.file.seek_read(b, at)?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                at += n as u64;
                b = &mut b[n..];
            }
            Ok(())
        };
        let (from, to) = (at / SECTOR * SECTOR, end.next_multiple_of(SECTOR).min(self.size));
        if (from, to) == (at, end) {
            return whole(at, buf);
        }
        let mut b = vec![0u8; (to - from) as usize];
        whole(from, &mut b)?;
        buf.copy_from_slice(&b[(at - from) as usize..][..buf.len()]);
        Ok(())
    }

    fn size(&self) -> u64 {
        self.size
    }
}

pub fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

pub fn utf16(b: &[u8]) -> String {
    String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
}

/// Times are kept as the clock on the wall showed them, in seconds since 1970.
pub fn filetime(t: u64) -> Option<i64> {
    let secs = i64::try_from(t / 10_000_000).ok()?.checked_sub(11_644_473_600).filter(|s| *s > 0)?;
    Some(chrono::DateTime::from_timestamp(secs, 0)?.with_timezone(&chrono::Local).naive_local().and_utc().timestamp())
}

pub fn dos_time(date: u16, time: u16) -> Option<i64> {
    let (d, t) = (date as u32, time as u32);
    let day = chrono::NaiveDate::from_ymd_opt(1980 + (d >> 9) as i32, d >> 5 & 15, d & 31)?;
    Some(day.and_hms_opt(t >> 11, t >> 5 & 63, (t & 31) * 2)?.and_utc().timestamp())
}

/// A piece of a file: where it begins on the volume (None: a hole, read as zeros), and how long it is.
pub type Run = (Option<u64>, u64);

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// a small file lies in its record itself
    Inline(Vec<u8>),
    Runs(Vec<Run>),
}

impl Default for Body {
    fn default() -> Self {
        Body::Runs(vec![])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// its place is free, and what is there fits
    Good,
    /// some of it is gone
    Part,
    /// its place is free, but what is there may be something else
    #[default]
    Unsure,
    /// overwritten or emptied
    Gone,
}

/// A deleted file.
#[derive(Clone, Debug, Default)]
pub struct Lost {
    pub name: String,
    pub folder: String,
    pub size: u64,
    /// how much of `size` was ever written; the rest reads as zeros
    pub written: u64,
    pub when: Option<i64>,
    pub body: Body,
    /// it went through the recycle bin
    pub binned: bool,
    /// encrypted by NTFS
    pub locked: bool,
    /// OneDrive or the like holds its content, this drive doesn't
    pub online: bool,
    /// compressed by NTFS: so many bytes together, 0 = it isn't
    pub unit: u64,
    /// not deleted: a file of a volume that Windows doesn't open any more
    pub alive: bool,
    /// the list of its pieces has an end missing
    pub cut: bool,
    /// only its beginning is known: that the rest lies behind it is an assumption
    pub guessed: bool,
    /// found by its content, or `held`
    pub nameless: bool,
    /// NTFS: another program had it open when it was deleted, so Windows took its name and folder away first
    pub held: bool,
    /// NTFS: it lies where `held` ones go, and with `alive` it is deleted as soon as that program closes it
    pub leaving: bool,
    /// FAT32: the places it may begin at
    pub maybe: Vec<u64>,
    /// NTFS: its folder's record, until the name of the folder is known
    pub place: u64,
    pub state: State,
}

/// Which clusters are in use, one bit each.
pub struct Bits {
    pub bits: Vec<u8>,
    /// where the first one begins
    pub base: u64,
    pub cluster: u64,
}

impl Bits {
    pub fn free(&self, at: u64) -> bool {
        let Some(n) = at.checked_sub(self.base).map(|x| x / self.cluster) else { return false };
        self.bits.get((n / 8) as usize).is_some_and(|b| b >> (n % 8) & 1 == 0)
    }

    /// The free places, neighbours together.
    pub fn spans(&self) -> Vec<(u64, u64)> {
        let mut out: Vec<(u64, u64)> = vec![];
        let mut add = |n: u64, many: u64| {
            let (at, long) = (self.base + n * self.cluster, many * self.cluster);
            match out.last_mut() {
                Some((start, len)) if *start + *len == at => *len += long,
                _ => out.push((at, long)),
            }
        };
        for (i, b) in self.bits.iter().enumerate().filter(|(_, b)| **b != 0xFF) {
            // a large empty drive has millions of these
            if *b == 0 {
                add(i as u64 * 8, 8);
                continue;
            }
            (0..8).filter(|k| b >> k & 1 == 0).for_each(|k| add(i as u64 * 8 + k, 1));
        }
        out
    }
}

// ------------------------------------------------------------------ what is left of a file

/// Whether a file of this kind begins like that; None: a kind whose start tells nothing.
fn begins_right(name: &str, b: &[u8]) -> Option<bool> {
    let ext = name.rsplit_once('.')?.1.to_lowercase();
    let any = |all: &[&[u8]]| Some(all.iter().any(|x| b.starts_with(x)));
    match ext.as_str() {
        "jpg" | "jpeg" => any(&[&[0xFF, 0xD8, 0xFF]]),
        "png" => any(&[b"\x89PNG"]),
        "gif" => any(&[b"GIF8"]),
        "pdf" => Some(b.windows(5).take(1024).any(|w| w == b"%PDF-")),
        "zip" | "docx" | "xlsx" | "pptx" | "epub" | "odt" | "ods" => any(&[b"PK"]),
        "doc" | "xls" | "ppt" | "msi" => any(&[&[0xD0, 0xCF, 0x11, 0xE0]]),
        "wav" | "avi" | "webp" => any(&[b"RIFF"]),
        "mp4" | "mov" | "m4v" | "m4a" | "heic" | "heif" | "cr3" | "3gp" => Some(b.get(4..8).is_some_and(|k| [&b"ftyp"[..], b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot"].contains(&k))),
        "mkv" | "webm" => any(&[&[0x1A, 0x45, 0xDF, 0xA3]]),
        "7z" => any(&[b"7z\xBC\xAF\x27\x1C"]),
        "rar" => any(&[b"Rar!"]),
        "flac" => any(&[b"fLaC", b"ID3"]),
        "ogg" | "opus" | "ogv" => any(&[b"OggS"]),
        "exe" | "dll" => any(&[b"MZ"]),
        "psd" | "psb" => any(&[b"8BPS"]),
        "bmp" => any(&[b"BM"]),
        "wmv" | "wma" => any(&[&[0x30, 0x26, 0xB2, 0x75]]),
        "pst" | "ost" => any(&[b"!BDN"]),
        "nef" | "arw" | "dng" | "cr2" | "pef" | "tif" | "tiff" => any(&[b"II*\0", b"MM\0*"]),
        _ => None,
    }
}

/// What the list of used places says: how much of the file another one has taken.
fn taken(f: &Lost, used: &Bits) -> (u64, u64) {
    let Body::Runs(p) = &f.body else { return (0, 1) };
    let (mut gone, mut all) = (0, 0);
    for (at, len) in p {
        let Some(at) = at else { continue };
        for c in 0..len.div_ceil(used.cluster) {
            all += 1;
            gone += !used.free(at + c * used.cluster) as u64;
        }
    }
    (gone, all)
}

/// First look, without reading any content. True: the content decides.
fn judge(f: &mut Lost, used: &Bits) -> bool {
    if f.locked || f.online {
        f.state = State::Gone;
        return false;
    }
    if f.alive || matches!(f.body, Body::Inline(_)) {
        f.state = if f.cut { State::Part } else { State::Good };
        return false;
    }
    let (gone, all) = taken(f, used);
    f.state = match gone {
        n if n >= all => State::Gone, // also a file that is nothing but a hole
        0 if !f.cut => State::Unsure,
        _ => State::Part,
    };
    f.state != State::Gone
}

fn head_at(src: &dyn Source, at: u64, size: u64) -> Option<Vec<u8>> {
    let mut b = vec![0u8; size.min(SECTOR) as usize];
    src.read(at, &mut b).ok()?;
    Some(b)
}

/// The first bytes of a file that NTFS compressed.
fn unpacked_head(f: &Lost, src: &dyn Source) -> Option<Vec<u8>> {
    let mut out = vec![];
    let _ = copy(&Lost { size: f.size.min(f.unit), written: f.written.min(f.unit), ..f.clone() }, src, &mut out, &mut |_| true);
    out.truncate(SECTOR as usize);
    Some(out)
}

/// Second look: what lies at its beginning, in its middle and at its end.
fn look(f: &mut Lost, src: &dyn Source) {
    if f.maybe.len() > 1 {
        // FAT32: of the places it may begin at, the one where such a file begins
        let heads: Vec<(u64, Vec<u8>)> = f.maybe.iter().filter_map(|at| Some((*at, head_at(src, *at, f.size)?))).filter(|h| h.1.iter().any(|b| *b != 0)).collect();
        let fit: Vec<u64> = heads.iter().filter(|h| begins_right(&f.name, &h.1) != Some(false)).map(|h| h.0).collect();
        let Some(at) = fit.first().or(heads.first().map(|h| &h.0)) else {
            f.state = State::Gone;
            return;
        };
        if let Body::Runs(p) = &mut f.body {
            p[0].0 = Some(*at);
        }
        // more than one place fits: nothing tells which it was
        if fit.len() != 1 {
            return;
        }
    }
    let Body::Runs(p) = &f.body else { return };
    let places: Vec<u64> = p.iter().flat_map(|(at, len)| at.map(|a| [a, a + len / 2 / SECTOR * SECTOR, a + (len - 1) / SECTOR * SECTOR]).into_iter().flatten()).collect();
    let Some(first) = places.first() else { return };
    let head = if f.unit > 0 { unpacked_head(f, src) } else { head_at(src, *first, f.size.min(p[0].1)) };
    let empty = |b: &Option<Vec<u8>>| b.as_ref().is_none_or(|b| b.iter().all(|x| *x == 0));
    let begins = p[0].0.is_some();
    if empty(&head) {
        let step = (places.len() / 8).max(1);
        if places.iter().step_by(step).chain(places.last()).all(|at| empty(&head_at(src, *at, SECTOR))) {
            f.state = State::Gone;
        } else if begins_right(&f.name, &[]).is_some() {
            f.state = State::Part;
        }
        return;
    }
    let right = !begins || begins_right(&f.name, head.as_deref().unwrap_or_default()) != Some(false);
    if f.state == State::Unsure && right {
        f.state = State::Good;
    } else if !right && f.state == State::Part {
        f.state = State::Unsure;
    }
}

/// Files that lost their names get numbers, with the ending their content tells.
fn give_names(files: &mut [Lost], src: &dyn Source) {
    for (n, f) in files.iter_mut().filter(|f| f.nameless && f.state != State::Gone).enumerate() {
        let ext = if f.held {
            match &f.body {
                Body::Inline(b) => undel_raw::ending(b, 0, b.len() as u64),
                Body::Runs(p) => p.first().and_then(|p| undel_raw::ending(src, p.0?, p.1.min(f.size))),
            }
        } else {
            f.name.rsplit_once('.').map(|x| x.1.to_string())
        };
        f.name = format!("{:06}{}", n + 1, ext.map(|e| format!(".{e}")).unwrap_or_default());
    }
}

/// Two deleted files that lay in the same place: only the one deleted later can still be there. By the times the
/// entries give, which is the best there is to go by. When FAT's table is gone, another file in the middle of one
/// can also mean that this one never lay in one piece.
fn doubt_the_older(files: &mut [Lost]) {
    let mut pieces: Vec<(u64, u64, usize)> = vec![];
    for (i, f) in files.iter().enumerate().filter(|(_, f)| matches!(f.state, State::Good | State::Part)) {
        if let Body::Runs(p) = &f.body {
            pieces.extend(p.iter().filter_map(|(at, len)| Some(((*at)?, *at.as_ref()? + len, i))));
        }
    }
    pieces.sort_unstable();
    let mut open: Vec<(u64, usize)> = vec![];
    for (at, end, i) in pieces {
        open.retain(|o| o.0 > at);
        for (_, k) in &open {
            if *k != i {
                let older = if files[*k].when < files[i].when { *k } else { i };
                files[older].state = State::Unsure;
                for x in [*k, i] {
                    if files[x].guessed && files[x].size > 4096 {
                        files[x].state = State::Unsure;
                    }
                }
            }
        }
        // a place that hundreds of files had: the first ones have been compared by then
        if open.len() < 64 {
            open.push((end, i));
        }
    }
}

// ------------------------------------------------------------------ the search

#[derive(Serialize, Clone, Debug, Default)]
pub struct Drive {
    /// `\\?\Volume{…}\`
    pub id: String,
    /// "" = it has none
    pub letter: String,
    pub label: String,
    pub fs: String,
    pub size: u64,
    pub free: u64,
    pub removable: bool,
    pub system: bool,
    /// the drive empties deleted places itself; None: not known
    pub trim: Option<bool>,
    /// why it can't be searched, "" = it can
    pub block: String,
    /// Windows doesn't know its format
    pub raw: bool,
    /// BitLocker, and nobody has unlocked it yet
    pub locked: bool,
    /// Windows doesn't, but its list of files can still be read: the format it had. "" = only the search by
    /// content is left
    pub was: String,
}

/// Whether the drive of a volume is told what was deleted, and empties it. A drive on Intel's storage driver
/// isn't asked anything (`disk::disks_left_alone`).
fn trims(id: &str) -> Option<bool> {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const TRIM: u8 = 8; // StorageDeviceTrimProperty
    let disk = *crate::wipe::disks_of_volume(id.trim_end_matches('\\'))?.first()?;
    if crate::disk::disks_left_alone().contains(&(disk as i64)) {
        return None;
    }
    let f = crate::wipe::open_unread(&format!(r"\\.\PhysicalDrive{disk}"))?;
    let mut ask = [0u8; 12];
    ask[0] = TRIM;
    crate::wipe::control(&f, IOCTL_STORAGE_QUERY_PROPERTY, &ask, 12).ok()?.get(8).map(|b| *b != 0)
}

pub fn volume_ids() -> Vec<String> {
    use windows::Win32::Storage::FileSystem::{FindFirstVolumeW, FindNextVolumeW, FindVolumeClose};
    let mut b = [0u16; 64];
    let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
    let mut out = vec![];
    unsafe {
        let Ok(h) = FindFirstVolumeW(&mut b) else { return out };
        out.push(text(&b));
        while FindNextVolumeW(h, &mut b).is_ok() {
            out.push(text(&b));
        }
        let _ = FindVolumeClose(h);
    }
    out
}

/// Every volume of this PC's own drives, with whether it can be searched. Reads its first sector at most.
pub fn drives() -> Vec<Drive> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW};
    let mut out = vec![];
    for id in volume_ids() {
        let path = HSTRING::from(id.as_str());
        let kind = unsafe { GetDriveTypeW(&path) };
        if !matches!(kind, 2 | 3) {
            continue; // CDs, network
        }
        let (mut label, mut fs) = ([0u16; 64], [0u16; 64]);
        let known = unsafe { GetVolumeInformationW(&path, Some(&mut label), None, None, None, Some(&mut fs)) }.is_ok();
        let text = |b: &[u16]| String::from_utf16_lossy(b).split('\0').next().unwrap_or_default().to_string();
        let mut d = Drive { letter: crate::wipe::letter_of(&id).unwrap_or_default(), label: text(&label), fs: if known { text(&fs) } else { String::new() }, removable: kind == 2, ..Default::default() };
        let _ = unsafe { GetDiskFreeSpaceExW(&path, None, Some(&mut d.size), Some(&mut d.free)) };
        if d.size == 0 {
            // an empty slot has no size
            d.size = Volume::open(&id).map(|v| v.size).unwrap_or(0);
        }
        // the small partitions Windows makes for itself
        if d.size == 0 || d.letter.is_empty() && !d.removable && d.size < 4 << 30 {
            continue;
        }
        d.system = d.letter.eq_ignore_ascii_case(&util::system_drive());
        match d.fs.as_str() {
            "NTFS" | "FAT32" | "exFAT" | "FAT" => {}
            "" | "RAW" => {
                d.raw = true;
                const LOCKED: i32 = 0x8031_0000_u32 as i32; // FVE_E_LOCKED_VOLUME
                let mut b = [0u8; 512];
                let r = Volume::open(&id).and_then(|v| v.read(0, &mut b));
                if &b[3..11] == b"-FVE-FS-" || r.is_err_and(|e| e.raw_os_error() == Some(LOCKED)) {
                    d.locked = true;
                    d.block = tr!("它被 BitLocker 锁着。先在“此电脑”里双击它，输入密码解锁，再回来重新查看。");
                } else if let Some(k) = Volume::open(&id).ok().and_then(|v| undel_parts::known(&v)) {
                    (d.was, d.label) = (k.fs.into(), k.label);
                }
            }
            other => d.block = tr!("它的格式是 {fs}，机灵还不会在这种格式里找。", fs = other),
        }
        d.trim = trims(&id);
        d.id = id;
        out.push(d);
    }
    out.sort_by_key(|d| (!d.block.is_empty(), d.letter.is_empty(), d.letter.clone()));
    out
}

/// Where a search reads: a volume, or a part of a disk or of an image.
#[derive(Clone, Debug, Default)]
struct Place {
    /// what is opened: `\\?\Volume{…}`, `\\.\PhysicalDrive1`, or a file
    path: String,
    base: u64,
    /// 0 = all of it
    size: u64,
    boot: Option<Boot>,
    /// Windows has it open: what isn't deleted there needs no rescue
    mounted: bool,
    /// the disk itself: nothing may be saved onto any part of it that is searched
    disk: Option<u32>,
}

impl Place {
    fn window<'a>(&self, v: &'a Volume) -> Window<'a> {
        let boot = self.boot.or_else(|| if self.mounted || self.disk.is_some() { None } else { undel_parts::known(&Window::new(v, self.base, self.end(v), None)).and_then(|k| k.boot) });
        Window::new(v, self.base, self.end(v), boot)
    }

    fn end(&self, v: &Volume) -> u64 {
        if self.size == 0 { v.size } else { self.size }
    }

    /// What tells it from another drive in the same slot.
    fn made(&self, v: &Volume) -> String {
        if self.mounted {
            return crate::wipe::made_as(&format!("{}\\", self.path.trim_end_matches('\\')));
        }
        // a reader shows the same name for every card in it, so what stands at the beginning counts too
        let number = self.disk.or_else(|| crate::wipe::disks_of_volume(self.path.trim_end_matches('\\')).and_then(|d| d.first().copied()));
        let mut b = [0u8; 4096];
        let first = v.read(self.base, &mut b).is_ok().then(|| sha2::Sha256::digest(b).iter().take(8).map(|b| format!("{b:02x}")).collect::<String>());
        format!("{} {} {}", number.map(crate::imaging::identity).unwrap_or_default(), v.size, first.unwrap_or_default())
    }
}

/// The disks, images and partitions `disks` and `partitions` listed: the page names them by these ids only.
static PLACES: Mutex<Option<HashMap<String, Place>>> = Mutex::new(None);

fn remember(id: &str, p: Place) {
    PLACES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(id.into(), p);
}

fn place(id: &str) -> Result<Place, String> {
    if let Some(p) = PLACES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(id)) {
        return Ok(p.clone());
    }
    let d = drives().into_iter().find(|d| d.id == id).ok_or_else(|| tr!("找不到这个分区了，它可能被拔掉了。请重新查看。"))?;
    if !d.block.is_empty() {
        return Err(d.block);
    }
    Ok(Place { path: d.id, mounted: !d.raw, ..Default::default() })
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Partition {
    pub id: String,
    /// where it begins
    pub base: u64,
    pub size: u64,
    /// "" = nothing that can be read by names; "BitLocker"
    pub fs: String,
    pub label: String,
    /// "" = Windows shows none
    pub letter: String,
    /// no partition table names it
    pub lost: bool,
    /// its boot sector is damaged, and the copy of it is used
    pub damaged: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Partitions {
    pub rows: Vec<Partition>,
    /// the whole disk or image, for a search by content alone
    pub whole: String,
    pub size: u64,
    pub stopped: bool,
    /// an image: so much of the drive couldn't be read
    pub unread: u64,
}

/// (where it begins on the disk, its letter) of every volume of a disk.
fn letters_on(disk: u32) -> Vec<(u64, String)> {
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    let one = |id: &String| {
        let f = crate::wipe::open_unread(id.trim_end_matches('\\'))?;
        let b = crate::wipe::control(&f, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 64).ok()?;
        (u32_at(&b, 0)? == 1 && u32_at(&b, 8)? == disk).then_some((u64_at(&b, 16)?, crate::wipe::letter_of(id)?))
    };
    volume_ids().iter().filter_map(one).collect()
}

/// The partitions of a disk (`disk:1`) or of an image (a path), and with `all` those no table names any more.
/// Reads only.
pub fn partitions(what: &str, all: bool, rep: &Reporter) -> Result<Partitions, String> {
    begin();
    let disk = match what.strip_prefix("disk:") {
        Some(n) => Some(n.parse::<u32>().ok().filter(|n| crate::imaging::disks().iter().any(|d| d.number == *n)).ok_or_else(|| tr!("找不到这块盘了，它可能断开了。重新插好再试。"))?),
        None => None,
    };
    let path = match disk {
        Some(n) => format!(r"\\.\PhysicalDrive{n}"),
        None => {
            // as Explorer copies it: in quotes
            let p = what.trim().trim_matches('"').to_string();
            let local = p.as_bytes().get(1..3) == Some(b":\\") && !p[2..].contains(':');
            if !local || !Path::new(&p).is_file() {
                return Err(tr!("找不到这个镜像文件。请填完整的位置，比如 E:\\disk.img。"));
            }
            p
        }
    };
    let id = if disk.is_some() { what.to_string() } else { format!("image:{path}") };
    let _breaker = Breaker::new();
    let v = Volume::open(&path).map_err(|e| tr!("打不开它：{e}", e))?;
    if v.size < 1 << 20 {
        return Err(tr!("它太小了，不像是一块盘的镜像。"));
    }
    log(&format!("Partitions of {}, everything read: {all}", if let Some(n) = disk { format!("disk {n}") } else { format!("an image of {}", fmt_size(v.size)) }));
    let (start, mut last) = (Instant::now(), Instant::now());
    let found = undel_parts::find(&v, all, &mut |done, sum| {
        if last.elapsed() > Duration::from_millis(400) {
            last = Instant::now();
            let left = start.elapsed().as_secs_f64() * (sum - done.min(sum)) as f64 / done.max(1) as f64;
            let text = tr!("正在找丢失的分区（{done} / {all}），大约还要 {m} 分钟…", done = fmt_size(done), all = fmt_size(sum), m = (left / 60.0).ceil() as u64);
            rep.progress(TASK_ITEM, "run", &text, Some(done as f64 * 100.0 / sum.max(1) as f64));
        }
        !stopped()
    });
    log(&format!("  {} partitions, {} of them in no table, {} s", found.len(), found.iter().filter(|p| p.lost).count(), start.elapsed().as_secs()));
    let letters = disk.map(letters_on).unwrap_or_default();
    let mut out = Partitions { whole: id.clone(), size: v.size, stopped: stopped(), unread: if disk.is_none() { crate::imaging::unread(&path) } else { 0 }, ..Default::default() };
    remember(&id, Place { path: path.clone(), disk, ..Default::default() });
    for p in found {
        let one = format!("{id}:{:x}", p.base);
        remember(&one, Place { path: path.clone(), base: p.base, size: p.size, boot: p.boot, disk, mounted: false });
        let letter = letters.iter().find(|l| l.0 == p.base).map(|l| l.1.clone()).unwrap_or_default();
        out.rows.push(Partition { id: one, base: p.base, size: p.size, fs: p.fs, label: p.label, letter, lost: p.lost, damaged: p.boot.is_some() });
    }
    Ok(out)
}

struct Results {
    id: String,
    place: Place,
    made: String,
    files: Vec<Lost>,
}

static RESULTS: Mutex<Option<Arc<Results>>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);

/// The user clicked 停止.
pub fn stopped() -> bool {
    CANCEL.load(Ordering::Relaxed)
}

/// the last folder files were saved into: the only one `show` opens
static FOLDER: Mutex<String> = Mutex::new(String::new());

pub fn show() -> Result<String, String> {
    let f = FOLDER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    crate::space::show_in_explorer(&f)
}

/// Before a job on this thread: a click on 停止 from an earlier one doesn't count.
pub fn begin() {
    CANCEL.store(false, Ordering::Relaxed);
}

pub fn cancel() {
    CANCEL.store(true, Ordering::Relaxed);
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// files that can be saved
    pub found: usize,
    /// known by name, but their content is overwritten or emptied
    pub gone: usize,
    /// encrypted by NTFS
    pub locked: usize,
    /// of those found, how many aren't deleted: Windows only couldn't open the volume
    pub alive: usize,
    /// of those found, how many are from before a format, with their names
    pub old: usize,
    /// stopped by the user before the end: there may be more
    pub stopped: bool,
    /// what couldn't be read, in whole sentences
    pub notes: Vec<String>,
}

/// What a search by content comes across on its way: pieces of the file system from before a format.
struct Old {
    records: undel_ntfs::Collect,
    folders: Vec<(u64, Option<u32>)>,
}

impl Old {
    /// True: such a piece lies here.
    fn see(&mut self, at: u64, b: &[u8]) -> bool {
        const MOST: usize = 4_000_000;
        let mut any = false;
        for r in b.chunks_exact(1024) {
            any |= self.records.old_record(r);
        }
        if any {
            return true;
        }
        if let Some(own) = undel_fat::old_folder(b)
            && self.folders.len() < MOST
        {
            self.folders.push((at, own));
            return true;
        }
        false
    }

    /// The files they tell of, when what lies in the places they name fits. A volume that began somewhere else
    /// on the disk, or had clusters of another size, gives places where something else lies.
    fn files(self, src: &dyn Source, used: &Bits) -> Vec<Lost> {
        let now = undel_fat::open(src);
        let mut out = vec![];
        for mut some in [self.records.finish(), undel_fat::old_files(src, now, &self.folders)] {
            some.retain_mut(|f| judge(f, used) || f.state == State::Good);
            some.sort_by_key(start_of);
            let (mut right, mut wrong) = (0, 0);
            for f in some.iter_mut().filter(|f| !matches!(f.body, Body::Inline(_))) {
                if stopped() {
                    break;
                }
                look(f, src);
                if begins_right(&f.name, &[]).is_some() && f.unit == 0 {
                    match f.state {
                        State::Good | State::Part => right += 1,
                        State::Unsure => wrong += 1,
                        State::Gone => {}
                    }
                }
            }
            if right * 3 < wrong {
                some.retain(|f| matches!(f.body, Body::Inline(_)));
            }
            some.retain(|f| f.state != State::Gone);
            out.append(&mut some);
        }
        out
    }
}

fn start_of(f: &Lost) -> u64 {
    match &f.body {
        Body::Runs(p) => p.iter().find_map(|p| p.0).unwrap_or(0),
        _ => 0,
    }
}

/// Everything the file system still knows, and with `deep` what lies in free space besides. `closed`: Windows
/// doesn't open this volume, so the files that aren't deleted are wanted as well, and when there is no file
/// system at all, everything is searched by content.
fn search(src: &dyn Source, closed: bool, deep: bool, rep: &Reporter) -> Result<(Vec<Lost>, Summary), String> {
    CANCEL.store(false, Ordering::Relaxed);
    let src = &Counted { src, missed: Default::default() };
    let mut sum = Summary::default();
    let mut last = Instant::now();
    let mut show = |text: String, done: u64, all: u64| {
        if last.elapsed() > Duration::from_millis(400) {
            last = Instant::now();
            rep.progress(TASK_ITEM, "run", &text, (all > 0).then(|| done as f64 * 100.0 / all as f64));
        }
        !CANCEL.load(Ordering::Relaxed)
    };
    // nothing says which places are in use: all of them may be free
    let all_free = |cluster: u64| Bits { bits: vec![0; (src.size() / cluster / 8) as usize], base: 0, cluster };
    let mut nothing = false;
    let mut fat = false;
    let mut known: Option<(Vec<Lost>, Option<Bits>)> = None;
    if undel_ntfs::geometry(src).is_some() {
        known = undel_ntfs::files(src, closed, &mut |done, all| show(tr!("正在读文件表…"), done, all)).map(|f| (f, undel_ntfs::bits(src)));
        if known.is_none() && !closed {
            return Err(tr!("没能读懂这个分区的文件表，它可能坏了。"));
        }
    } else if let Some(v) = undel_fat::open(src) {
        fat = !v.ex;
        let files = undel_fat::files(&v, closed, &mut |n, _| show(tr!("正在读文件夹（{n} 个）…", n), 0, 0));
        known = Some((files, v.bits()));
    } else if !closed {
        return Err(tr!("没能读懂这个分区的格式，它可能坏了。"));
    }
    let (mut files, used) = match known {
        Some((files, Some(used))) => (files, used),
        Some((files, None)) if closed => {
            sum.notes.push(tr!("没读到这个分区哪些地方还在用，所以已删除的文件是不是完整，只能大概判断。"));
            (files, all_free(4096))
        }
        Some(_) => return Err(tr!("没能读懂这个分区的格式，它可能坏了。")),
        None => {
            nothing = true;
            (vec![], all_free(4096))
        }
    };
    let mut open: Vec<usize> = (0..files.len()).filter(|i| !stopped() && judge(&mut files[*i], &used)).collect();
    // in the order they lie on the drive: a hard disk would seek for hours otherwise
    open.sort_by_key(|i| start_of(&files[*i]));
    let (all, until) = (open.len() as u64, Instant::now() + Duration::from_secs(180));
    let mut unread = 0;
    for (n, i) in open.iter().enumerate() {
        if !show(tr!("正在看找到的文件还剩多少（{n} / {all}）…", n, all), n as u64, all) {
            break;
        }
        if Instant::now() > until {
            unread = all as usize - n;
            break;
        }
        look(&mut files[*i], src);
    }
    if unread > 0 {
        sum.notes.push(tr!("文件太多，有 {n} 个没来得及核对内容，它们标成了“可能不完整”。", n = unread));
    }
    if (deep || nothing) && !CANCEL.load(Ordering::Relaxed) {
        let known: HashSet<u64> = files.iter().filter(|f| f.state == State::Good).map(start_of).collect();
        let start = Instant::now();
        let mut old = Old { records: undel_ntfs::Collect::after_a_format(if nothing { 4096 } else { used.cluster }, src.size()), folders: vec![] };
        let mut more = undel_raw::find(src, &used, &known, &mut |at, b| old.see(at, b), &mut |done, all| {
            let left = if done > 0 { start.elapsed().as_secs_f64() * (all - done.min(all)) as f64 / done as f64 } else { 0.0 };
            let text = match (left / 60.0).ceil() as u64 {
                _ if start.elapsed().as_secs() < 5 => tr!("正在按内容找（{done} / {all}）…", done = fmt_size(done), all = fmt_size(all)),
                m => tr!("正在按内容找（{done} / {all}），大约还要 {m} 分钟…", done = fmt_size(done), all = fmt_size(all), m),
            };
            show(text, done, all)
        });
        // it is whole by its own account
        more.iter_mut().for_each(|f| f.state = State::Good);
        let mut named = old.files(src, &used);
        // one that is still known as deleted, or was found by its content, isn't listed twice
        named.retain(|f| matches!(f.body, Body::Inline(_)) || !known.contains(&start_of(f)));
        let places: HashSet<u64> = named.iter().filter(|f| f.state == State::Good && !matches!(f.body, Body::Inline(_))).map(start_of).collect();
        more.retain(|f| !places.contains(&start_of(f)));
        sum.old = named.len();
        files.extend(named);
        files.extend(more);
    }
    doubt_the_older(&mut files);
    sum.stopped = stopped();
    let missed = src.missed.get();
    if missed > 0 && !sum.stopped {
        if nothing && missed >= src.size() / 100 * 99 {
            return Err(tr!("这个盘一点也读不出来。它可能坏了，也可能刚被拔掉。"));
        }
        sum.notes.push(tr!("有 {size} 的地方读不出来，那里的文件没法找。这个盘可能快坏了：先别继续用它，用下面的“做镜像”把它整块读出来，再在镜像里找。", size = fmt_size(missed)));
    }
    give_names(&mut files, src);
    sum.locked = files.iter().filter(|f| f.locked).count();
    let online = files.iter().filter(|f| f.online && f.alive && !f.locked).count();
    sum.gone = files.iter().filter(|f| f.state == State::Gone && !f.locked).count() - online;
    if online > 0 {
        sum.notes.push(only_online(online));
    }
    files.retain(|f| f.state != State::Gone);
    sum.alive = files.iter().filter(|f| f.alive).count();
    sum.found = files.len();
    if fat && sum.gone + sum.found > sum.alive {
        sum.notes.insert(0, tr!("这个盘是 FAT 格式，文件一删，它就忘了大文件分成了哪几块。找回来的大文件请打开看看是不是完整。"));
    }
    Ok((files, sum))
}

pub fn only_online(n: usize) -> String {
    tr!("有 {n} 个文件只在云端（OneDrive 之类），这个盘上没有它们的内容：用原来的账号登录，就能从网上下载。", n)
}

/// A read of a failing drive can hang for a minute. While this is there, 停止 ends the read that hangs.
pub struct Breaker {
    over: Arc<AtomicBool>,
    watch: Option<std::thread::JoinHandle<()>>,
}

impl Breaker {
    /// For reads on this thread.
    pub fn new() -> Breaker {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
        let over = Arc::new(AtomicBool::new(false));
        // CancelSynchronousIo asks for this right; nothing here ends a thread
        let me = unsafe { OpenThread(THREAD_TERMINATE, false, GetCurrentThreadId()) }.map(|h| h.0 as usize);
        let end = over.clone();
        let watch = me.ok().map(|h| {
            std::thread::spawn(move || {
                let h = HANDLE(h as *mut _);
                while !end.load(Ordering::Relaxed) {
                    if stopped() {
                        let _ = unsafe { windows::Win32::System::IO::CancelSynchronousIo(h) };
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
                let _ = unsafe { CloseHandle(h) };
            })
        });
        Breaker { over, watch }
    }
}

impl Drop for Breaker {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        if let Some(w) = self.watch.take() {
            let _ = w.join();
        }
    }
}

/// Looks for files on one volume, or on a part of a disk or an image. Reads only.
pub fn scan(id: &str, deep: bool, rep: &Reporter) -> Result<Summary, String> {
    *RESULTS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    begin();
    let p = place(id)?;
    let _breaker = Breaker::new();
    let v = Volume::open(&p.path).map_err(|e| tr!("打不开这个分区：{e}", e))?;
    let src = p.window(&v);
    log(&format!("Looking for deleted files on {}, by content too: {deep}", if p.mounted { format!("a volume of {}", fmt_size(src.size)) } else { format!("{} that Windows doesn't open, a copy of the boot sector {}", fmt_size(src.size), src.boot.is_some()) }));
    let start = Instant::now();
    let r = search(&src, !p.mounted, deep, rep);
    match &r {
        Ok((_, s)) => log(&format!("  {} found ({} not deleted, {} from before a format), {} gone, {} encrypted, stopped {}, {} s", s.found, s.alive, s.old, s.gone, s.locked, s.stopped, start.elapsed().as_secs())),
        Err(e) => log(&format!("  {e}")),
    }
    let (files, sum) = r?;
    let made = p.made(&v);
    *RESULTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Results { id: id.into(), place: p, made, files }));
    Ok(sum)
}

// ------------------------------------------------------------------ the list

/// Which kind of file it is, by its ending.
fn kind_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "heic" | "heif" | "webp" | "avif" | "tif" | "tiff" | "psd" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "orf" | "rw2" | "raf" | "pef" | "psb" => "photo",
        "mp4" | "mov" | "avi" | "mkv" | "wmv" | "m4v" | "mts" | "m2ts" | "3gp" | "webm" | "flv" | "mpg" | "mpeg" | "ogv" => "video",
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "wma" | "ape" | "opus" => "audio",
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "pdf" | "txt" | "md" | "csv" | "rtf" | "odt" | "ods" | "odp" | "wps" | "et" | "dps" | "epub" | "vsd" | "msg" | "eml" | "pst" | "ost" => "doc",
        "zip" | "rar" | "7z" | "gz" | "tar" | "iso" => "archive",
        _ => "other",
    }
}

/// Places where Windows and programs throw away files of their own all the time.
fn by_programs(folder: &str) -> bool {
    let f = format!("{}\\", folder.to_lowercase());
    ["windows\\", "program files\\", "program files (x86)\\", "programdata\\", "$extend\\", "system volume information\\", "$windows.~bt\\", "$winreagent\\"].iter().any(|p| f.starts_with(p)) || f.contains("\\appdata\\")
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Filter {
    pub text: String,
    /// "" = every kind
    pub kind: String,
    /// what Windows and programs threw away too
    pub programs: bool,
    /// "" = all, "alive" = those that aren't deleted, "deleted"
    #[serde(default)]
    pub which: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Row {
    pub id: usize,
    pub name: String,
    pub folder: String,
    pub size: u64,
    pub when: Option<i64>,
    pub state: State,
    pub binned: bool,
    pub nameless: bool,
    pub held: bool,
    pub alive: bool,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Listed {
    /// the newest of them, `ROWS` at most
    pub rows: Vec<Row>,
    /// all that match: number and size
    pub all: Vec<(usize, u64)>,
    /// how many match among what Windows and programs threw away, listed or not
    pub by_programs: usize,
}

const ROWS: usize = 400;

fn pick(files: &[Lost], f: &Filter) -> Listed {
    let text = f.text.trim().to_lowercase();
    let mut ids: Vec<usize> = (0..files.len())
        .filter(|i| {
            let x = &files[*i];
            (f.kind.is_empty() || kind_of(&x.name) == f.kind) && (f.which.is_empty() || x.alive == (f.which == "alive")) && (text.is_empty() || x.name.to_lowercase().contains(&text) || x.folder.to_lowercase().contains(&text))
        })
        .collect();
    let theirs = |i: &usize| by_programs(&files[*i].folder);
    let by_programs = ids.iter().filter(|i| theirs(i)).count();
    if !f.programs {
        ids.retain(|i| !theirs(i));
    }
    ids.sort_by_key(|i| (std::cmp::Reverse(files[*i].when), *i));
    let row = |id: usize| {
        let x = &files[id];
        Row { id, name: x.name.clone(), folder: x.folder.clone(), size: x.size, when: x.when, state: x.state, binned: x.binned, nameless: x.nameless, held: x.held, alive: x.alive }
    };
    Listed { rows: ids.iter().take(ROWS).map(|i| row(*i)).collect(), all: ids.iter().map(|i| (*i, files[*i].size)).collect(), by_programs }
}

pub fn list(f: &Filter) -> Listed {
    let r = RESULTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    r.map(|r| pick(&r.files, f)).unwrap_or_default()
}

// ------------------------------------------------------------------ saving

#[derive(Serialize, Clone, Debug, Default)]
pub struct Saved {
    pub saved: usize,
    /// of those, how many may have a part missing
    pub doubtful: usize,
    pub failed: usize,
    pub folder: String,
    /// why the first few failed
    pub errors: Vec<String>,
    pub stopped: bool,
}

/// A name out of a file system that may be damaged, made one that Windows takes and that leads nowhere else.
fn plain(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).take(180).collect();
    let s = s.trim_end_matches(['.', ' ']).trim_start();
    let stem = s.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4 && stem.chars().last().is_some_and(|c| c.is_ascii_digit() || "¹²³".contains(c));
    if s.is_empty() || device { format!("_{s}") } else { s.to_string() }
}

/// The folders made for this. Each stays open without delete sharing until the end, so no other program can put
/// a link in its place while files are written into it with administrator's rights.
struct Folders {
    held: HashMap<PathBuf, File>,
}

impl Folders {
    fn make(&mut self, p: &Path) -> std::io::Result<()> {
        use std::os::windows::fs::MetadataExt;
        const FILE_SHARE_READ_WRITE: u32 = 3;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let key = PathBuf::from(p.to_string_lossy().to_lowercase());
        if self.held.contains_key(&key) {
            return Ok(());
        }
        std::fs::create_dir(p)?;
        let f = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT).open(p)?;
        let m = f.metadata()?;
        if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        self.held.insert(key, f);
        Ok(())
    }
}

/// Copies the content of one file. True: all of it could be read.
fn copy(f: &Lost, src: &dyn Source, to: &mut dyn Write, tick: &mut dyn FnMut(u64) -> bool) -> std::io::Result<bool> {
    let pieces = match &f.body {
        Body::Inline(b) => {
            to.write_all(b)?;
            return Ok(true);
        }
        Body::Runs(p) => p,
    };
    if f.unit > 0 {
        return copy_packed(f, pieces, src, to, tick);
    }
    let (mut done, mut whole) = (0u64, true);
    let mut buf = vec![0u8; 1 << 20];
    for (at, len) in pieces {
        let mut off = 0;
        while off < *len && done < f.size {
            let n = (len - off).min(f.size - done).min(buf.len() as u64) as usize;
            let b = &mut buf[..n];
            match at {
                Some(at) if done < f.written => {
                    whole &= read_most(src, at + off, b, SECTOR as usize) == 0;
                    let real = (f.written - done).min(n as u64) as usize;
                    b[real..].fill(0);
                }
                _ => b.fill(0),
            }
            to.write_all(b)?;
            done += n as u64;
            off += n as u64;
            if !tick(n as u64) {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
        }
    }
    Ok(whole && done == f.size)
}

/// NTFS packs so many clusters together: a unit without a hole is stored as it is, one that ends in a hole is
/// packed, and one that is all hole is zeros.
fn copy_packed(f: &Lost, pieces: &[Run], src: &dyn Source, to: &mut dyn Write, tick: &mut dyn FnMut(u64) -> bool) -> std::io::Result<bool> {
    let (mut done, mut whole) = (0u64, true);
    let mut left = pieces.iter().copied();
    let mut now: Option<Run> = left.next();
    while done < f.size {
        let mut b: Vec<u8> = vec![];
        let (mut have, mut hole) = (0, false);
        while have < f.unit {
            let Some((at, len)) = now else { break };
            let n = len.min(f.unit - have);
            match at {
                Some(at) => {
                    let start = b.len();
                    b.resize(start + n as usize, 0);
                    whole &= read_most(src, at, &mut b[start..], SECTOR as usize) == 0;
                }
                None => hole = true,
            }
            have += n;
            now = if n == len { left.next() } else { Some((at.map(|a| a + n), len - n)) };
        }
        if have == 0 {
            return Ok(false); // its list of pieces ends here
        }
        let want = f.unit.min(f.size - done) as usize;
        if hole && !b.is_empty() {
            match undel_ntfs::unpack(&b, want) {
                Some(x) => b = x,
                None => {
                    whole = false;
                    b.clear();
                }
            }
        }
        whole &= hole || b.len() >= want || have == f.unit;
        b.resize(want, 0);
        let real = f.written.saturating_sub(done).min(want as u64) as usize;
        b[real..].fill(0);
        to.write_all(&b)?;
        done += want as u64;
        if !tick(want as u64) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
    }
    Ok(whole)
}

/// Passes on what is written, and adds it up to a SHA-256.
struct Summed<'a> {
    to: &'a mut dyn Write,
    sum: sha2::Sha256,
}

impl Write for Summed<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.to.write(b)?;
        self.sum.update(&b[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// A cell of the list. A name that begins like a formula would be one for Excel.
fn cell(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn save_all(files: &[&Lost], src: &dyn Source, root: &Path, small: bool, tick: &mut dyn FnMut(usize, u64) -> bool) -> std::io::Result<Saved> {
    let mut out = Saved { folder: root.to_string_lossy().into_owned(), ..Default::default() };
    // \\?\ : folders of a deleted file can lie deeper than 260 characters
    let long = PathBuf::from(format!(r"\\?\{}", root.display()));
    let mut dirs = Folders { held: HashMap::new() };
    dirs.make(&long)?;
    // every name that is taken, and the number the next file of that name gets
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut list = vec![[tr!("文件"), tr!("原来的文件夹"), tr!("大小（字节）"), tr!("修改时间"), tr!("状态"), "SHA-256".to_string()].iter().map(|c| cell(c)).collect::<Vec<_>>().join(",")];
    for (i, f) in files.iter().enumerate() {
        if !tick(i, 0) {
            out.stopped = true;
            break;
        }
        let mut one = || -> std::io::Result<(bool, String, String)> {
            const MOST_FAT32: u64 = u32::MAX as u64;
            if small && f.size > MOST_FAT32 {
                return Err(std::io::Error::other(tr!("那个盘是 FAT32 格式，存不下 4 GB 以上的文件")));
            }
            let mut dir = long.clone();
            for part in f.folder.split('\\').filter(|p| !p.is_empty()).take(40) {
                let next = dir.join(plain(part));
                dirs.make(&next)?;
                dir = next;
            }
            let name = plain(&f.name);
            let (stem, ext) = name.rsplit_once('.').map(|(a, b)| (a, format!(".{b}"))).unwrap_or((&name, String::new()));
            let mut path = dir.join(&name);
            let key = |p: &Path| p.to_string_lossy().to_lowercase();
            let first = key(&path);
            while names.contains_key(&key(&path)) {
                let n = names.entry(first.clone()).or_insert(2);
                path = dir.join(format!("{stem} ({n}){ext}"));
                *n += 1;
            }
            names.insert(key(&path), 2);
            // never over something that is there already
            let mut to = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            let mut sum = Summed { to: &mut to, sum: Default::default() };
            let r = copy(f, src, &mut sum, &mut |n| tick(i, n));
            let sum: String = sum.sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
            let whole = match r {
                Ok(w) => w,
                Err(e) => {
                    drop(to);
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
            };
            if let Some(t) = f.when.and_then(wall_to_system) {
                let _ = to.set_times(std::fs::FileTimes::new().set_modified(t));
            }
            Ok((whole, path.strip_prefix(&long).unwrap_or(&path).to_string_lossy().into_owned(), sum))
        };
        match one() {
            Ok((whole, path, sum)) => {
                let good = whole && f.state == State::Good;
                out.saved += 1;
                out.doubtful += !good as usize;
                let when = f.when.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
                list.push([path, f.folder.clone(), f.size.to_string(), when, if good { tr!("应该完整") } else { tr!("可能不完整") }, sum].iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                out.stopped = true;
                break;
            }
            Err(e) => {
                out.failed += 1;
                if out.errors.len() < 3 {
                    out.errors.push(format!("{}: {e}", f.name));
                }
                list.push([f.name.clone(), f.folder.clone(), f.size.to_string(), String::new(), tr!("没能保存：{e}", e), String::new()].iter().map(|c| cell(c)).collect::<Vec<_>>().join(","));
            }
        }
    }
    // Excel needs the mark in front to read the names right
    let name = long.join(format!("{}.csv", plain(&tr!("机灵的文件清单"))));
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(name).and_then(|mut f| f.write_all(format!("\u{FEFF}{}\r\n", list.join("\r\n")).as_bytes()));
    if let Err(e) = written {
        out.errors.push(tr!("没能写下文件清单：{e}", e));
    }
    Ok(out)
}

fn wall_to_system(t: i64) -> Option<std::time::SystemTime> {
    let wall = chrono::DateTime::from_timestamp(t, 0)?.naive_utc();
    let t = wall.and_local_timezone(chrono::Local).earliest()?.timestamp();
    std::time::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(t).ok()?))
}

/// The files of an NTFS volume that aren't deleted and that `keep` wants, out of its file table. For the rescue
/// mode: Windows' recovery environment can't go into a folder OneDrive looks after, and the table asks for no rights.
pub(crate) fn living(id: &str, keep: &dyn Fn(&Lost) -> bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Result<Vec<Lost>, String> {
    begin();
    let p = place(id)?;
    let _breaker = Breaker::new();
    let v = Volume::open(&p.path).map_err(|e| tr!("打不开这个分区：{e}", e))?;
    let src = p.window(&v);
    let mut files = undel_ntfs::files_with(&src, true, &|f| f.alive && !f.leaving && keep(f), step).ok_or_else(|| tr!("没能读懂这个分区的文件表，它可能坏了。"))?;
    let used = Bits { bits: vec![], base: 0, cluster: 4096 };
    files.iter_mut().for_each(|f| {
        judge(f, &used);
    });
    Ok(files)
}

/// Copies files `living` gave into a new folder `name` on another volume.
pub(crate) fn copy_living(id: &str, files: &[&Lost], letter: &str, name: &str, tick: &mut dyn FnMut(usize, u64) -> bool) -> Result<Saved, String> {
    begin();
    let p = place(id)?;
    let _breaker = Breaker::new();
    let v = Volume::open(&p.path).map_err(|e| tr!("打不开这个分区：{e}", e))?;
    let to = target(letter)?;
    if to.id == p.path {
        return Err(tr!("不能复制到同一个分区，请选别的盘。"));
    }
    log(&format!("Copying {} files to {}", files.len(), to.letter));
    write_out(files, &p.window(&v), &to, name, tick)
}

fn target(letter: &str) -> Result<Drive, String> {
    drives().into_iter().find(|d| !d.letter.is_empty() && d.letter.eq_ignore_ascii_case(letter)).ok_or_else(|| tr!("找不到要存到的那个盘了，请重新选一个。"))
}

/// Into a new folder, when there is room for all of them.
fn write_out(files: &[&Lost], src: &dyn Source, to: &Drive, name: &str, tick: &mut dyn FnMut(usize, u64) -> bool) -> Result<Saved, String> {
    let need = files.iter().fold(0u64, |n, f| n.saturating_add(f.size));
    if need.saturating_add(64 << 20) > to.free {
        return Err(tr!("{letter} 只剩 {free}，选中的文件有 {need}，放不下。", letter = to.letter, free = fmt_size(to.free), need = fmt_size(need)));
    }
    let root = PathBuf::from(format!("{}\\", to.letter)).join(format!("{name} {}", chrono::Local::now().format("%Y-%m-%d %H%M%S")));
    let out = save_all(files, src, &root, to.fs == "FAT32" || to.fs == "FAT", tick).map_err(|e| tr!("没能在 {letter} 上建文件夹：{e}", letter = to.letter, e))?;
    log(&format!("  {} saved, {} of them maybe not whole, {} failed, stopped {}", out.saved, out.doubtful, out.failed, out.stopped));
    Ok(out)
}

/// Copies the chosen files into a new folder on another drive (`letter`, "E:").
pub fn save(ids: &[usize], letter: &str, rep: &Reporter) -> Result<Saved, String> {
    let held = RESULTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let again = || tr!("上次找到的列表已经不能用了，请重新查找一遍。");
    let r = held.ok_or_else(again)?;
    let files: Vec<&Lost> = ids.iter().filter_map(|i| r.files.get(*i)).collect();
    if files.is_empty() || files.len() != ids.len() {
        return Err(again());
    }
    let _breaker = Breaker::new();
    let v = Volume::open(&r.place.path).map_err(|e| tr!("打不开这个分区：{e}", e))?;
    if r.place.made(&v) != r.made {
        return Err(again());
    }
    let to = target(letter)?;
    // a partition no table names may lie under a volume of the same disk
    let same = r.place.disk.is_some_and(|d| crate::wipe::disks_of_volume(to.id.trim_end_matches('\\')).is_none_or(|all| all.contains(&d)));
    if to.id == r.id || same {
        return Err(tr!("不能存回同一个盘：那样可能正好盖掉还没找回的文件。请选别的盘。"));
    }
    let need = files.iter().fold(0u64, |n, f| n.saturating_add(f.size));
    CANCEL.store(false, Ordering::Relaxed);
    log(&format!("Saving {} deleted files ({}) to {}", files.len(), fmt_size(need), to.letter));
    let (mut done, mut last, total) = (0u64, Instant::now(), files.len());
    let out = write_out(&files, &r.place.window(&v), &to, &tr!("机灵找回的文件"), &mut |i, n| {
        done += n;
        if last.elapsed() > Duration::from_millis(400) {
            last = Instant::now();
            rep.progress(TASK_ITEM, "run", &tr!("正在保存第 {n} / {total} 个文件…", n = i + 1, total), Some(done as f64 * 100.0 / need.max(1) as f64));
        }
        !CANCEL.load(Ordering::Relaxed)
    })?;
    *FOLDER.lock().unwrap_or_else(|e| e.into_inner()) = out.folder.clone();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u64 = 4096;

    fn bits(used: &[u64]) -> Bits {
        let mut bits = vec![0u8; 8];
        used.iter().for_each(|c| bits[(c / 8) as usize] |= 1 << (c % 8));
        Bits { bits, base: 0, cluster: C }
    }

    fn lost(name: &str, runs: &[(u64, u64)], size: u64) -> Lost {
        Lost { name: name.into(), size, written: size, body: Body::Runs(runs.iter().map(|(at, n)| (Some(at * C), n * C)).collect()), ..Default::default() }
    }

    /// Sticks and cards come here because something is wrong with them: whatever stands on one, the search ends
    /// soon, without a crash and without asking for more memory than there is.
    /// RIGWISE_FUZZ=<rounds> tries more of them (200000 take minutes).
    #[test]
    fn a_damaged_volume_does_no_harm() {
        let rounds = std::env::var("RIGWISE_FUZZ").ok().and_then(|n| n.parse().ok()).unwrap_or(4000);
        use crate::undel_fat::tests::{exfat, set, unused};
        let names = [set("Folder", 8, 512, true, true), unused(set("two.bin", 20, 600, false, false)), unused(set("sea.jpg", 14, 1000, true, false))].concat();
        let mut card = exfat(names, unused(set("inside.txt", 12, 10, true, false)));
        let mut at = 2048 + 31 * 512;
        for f in crate::undel_raw::tests::samples() {
            card[at..][..f.len()].copy_from_slice(&f);
            at = (at + f.len() - 2048).next_multiple_of(512) + 2048;
        }
        let ntfs = crate::undel_ntfs::tests::volume();
        let rep = Reporter::silent("test");
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for whole in [&card, &ntfs] {
            assert!(search(whole, false, true, &rep).unwrap().1.found > 0);
            // where something stands at all: a change among zeros mostly tells nothing
            let places: Vec<usize> = (0..whole.len()).filter(|i| whole[*i] != 0).collect();
            let mut read = 0;
            for _ in 0..rounds {
                let mut d = whole.clone();
                for _ in 0..=next(6) {
                    let at = (places[next(places.len())] + next(9)).saturating_sub(4).min(d.len() - 1);
                    d[at] = [0, 1, 0x7F, 0x80, 0xFF, next(256) as u8][next(6)];
                }
                if next(8) == 0 {
                    d.truncate(next(whole.len()));
                }
                let Ok((files, _)) = search(&d, next(3) == 0, next(4) == 0, &rep) else { continue };
                read += 1;
                for f in files {
                    if let Body::Runs(p) = &f.body {
                        assert!(p.iter().all(|(at, n)| at.is_none_or(|a| a + n <= whole.len() as u64)), "{f:?}");
                    }
                    assert!(f.unit <= 1 << 26, "{f:?}");
                    // saving stops when it is told to, however long the file claims to be
                    let mut steps = 0;
                    let _ = copy(&f, &d, &mut std::io::sink(), &mut |_| {
                        steps += 1;
                        steps < 20
                    });
                }
            }
            assert!(read > 1000, "{read}");
        }
    }

    /// A volume with a place that can't be read.
    struct Worn(Vec<u8>, std::ops::Range<u64>);

    impl Source for Worn {
        fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
            if at < self.1.end && at + buf.len() as u64 > self.1.start {
                return Err(std::io::ErrorKind::Other.into());
            }
            self.0.read(at, buf)
        }

        fn size(&self) -> u64 {
            self.0.len() as u64
        }
    }

    #[test]
    fn what_cannot_be_read_is_said() {
        let rep = Reporter::silent("test");
        let names = |r: &(Vec<Lost>, Summary)| r.0.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        let ntfs = crate::undel_ntfs::tests::volume();
        let r = search(&ntfs, false, false, &rep).unwrap();
        assert_eq!((names(&r), r.1.notes.len()), (["sea.jpg", "NOTE.TXT", "long.bin", "000001", "000002.png"].map(String::from).to_vec(), 0));
        assert!(r.0.iter().all(|f| f.held == f.nameless && (!f.held || f.folder.is_empty())), "{:?}", r.0);
        // the second half of the table: the rest of long.bin is described there
        let r = search(&Worn(ntfs, 24 * 1024..28 * 1024), false, false, &rep).unwrap();
        assert_eq!((names(&r).len(), r.1.notes.len()), (3, 1));
        assert!(r.0.iter().any(|f| f.name == "long.bin" && f.state == State::Part));
        // a drive without a format: a photo beside a bad place, and one that can't be read at all
        let mut d = vec![0u8; 1 << 20];
        let photo = crate::undel_raw::tests::samples().remove(0);
        d[8192..][..photo.len()].copy_from_slice(&photo);
        let r = search(&Worn(d.clone(), 300_000..310_000), true, false, &rep).unwrap();
        assert_eq!((names(&r), r.1.notes.len()), (vec!["000001.jpg".to_string()], 1));
        assert!(search(&Worn(d.clone(), 0..d.len() as u64), true, false, &rep).is_err());
        // a copy loses only the bad place
        let mut out = vec![];
        let f = Lost { size: 1 << 20, written: 1 << 20, body: Body::Runs(vec![(Some(0), 1 << 20)]), ..Default::default() };
        assert!(!copy(&f, &Worn(vec![7; 1 << 20], 500_000..500_001), &mut out, &mut |_| true).unwrap());
        assert_eq!((out.len(), out.iter().filter(|b| **b == 0).count()), (1 << 20, 4096));
    }

    #[test]
    fn free_places_in_a_row() {
        let b = Bits { bits: vec![0b1111_0001, 0xFF, 0b0111_1111, 0, 0b1111_1110], base: 100, cluster: 10 };
        assert_eq!(b.spans(), [(110, 30), (330, 100)]);
        assert!(b.free(110) && b.free(139) && !b.free(140) && !b.free(99) && !b.free(430) && !b.free(500));
    }

    #[test]
    fn what_is_left_is_said_honestly() {
        let mut d = vec![0u8; 64 * C as usize];
        let mut put = |c: usize, b: &[u8]| d[c * C as usize..][..b.len()].copy_from_slice(b);
        put(1, &[0xFF, 0xD8, 0xFF, 0xE0, 1]);
        put(10, b"another file's text");
        put(20, b"text");
        put(31, b"the second half");
        let used = bits(&[41, 50, 51]);
        let see = |mut f: Lost| {
            if judge(&mut f, &used) {
                look(&mut f, &d);
            }
            f.state
        };
        assert_eq!(see(lost("a.jpg", &[(1, 2)], 5000)), State::Good);
        assert_eq!(see(lost("b.jpg", &[(10, 1)], 4000)), State::Unsure, "free, but no photo any more");
        assert_eq!(see(lost("c.txt", &[(20, 1)], 4)), State::Good);
        assert_eq!(see(lost("d.jpg", &[(30, 1)], 4000)), State::Gone, "emptied by the SSD");
        assert_eq!(see(lost("e.jpg", &[(30, 2)], 8000)), State::Part, "only its start was emptied");
        assert_eq!(see(lost("f.txt", &[(20, 1), (41, 1)], 8000)), State::Part);
        assert_eq!(see(lost("g.txt", &[(50, 2)], 8000)), State::Gone, "all of it belongs to another file");
        assert_eq!(see(Lost { cut: true, ..lost("h.txt", &[(20, 1)], 90000) }), State::Part);
        assert_eq!(see(Lost { locked: true, ..lost("i.txt", &[(20, 1)], 4) }), State::Gone);
        assert_eq!(see(Lost { body: Body::Inline(b"x".to_vec()), ..lost("j.txt", &[], 1) }), State::Good);
        assert_eq!(see(Lost { body: Body::Runs(vec![(None, C)]), ..lost("k.txt", &[], 9) }), State::Gone, "nothing but a hole");
    }

    #[test]
    fn one_place_one_file() {
        let f = |name: &str, runs: &[(u64, u64)], when| Lost { when: Some(when), state: State::Good, ..lost(name, runs, 100) };
        let mut all = [f("new", &[(10, 5)], 9), f("old", &[(2, 1), (14, 3)], 5), f("older", &[(16, 1)], 4), f("alone", &[(20, 1)], 1), f("next to it", &[(15, 1)], 7)];
        doubt_the_older(&mut all);
        assert_eq!(all.map(|f| f.state), [State::Good, State::Unsure, State::Unsure, State::Good, State::Good]);
    }

    #[test]
    fn fat32_lost_half_of_the_place() {
        let mut d = vec![0u8; 64 * C as usize];
        d[5 * C as usize..][..4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        d[9 * C as usize..][..4].copy_from_slice(b"text");
        let see = |name: &str, maybe: &[u64]| {
            let mut f = Lost { maybe: maybe.iter().map(|c| c * C).collect(), ..lost(name, &[(maybe[0], 1)], 100) };
            look(&mut f, &d);
            (f.state, f.body)
        };
        let at = |c: u64| Body::Runs(vec![(Some(c * C), C)]);
        assert_eq!(see("a.jpg", &[2, 9, 5]), (State::Good, at(5)));
        assert_eq!(see("a.txt", &[2, 9]), (State::Good, at(9)));
        assert_eq!(see("a.txt", &[9, 5]).0, State::Unsure, "both could be it");
        assert_eq!(see("a.jpg", &[2, 3]).0, State::Gone);
    }

    #[test]
    fn names_lead_nowhere_else() {
        for (from, to) in [("..", "_"), (r"..\..\Windows", ".._.._Windows"), ("a:b", "a_b"), ("nul.txt", "_nul.txt"), ("COM1", "_COM1"), ("command.txt", "command.txt"), ("end. ", "end"), ("", "_"), ("照片.jpg", "照片.jpg")] {
            assert_eq!(plain(from), to);
        }
    }

    #[test]
    fn saved_files_are_the_same() {
        let mut d = vec![0u8; 64 * C as usize];
        d.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 7) as u8);
        let when = 1_780_000_000;
        let a = Lost { folder: r"Trip\..\Day 1".into(), when: Some(when), state: State::Good, ..lost("a.jpg", &[(3, 1), (9, 2)], 9000) };
        let b = Lost { written: 10, folder: r"Trip\..\Day 1".into(), state: State::Good, ..lost("A.JPG", &[(20, 1)], 100) };
        let c = lost("beyond.bin", &[(63, 2)], 8000); // its end can't be read
        let base = std::env::temp_dir().join(format!("rigwise-undelete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir(&base).unwrap();
        let root = base.join("out");
        let s = save_all(&[&a, &b, &c], &d, &root, false, &mut |_, _| true).unwrap();
        assert_eq!((s.saved, s.doubtful, s.failed), (3, 1, 0), "{:?}", s.errors);
        let dir = root.join("Trip").join("_").join("Day 1");
        let want = [&d[3 * 4096..4 * 4096], &d[9 * 4096..][..9000 - 4096]].concat();
        assert_eq!(std::fs::read(dir.join("a.jpg")).unwrap(), want);
        assert_eq!(std::fs::metadata(dir.join("a.jpg")).unwrap().modified().ok(), wall_to_system(when));
        let zeros = [&d[20 * 4096..][..10], &[0; 90]].concat();
        assert_eq!(std::fs::read(dir.join("A (2).JPG")).unwrap(), zeros, "what was never written reads as zeros");
        // nothing that is there already is touched
        assert!(save_all(&[&a], &d, &root, false, &mut |_, _| true).is_err());
        let s = save_all(&[&a], &d, &base.join("stopped"), false, &mut |_, n| n == 0).unwrap();
        assert!(s.stopped && s.saved == 0 && !base.join("stopped/Trip/_/Day 1/a.jpg").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_list_shows_the_users_files_first() {
        let f = |name: &str, folder: &str, when| Lost { folder: folder.into(), when, ..lost(name, &[(1, 1)], 10) };
        let all = [f("old.jpg", "Photos", Some(5)), f("new.jpg", "Photos", Some(9)), f("x.jpg", r"Users\me\AppData\Local\Cache", Some(99)), f("notes.txt", "", None)];
        let see = |text: &str, kind: &str, programs| {
            let l = pick(&all, &Filter { text: text.into(), kind: kind.into(), programs, ..Default::default() });
            (l.rows.iter().map(|r| r.id).collect::<Vec<_>>(), l.by_programs)
        };
        assert_eq!(see("", "", false), (vec![1, 0, 3], 1));
        assert_eq!(see("", "photo", true), (vec![2, 1, 0], 1));
        assert_eq!(see("PHOTOS", "", false), (vec![1, 0], 0));
        assert_eq!(see("note", "photo", false), (vec![], 0));
        assert!(by_programs(r"Windows\Temp") && !by_programs("Windows photos") && !by_programs("…"));
    }

    /// Reads only: every volume, and what is found on the one RIGWISE_UNDELETE names ("E:"). Numbers, no names
    /// of files, unless RIGWISE_UNDELETE_NAMES=1. RIGWISE_UNDELETE_TO saves everything found there.
    #[test]
    #[ignore]
    fn live_undelete() {
        let all = drives();
        for d in &all {
            println!("{:3} {:6} {:>10} free {:>10} removable {} trim {:?} raw {} {}", d.letter, d.fs, fmt_size(d.size), fmt_size(d.free), d.removable, d.trim, d.raw, d.block);
        }
        let on = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
        let rep = Reporter::silent("test");
        let start = Instant::now();
        // RIGWISE_PARTS="disk:3" or an image: its partitions, with RIGWISE_PARTS_ALL=1 the lost ones too
        let mut found = vec![];
        if let Ok(what) = std::env::var("RIGWISE_PARTS") {
            let l = partitions(&what, on("RIGWISE_PARTS_ALL"), &rep).unwrap();
            println!("{l:#?} in {} ms", start.elapsed().as_millis());
            found = l.rows.into_iter().filter(|p| !p.fs.is_empty()).map(|p| p.id).chain([l.whole]).collect();
        }
        // a volume, or "#0" for the first of those partitions
        let Ok(want) = std::env::var("RIGWISE_UNDELETE") else { return };
        let id = match want.strip_prefix('#') {
            Some(n) => found[n.parse::<usize>().unwrap()].clone(),
            None => all.iter().find(|d| d.letter == want || d.id == want).expect("no such volume").id.clone(),
        };
        let start = Instant::now();
        println!("{:?} in {} ms", scan(&id, on("RIGWISE_UNDELETE_DEEP"), &rep), start.elapsed().as_millis());
        for programs in [false, true] {
            let l = list(&Filter { programs, ..Default::default() });
            let count = |s| l.rows.iter().filter(|r| r.state == s).count();
            println!("with those of programs {programs}: {} files, {}; of the first {}: good {}, part {}, unsure {}, from the bin {}", l.all.len(), fmt_size(l.all.iter().map(|x| x.1).sum()), l.rows.len(), count(State::Good), count(State::Part), count(State::Unsure), l.rows.iter().filter(|r| r.binned).count());
            if on("RIGWISE_UNDELETE_NAMES") && !programs {
                l.rows.iter().take(60).for_each(|r| println!("  {:?} {} | {} | {} | bin {}", r.state, r.folder, r.name, r.size, r.binned));
            }
        }
        if let Ok(to) = std::env::var("RIGWISE_UNDELETE_TO") {
            let ids: Vec<usize> = list(&Filter::default()).all.iter().map(|x| x.0).collect();
            println!("{:?}", save(&ids, &to, &rep));
        }
    }
}
