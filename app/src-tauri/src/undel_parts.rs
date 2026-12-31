//! Partitions of a disk, and those its table doesn't know any more (undelete.rs): deleted ones, ones whose boot
//! sector is damaged, and those of a disk whose table is gone. Every format writes a second copy of the boot
//! sector: NTFS into the last sector of the partition, FAT32 into sector 6, exFAT into sector 12. Where both are
//! gone, NTFS' file table tells where its volume began.
//!
//! Layout: UEFI specification 2.10, chapter 5 (GPT and MBR).

use crate::undelete::{read_most, u16_at, u32_at, u64_at, utf16, Source};
use crate::{undel_fat, undel_ntfs};

pub type Boot = [u8; 512];

/// A part of a source, with another boot sector in front when its own is no good.
pub struct Window<'a> {
    pub src: &'a dyn Source,
    pub base: u64,
    pub size: u64,
    pub boot: Option<Boot>,
}

impl<'a> Window<'a> {
    pub fn new(src: &'a dyn Source, base: u64, size: u64, boot: Option<Boot>) -> Self {
        let room = src.size().saturating_sub(base);
        Window { src, base, size: size.min(room), boot }
    }
}

impl Source for Window<'_> {
    fn read(&self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
        at.checked_add(buf.len() as u64).filter(|e| *e <= self.size).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        match &self.boot {
            Some(b) if at < 512 => {
                let n = buf.len().min(512 - at as usize);
                buf[..n].copy_from_slice(&b[at as usize..][..n]);
                if buf.len() > n { self.src.read(self.base + at + n as u64, &mut buf[n..]) } else { Ok(()) }
            }
            _ => self.src.read(self.base + at, buf),
        }
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn missed(&self, bytes: u64) {
        self.src.missed(bytes);
    }
}

/// A volume that can be read: its format, its name, and the boot sector to use when its own is no good.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub fs: &'static str,
    pub label: String,
    pub boot: Option<Boot>,
}

fn format(b: &Boot) -> &'static str {
    match &b[3..11] {
        b"NTFS    " => "NTFS",
        b"EXFAT   " => "exFAT",
        _ if &b[82..87] == b"FAT32" => "FAT32",
        _ => "FAT",
    }
}

fn sector(src: &dyn Source, at: u64) -> Option<Boot> {
    let mut b = [0; 512];
    src.read(at, &mut b).ok()?;
    Some(b)
}

/// Reads as a volume with this boot sector?
fn fits(src: &dyn Source, base: u64, size: u64, boot: Boot) -> Option<String> {
    let w = Window::new(src, base, size, Some(boot));
    undel_ntfs::label(&w).or_else(|| undel_fat::label(&w))
}

/// Looks whether a volume can be read: with its own boot sector, with the copy, or with one made anew.
pub fn known(src: &dyn Source) -> Option<Known> {
    by_itself(src).or_else(|| made_anew(src))
}

fn made_anew(src: &dyn Source) -> Option<Known> {
    let b = undel_fat::boot_of_tables(src)?;
    Some(Known { fs: format(&b), label: fits(src, 0, src.size(), b)?, boot: Some(b) })
}

fn by_itself(src: &dyn Source) -> Option<Known> {
    let own = sector(src, 0);
    if let Some(b) = own
        && let Some(label) = fits(src, 0, src.size(), b)
    {
        return Some(Known { fs: format(&b), label, boot: None });
    }
    [512u64, 4096].iter().flat_map(|s| [6 * s, 12 * s, src.size().saturating_sub(*s)]).find_map(|at| {
        let b = sector(src, at)?;
        Some(Known { fs: format(&b), label: fits(src, 0, src.size(), b)?, boot: Some(b) })
    })
}

/// A partition, in bytes from the start of the disk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub base: u64,
    pub size: u64,
    pub fs: String,
    pub label: String,
    /// no table names it
    pub lost: bool,
    pub boot: Option<Boot>,
}

/// What the partition table says; empty: there is none, or none that can be read.
pub fn table(src: &dyn Source) -> Vec<Part> {
    let mut out: Vec<Part> = [512u64, 4096]
        .iter()
        .find_map(|s| gpt(src, *s, *s).or_else(|| gpt(src, src.size().checked_sub(*s)?, *s)))
        .unwrap_or_else(|| mbr(src));
    out.retain(|p| p.size > 0 && p.base < src.size());
    out.iter_mut().for_each(|p| p.size = p.size.min(src.size() - p.base));
    out.sort_by_key(|p| p.base);
    out.dedup_by_key(|p| p.base);
    out
}

fn gpt(src: &dyn Source, at: u64, sector: u64) -> Option<Vec<Part>> {
    let mut b = [0u8; 512];
    src.read(at, &mut b).ok()?;
    if &b[..8] != b"EFI PART" {
        return None;
    }
    let (first, many, each) = (u64_at(&b, 72)?.checked_mul(sector)?, u32_at(&b, 80)?.min(1024) as u64, u32_at(&b, 84)? as u64);
    if !(128..=4096).contains(&each) {
        return None;
    }
    let mut list = vec![0u8; (many * each).next_multiple_of(4096) as usize];
    src.read(first, &mut list).ok()?;
    let one = |e: &[u8]| {
        let (from, to) = (u64_at(e, 32)?, u64_at(e, 40)?);
        if e[..16].iter().all(|x| *x == 0) || to < from {
            return None;
        }
        Some(Part { base: from.checked_mul(sector)?, size: (to - from).checked_add(1)?.checked_mul(sector)?, label: utf16(&e[56..128]).trim_end_matches('\0').to_string(), ..Default::default() })
    };
    Some(list.chunks_exact(each as usize).filter_map(one).collect())
}

fn mbr(src: &dyn Source) -> Vec<Part> {
    const SECTOR: u64 = 512;
    let mut out = vec![];
    // (kind, first sector, how many) of the four places in a table
    let read = |at: u64| -> Option<Vec<(u8, u64, u64)>> {
        let b = sector(src, at)?;
        if b[510..] != [0x55, 0xAA] || matches!(&b[3..11], b"NTFS    " | b"EXFAT   ") || b[446..510].chunks_exact(16).any(|e| !matches!(e[0], 0 | 0x80)) {
            return None;
        }
        Some(b[446..510].chunks_exact(16).map(|e| (e[4], u32_at(e, 8).unwrap_or(0) as u64, u32_at(e, 12).unwrap_or(0) as u64)).filter(|e| e.0 != 0 && e.2 != 0).collect())
    };
    for (kind, first, many) in read(0).unwrap_or_default() {
        match kind {
            0xEE => {} // stands for a GPT, which can't be read
            // a chain of tables inside a partition, each with one partition and the way to the next
            0x05 | 0x0F | 0x85 => {
                let mut next = 0;
                for _ in 0..64 {
                    let Some(t) = read((first + next) * SECTOR) else { break };
                    let mut way = None;
                    for (k, f, m) in t {
                        if matches!(k, 0x05 | 0x0F | 0x85) { way = Some(f) } else { out.push(Part { base: (first + next + f) * SECTOR, size: m * SECTOR, ..Default::default() }) }
                    }
                    match way {
                        Some(w) if w > next => next = w,
                        _ => break,
                    }
                }
            }
            _ => out.push(Part { base: first * SECTOR, size: many * SECTOR, ..Default::default() }),
        }
    }
    out
}

/// The volume that a sector belongs to, when it is a boot sector or the copy of one, or the first record of a
/// file table. `at`: where it lies on the disk.
fn from_here(src: &dyn Source, at: u64, b: &[u8], end: u64) -> Option<Part> {
    let boot: Boot = b.get(..512)?.try_into().ok()?;
    let unit = |shift: u8| 1u64.checked_shl(shift as u32).filter(|s| (512..=4096).contains(s));
    // where it may have begun, and how long it was
    let mut places: Vec<(u64, u64, Boot)> = vec![];
    match &b[3..11] {
        b"NTFS    " => {
            let s = u16_at(b, 11)? as u64;
            // the last sector, that of the copy, isn't counted
            let long = u64_at(b, 40)?.checked_mul(s)?;
            places.push((at, long.checked_add(s)?, boot));
            places.extend(at.checked_sub(long).map(|base| (base, long + s, boot)));
        }
        b"EXFAT   " => {
            let s = unit(b[108])?;
            let long = u64_at(b, 72)?.checked_mul(s)?;
            places.push((at, long, boot));
            places.extend(at.checked_sub(12 * s).map(|base| (base, long, boot)));
        }
        _ if &b[82..87] == b"FAT32" && b[510..512] == [0x55, 0xAA] => {
            let s = u16_at(b, 11)? as u64;
            let long = u32_at(b, 32)? as u64 * s;
            places.push((at, long, boot));
            places.extend(at.checked_sub(6 * s).map(|base| (base, long, boot)));
        }
        _ if b.starts_with(b"FILE") => {
            let (back, long, boot) = undel_ntfs::boot_of_table(src, at)?;
            let base = at.checked_sub(back)?;
            places.push((base, end.checked_sub(base)?.min(long), boot));
        }
        _ => return None,
    }
    places.into_iter().filter(|p| p.1 >= 1 << 15 && p.0 + (p.1 >> 1) < src.size()).find_map(|(base, size, boot)| {
        let label = fits(src, base, size, boot)?;
        let own = sector(src, base) == Some(boot);
        Some(Part { base, size: size.min(src.size() - base), fs: format(&boot).into(), label, lost: true, boot: (!own).then_some(boot) })
    })
}

/// The partitions of a disk: those its table names, and with `all` also those that are found by reading every
/// place no readable partition lies on. `step(done, all)` answers false to stop.
pub fn find(src: &dyn Source, all: bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Vec<Part> {
    const BLOCK: u64 = 4 << 20;
    let mut out = table(src);
    let bare = out.is_empty();
    // a stick without a table is one volume from its first sector on
    let one = |k: Known| vec![Part { base: 0, size: src.size(), fs: k.fs.into(), label: k.label, lost: false, boot: k.boot }];
    if bare && let Some(k) = by_itself(src) {
        return one(k);
    }
    for p in &mut out {
        if sector(src, p.base).is_some_and(|b| &b[3..11] == b"-FVE-FS-") {
            p.fs = "BitLocker".into();
        } else if let Some(k) = known(&Window::new(src, p.base, p.size, None)) {
            (p.fs, p.label, p.boot) = (k.fs.into(), k.label, k.boot);
        }
    }
    if !all {
        return out;
    }
    let mut at = 0;
    let mut gaps: Vec<(u64, u64)> = vec![];
    for p in out.iter().filter(|p| !p.fs.is_empty()) {
        if p.base > at {
            gaps.push((at, p.base));
        }
        at = at.max(p.base + p.size);
    }
    if src.size() > at {
        gaps.push((at, src.size()));
    }
    let sum: u64 = gaps.iter().map(|g| g.1 - g.0).sum();
    let (mut before, mut buf) = (0, vec![0u8; BLOCK as usize]);
    let mut dead = 0;
    for (from, to) in gaps {
        let mut at = from;
        while at < to {
            let n = (to - at).min(BLOCK);
            let block = &mut buf[..n as usize];
            // nothing can be read any more: the drive is gone or dead
            let lost = read_most(src, at, block, if dead < 4 { 64 << 10 } else { BLOCK as usize });
            dead = if lost == n { dead + 1 } else { 0 };
            if dead == 256 {
                return out;
            }
            let mut next = at + n;
            for (i, s) in block.chunks_exact(512).enumerate() {
                if !matches!(s[3], b'N' | b'E' | b'M' | b'm') && !s.starts_with(b"FILE") && &s[82..87] != b"FAT32" {
                    continue;
                }
                let place = at + i as u64 * 512;
                // a copy at the end of a volume that was found by its first sector
                if out.iter().any(|p| !p.fs.is_empty() && (p.base..p.base + p.size).contains(&place)) {
                    continue;
                }
                if let Some(p) = from_here(src, place, s, to) {
                    // the table's entry for the same place, which couldn't be read until now
                    out.retain(|o| o.base != p.base);
                    let end = (p.base + p.size).min(to);
                    out.push(p);
                    if end > place {
                        next = end;
                        break;
                    }
                }
            }
            at = next.max(at + 512);
            if !step(before + (at.min(to) - from), sum) {
                out.sort_by_key(|p| p.base);
                return out;
            }
        }
        before += to - from;
    }
    if bare && out.is_empty() && let Some(k) = made_anew(src) {
        return one(k);
    }
    out.sort_by_key(|p| p.base);
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::undel_fat::tests::{exfat, set};

    /// `outer`: how long the NTFS volume of the tests is when it says so itself.
    fn ntfs() -> Vec<u8> {
        let mut d = crate::undel_ntfs::tests::volume();
        let sectors = d.len() as u64 / 512;
        d[40..48].copy_from_slice(&sectors.to_le_bytes());
        let copy = d[..512].to_vec();
        d.extend(copy);
        d
    }

    fn card() -> Vec<u8> {
        let mut d = exfat(set("alive.txt", 11, 10, true, false), vec![]);
        let sectors = d.len() as u64 / 512;
        d[72..80].copy_from_slice(&sectors.to_le_bytes());
        d
    }

    /// 1 MB: an NTFS partition at 64 KB, an exFAT one at 512 KB, and a table that names only `named`.
    fn disk(named: &[(u64, u64)]) -> Vec<u8> {
        let mut d = vec![0u8; 1 << 20];
        let (a, b) = (ntfs(), card());
        d[64 << 10..][..a.len()].copy_from_slice(&a);
        d[512 << 10..][..b.len()].copy_from_slice(&b);
        for (i, (base, size)) in named.iter().enumerate() {
            let e = 446 + i * 16;
            d[e + 4] = 7;
            d[e + 8..e + 12].copy_from_slice(&((base / 512) as u32).to_le_bytes());
            d[e + 12..e + 16].copy_from_slice(&((size / 512) as u32).to_le_bytes());
        }
        (d[510], d[511]) = (0x55, 0xAA);
        d
    }

    fn see(p: &[Part]) -> Vec<(u64, String, bool, bool)> {
        p.iter().map(|p| (p.base >> 10, p.fs.clone(), p.lost, p.boot.is_some())).collect()
    }

    fn is(kb: u64, fs: &str, lost: bool, copy: bool) -> (u64, String, bool, bool) {
        (kb, fs.into(), lost, copy)
    }

    #[test]
    fn partitions_no_table_names() {
        let n = ntfs().len() as u64;
        let d = disk(&[(64 << 10, n)]);
        assert_eq!(see(&find(&d, false, &mut |_, _| true)), [is(64, "NTFS", false, false)]);
        let all = [is(64, "NTFS", false, false), is(512, "exFAT", true, false)];
        assert_eq!(see(&find(&d, true, &mut |_, _| true)), all);
        // the table is gone altogether
        let mut d = disk(&[]);
        d[..512].fill(0);
        let both = [is(64, "NTFS", true, false), is(512, "exFAT", true, false)];
        let got = find(&d, true, &mut |_, _| true);
        assert_eq!(see(&got), both);
        assert_eq!(got[0].size, n);
        // the boot sector too: the copy behind the volume tells the same, and without that the file table does
        d[64 << 10..][..512].fill(0);
        let got = find(&d, true, &mut |_, _| true);
        assert_eq!(see(&got), [is(64, "NTFS", true, true), is(512, "exFAT", true, false)]);
        d[(64 << 10) + n as usize - 512..][..512].fill(0);
        let got = find(&d, true, &mut |_, _| true);
        assert_eq!(see(&got), [is(64, "NTFS", true, true), is(512, "exFAT", true, false)]);
        let w = Window::new(&d, got[0].base, got[0].size, got[0].boot);
        assert_eq!(undel_ntfs::files(&w, true, &mut |_, _| true).unwrap().len(), 6);
    }

    #[test]
    fn a_volume_windows_wants_to_format() {
        let mut d = ntfs();
        assert_eq!(known(&d).map(|k| (k.fs, k.boot.is_some())), Some(("NTFS", false)));
        d[..512].fill(0xFF);
        let k = known(&d).unwrap();
        assert_eq!((k.fs, k.boot.is_some()), ("NTFS", true));
        let w = Window::new(&d, 0, d.len() as u64, k.boot);
        let got = undel_ntfs::files(&w, true, &mut |_, _| true).unwrap();
        assert!(got.iter().any(|f| f.name == "alive.txt" && f.alive) && got.iter().any(|f| f.name == "sea.jpg" && !f.alive));
        assert_eq!(known(&vec![0u8; 1 << 16]), None);
        // a sector that only looks like one leads nowhere
        let mut lone = vec![0u8; 1 << 16];
        lone[..512].copy_from_slice(&ntfs()[..512]);
        assert_eq!(known(&lone), None);
    }

    #[test]
    fn a_gpt_and_its_copy() {
        let mut d = disk(&[]);
        let n = ntfs().len() as u64;
        let mut e = vec![0u8; 128];
        e[0] = 1;
        e[32..40].copy_from_slice(&128u64.to_le_bytes());
        e[40..48].copy_from_slice(&(127 + n / 512).to_le_bytes());
        let head = |list: u64| {
            let mut h = [0u8; 512];
            h[..8].copy_from_slice(b"EFI PART");
            h[72..80].copy_from_slice(&list.to_le_bytes());
            (h[80], h[84]) = (4, 128);
            h
        };
        let last = d.len() - 512;
        d[1024..1152].copy_from_slice(&e);
        d[last - 4096..][..128].copy_from_slice(&e);
        d[512..1024].copy_from_slice(&head(2));
        d[last..].copy_from_slice(&head(last as u64 / 512 - 8));
        assert_eq!(see(&find(&d, false, &mut |_, _| true)), [is(64, "NTFS", false, false)]);
        d[..1536].fill(0);
        assert_eq!(see(&find(&d, false, &mut |_, _| true)), [is(64, "NTFS", false, false)]);
    }

    /// Whatever stands there, it ends, and nothing lies outside.
    #[test]
    fn a_damaged_disk_does_no_harm() {
        let whole = disk(&[(64 << 10, ntfs().len() as u64), (512 << 10, 40 << 10)]);
        let places: Vec<usize> = (0..whole.len()).filter(|i| whole[*i] != 0).collect();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..std::env::var("RIGWISE_FUZZ").ok().and_then(|n| n.parse().ok()).unwrap_or(600) {
            let mut d = whole.clone();
            for _ in 0..=next(8) {
                let at = (places[next(places.len())] + next(9)).saturating_sub(4);
                d[at] = [0, 1, 0x7F, 0x80, 0xFF, next(256) as u8][next(6)];
            }
            for p in find(&d, true, &mut |_, _| true) {
                assert!(p.base + p.size <= d.len() as u64, "{p:?}");
            }
        }
    }
}
