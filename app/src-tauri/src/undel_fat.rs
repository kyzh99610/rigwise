//! What FAT16, FAT32 and exFAT still know about deleted files (undelete.rs): the entry in the folder stays, only
//! marked as unused. Layout: Microsoft's "FAT: General Overview of On-Disk Format" and "exFAT file system
//! specification".
//!
//! exFAT says whether a file lies in one piece, and leaves the chain of its clusters alone when it is deleted.
//! FAT wipes the chain, and Windows wipes the upper half of the first cluster's number in the entry too: the
//! file is taken to lie in one piece, and the upper half is looked for (`Lost::maybe`).

use std::collections::HashSet;

use crate::undelete::{dos_time, read_most, u16_at, u32_at, u64_at, utf16, Bits, Body, Lost, Run, Source};

enum Root {
    Cluster(u32),
    /// FAT16: a place of its own before the clusters
    Fixed(u64, u64),
}

pub struct Volume<'a> {
    src: &'a dyn Source,
    /// exFAT
    pub ex: bool,
    pub cluster: u64,
    /// where cluster 2 begins
    pub heap: u64,
    count: u32,
    root: Root,
    /// the next cluster of each cluster
    next: Vec<u32>,
}

pub fn open(src: &dyn Source) -> Option<Volume<'_>> {
    let mut b = [0u8; 512];
    src.read(0, &mut b).ok()?;
    let ex = &b[3..11] == b"EXFAT   ";
    let (sector, cluster, fat, fat_len, heap, count, root, wide);
    if ex {
        sector = 1u64.checked_shl(b[108] as u32).filter(|s| (512..=4096).contains(s))?;
        cluster = sector.checked_shl(b[109] as u32).filter(|c| (sector..=32 << 20).contains(c))?;
        fat = u32_at(&b, 80)? as u64 * sector;
        fat_len = u32_at(&b, 84)? as u64 * sector;
        heap = u32_at(&b, 88)? as u64 * sector;
        count = u32_at(&b, 92)?;
        root = Root::Cluster(u32_at(&b, 96)?);
        wide = true;
    } else {
        sector = u16_at(&b, 11)? as u64;
        if !(b[0] == 0xEB || b[0] == 0xE9) || !sector.is_power_of_two() || !(512..=4096).contains(&sector) || !b[13].is_power_of_two() || !(1..=2).contains(&b[16]) {
            return None;
        }
        cluster = sector * b[13] as u64;
        let or = |small: u16, big: u32| if small != 0 { small as u64 } else { big as u64 };
        fat = u16_at(&b, 14)? as u64 * sector;
        fat_len = or(u16_at(&b, 22)?, u32_at(&b, 36)?) * sector;
        let after = fat + fat_len * b[16] as u64;
        let fixed = (u16_at(&b, 17)? as u64 * 32).next_multiple_of(sector);
        heap = after + fixed;
        let end = or(u16_at(&b, 19)?, u32_at(&b, 32)?) * sector;
        count = u32::try_from(end.checked_sub(heap)? / cluster).ok()?;
        if fat_len == 0 || count < 4085 {
            return None; // FAT12: floppies only
        }
        wide = count >= 65525;
        root = if wide { Root::Cluster(u32_at(&b, 44)?) } else { Root::Fixed(after, fixed) };
    }
    // a wrong number must not ask for more memory than the table can hold, nor lead out of the volume
    let width = if wide { 4 } else { 2 };
    let entries = (count as u64 + 2).min(fat_len / width);
    if fat + entries * width > src.size() || heap + count as u64 * cluster > src.size() || entries > 1 << 28 {
        return None;
    }
    let mut table = vec![0u8; (entries * width) as usize];
    for (i, part) in table.chunks_mut(1 << 20).enumerate() {
        src.read(fat + ((i as u64) << 20), part).ok()?;
    }
    let next = if wide { table.chunks_exact(4).map(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]]) & if ex { u32::MAX } else { 0x0FFF_FFFF }).collect() } else { table.chunks_exact(2).map(|e| u16::from_le_bytes([e[0], e[1]]) as u32).collect() };
    Some(Volume { src, ex, cluster, heap, count, root, next })
}

/// What is said of a file or folder in a folder.
struct Entry {
    lost: Lost,
    dir: bool,
    alive: bool,
    first: u32,
    /// exFAT: it lies in one piece
    whole: bool,
    /// FAT32: the upper half of the first cluster's number is gone
    half: bool,
}

impl Volume<'_> {
    fn known(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.count
    }

    fn at(&self, c: u32) -> u64 {
        self.heap + (c - 2) as u64 * self.cluster
    }

    /// The clusters in use: exFAT has a bitmap (entry 0x81 in the root folder), FAT its table.
    pub fn bits(&self) -> Option<Bits> {
        let bits = if self.ex {
            let root = self.folder(match self.root { Root::Cluster(c) => c, _ => return None }, None, true);
            let e = root.chunks_exact(32).find(|e| e[0] == 0x81)?;
            let (first, size) = (u32_at(e, 20)?, u64_at(e, 24)?.min(self.count as u64 / 8 + 1));
            let mut out = vec![];
            for (at, len) in self.chain(first, size) {
                let mut b = vec![0u8; len as usize];
                self.src.read(at?, &mut b).ok()?;
                out.extend(b);
            }
            out.truncate(size as usize);
            out
        } else {
            let mut out = vec![0u8; self.count as usize / 8 + 1];
            self.next.iter().skip(2).enumerate().filter(|(_, n)| **n != 0).for_each(|(i, _)| out[i / 8] |= 1 << (i % 8));
            out
        };
        Some(Bits { bits, base: self.heap, cluster: self.cluster })
    }

    /// The places of a file that is written down in the table, as far as `size` needs them.
    fn chain(&self, first: u32, size: u64) -> Vec<Run> {
        let mut out: Vec<Run> = vec![];
        let (mut c, mut have) = (first, 0);
        // a damaged chain can lead back into itself (Brent's way to notice)
        let (mut mark, mut steps, mut until) = (0, 0u64, 1u64);
        while self.known(c) && have < size && c != mark {
            if steps == until {
                (mark, steps, until) = (c, 0, until * 2);
            }
            steps += 1;
            match out.last_mut() {
                Some((Some(at), len)) if *at + *len == self.at(c) => *len += self.cluster,
                _ => out.push((Some(self.at(c)), self.cluster)),
            }
            have += self.cluster;
            c = self.next.get(c as usize).copied().unwrap_or(0);
        }
        out
    }

    fn whole(&self, first: u32, size: u64) -> Vec<Run> {
        let room = (self.count - (first - 2)) as u64 * self.cluster;
        vec![(Some(self.at(first)), size.next_multiple_of(self.cluster).min(room))]
    }

    /// The bytes of a folder. `size`: exFAT says how long one is; None: as far as the table leads.
    fn folder(&self, first: u32, size: Option<(u64, bool)>, alive: bool) -> Vec<u8> {
        const MOST: u64 = 256 << 20; // the largest an exFAT folder may be
        if !self.known(first) {
            return vec![];
        }
        let places = match size {
            Some((n, true)) => self.whole(first, n.clamp(1, MOST)),
            Some((n, false)) => self.chain(first, n.clamp(1, MOST)),
            None if alive => self.chain(first, MOST),
            // FAT, deleted: nothing says how long it was, the first cluster is certain
            None => self.whole(first, 1),
        };
        self.bytes(&places)
    }

    fn bytes(&self, places: &[Run]) -> Vec<u8> {
        let mut out = vec![];
        for (at, len) in places {
            let mut b = vec![0u8; *len as usize];
            if let Some(at) = at {
                read_most(self.src, *at, &mut b, 4096);
            }
            out.extend(b);
        }
        out
    }

    fn entries(&self, b: &[u8]) -> Vec<Entry> {
        if self.ex { exfat_entries(b) } else { fat_entries(b, self.count >= 65525) }
    }
}

/// Two bytes over all entries of a file: it tells whether all of them are still there.
fn checksum(set: &[u8]) -> u16 {
    set.iter().enumerate().filter(|(i, _)| *i != 2 && *i != 3).fold(0u16, |s, (_, b)| s.rotate_right(1).wrapping_add(*b as u16))
}

fn exfat_entries(b: &[u8]) -> Vec<Entry> {
    let mut out = vec![];
    let mut at = 0;
    while at + 32 <= b.len() {
        let kind = b[at];
        if kind == 0 {
            // the end; but a folder that was emptied and used again can hold old entries behind it
            at += 32;
            continue;
        }
        let len = (b[at + 1] as usize + 1) * 32;
        if kind & 0x7F != 0x05 || !(96..=19 * 32).contains(&len) || at + len > b.len() {
            at += 32;
            continue;
        }
        let mut set = b[at..at + len].to_vec();
        let alive = kind & 0x80 != 0;
        set.chunks_exact_mut(32).for_each(|e| e[0] |= 0x80);
        if set[32] != 0xC0 || u16_at(&set, 2) != Some(checksum(&set)) {
            at += 32;
            continue;
        }
        at += len;
        let s = &set[32..64];
        let name: Vec<u8> = set[64..].chunks_exact(32).filter(|e| e[0] == 0xC1).flat_map(|e| e[2..].to_vec()).take(s[3] as usize * 2).collect();
        let (written, size) = (u64_at(s, 8).unwrap_or(0), u64_at(s, 24).unwrap_or(0));
        out.push(Entry {
            lost: Lost { name: utf16(&name), size, written: written.min(size), when: dos_time(u16_at(&set, 14).unwrap_or(0), u16_at(&set, 12).unwrap_or(0)), ..Default::default() },
            dir: set[4] & 0x10 != 0,
            alive,
            first: u32_at(s, 20).unwrap_or(0),
            whole: s[1] & 2 != 0,
            half: false,
        });
    }
    out
}

fn fat_entries(b: &[u8], wide: bool) -> Vec<Entry> {
    let mut out = vec![];
    // the pieces of the long name before the entry they belong to, last piece first
    let mut long: Vec<(bool, u8, Vec<u8>)> = vec![];
    for e in b.chunks_exact(32) {
        if e[0] == 0 {
            long.clear();
            continue;
        }
        let alive = e[0] != 0xE5;
        if e[11] & 0x3F == 0x0F {
            let text = [&e[1..11], &e[14..26], &e[28..32]].concat();
            if long.last().is_some_and(|l| l.0 != alive || l.1 != e[13]) {
                long.clear();
            }
            long.push((alive, e[13], text));
            continue;
        }
        let pieces = std::mem::take(&mut long);
        if e[11] & 0x08 != 0 || e[0] == b'.' || e[11] & 0xC0 != 0 {
            continue; // the volume's name, the folder itself, the one above
        }
        let mut name = String::new();
        if pieces.last().is_some_and(|l| l.0 == alive) {
            let all: Vec<u8> = pieces.iter().rev().flat_map(|l| l.2.clone()).collect();
            name = utf16(&all).split('\0').next().unwrap_or_default().trim_end_matches('\u{FFFF}').to_string();
        }
        if name.is_empty() {
            // the first letter is what the mark of a deleted file is written over
            let part = |r: std::ops::Range<usize>, low: bool| {
                let t: String = e[r].iter().map(|c| if c.is_ascii_graphic() || *c == b' ' { *c as char } else { '_' }).collect();
                if low { t.trim_end().to_lowercase() } else { t.trim_end().to_string() }
            };
            let (stem, ext) = (part(0..8, e[12] & 8 != 0), part(8..11, e[12] & 16 != 0));
            name = if ext.is_empty() { stem } else { format!("{stem}.{ext}") };
        }
        let high = if wide { u16_at(e, 20).unwrap_or(0) as u32 } else { 0 };
        let size = u32_at(e, 28).unwrap_or(0) as u64;
        out.push(Entry {
            lost: Lost { name, size, written: size, when: dos_time(u16_at(e, 24).unwrap_or(0), u16_at(e, 22).unwrap_or(0)), ..Default::default() },
            dir: e[11] & 0x10 != 0,
            alive,
            first: high << 16 | u16_at(e, 26).unwrap_or(0) as u32,
            whole: true,
            half: wide && !alive && high == 0,
        });
    }
    out
}

/// Every deleted file whose entry is still there. `step(folders read, 0)` answers false to stop.
pub fn deleted(v: &Volume, step: &mut dyn FnMut(u64, u64) -> bool) -> Vec<Lost> {
    let mut out = vec![];
    let mut seen: HashSet<u32> = HashSet::new();
    let top = match v.root {
        Root::Cluster(c) => {
            seen.insert(c);
            v.folder(c, None, true)
        }
        Root::Fixed(at, len) => v.bytes(&[(Some(at), len)]),
    };
    let used = v.bits();
    // what is in the folder being read, and the folders still to read: only their places, a volume may have millions
    let mut bytes = top;
    let (mut path, mut alive) = (String::new(), true);
    let mut todo: Vec<(u32, Option<(u64, bool)>, String, bool)> = vec![];
    let (mut n, mut places_kept) = (0, 0usize);
    loop {
        n += 1;
        if !step(n, 0) {
            return vec![];
        }
        for mut e in v.entries(&bytes) {
            // what lies in a deleted folder was deleted with it, whatever its own entry says
            let gone = !e.alive || !alive;
            if gone {
                e.half |= !v.ex && !alive && e.first >> 16 == 0 && v.count >= 65525;
            }
            if e.dir {
                let inside = if path.is_empty() { e.lost.name.clone() } else { format!("{path}\\{}", e.lost.name) };
                let size = v.ex.then_some((e.lost.size, e.whole));
                let places = if gone && e.half { firsts(v, e.first) } else { vec![e.first] };
                for c in places {
                    // names inside each other without an end are no folders any more
                    if !v.known(c) || seen.contains(&c) || inside.len() > 4096 {
                        continue;
                    }
                    // a deleted folder's place can hold something else by now
                    if gone && !looks_like_folder(v, &v.folder(c, size, false), c) {
                        continue;
                    }
                    seen.insert(c);
                    todo.push((c, size, inside, !gone));
                    break;
                }
                continue;
            }
            let room = v.count as u64 * v.cluster;
            if !gone || e.lost.size == 0 || e.lost.size > room || !v.known(e.first) && !e.half {
                continue;
            }
            e.lost.folder = path.clone();
            if e.half {
                e.lost.maybe = firsts(v, e.first).into_iter().filter(|c| used.as_ref().is_none_or(|u| u.free(v.at(*c)))).map(|c| v.at(c)).collect();
                let Some(at) = e.lost.maybe.first().copied() else { continue };
                // hundreds of places each on a large volume: at some point only the first one is kept
                if places_kept > 16 << 20 {
                    e.lost.maybe.truncate(1);
                }
                places_kept += e.lost.maybe.len();
                e.lost.maybe.shrink_to_fit();
                e.lost.body = Body::Runs(vec![(Some(at), e.lost.size.next_multiple_of(v.cluster).min(v.heap + v.count as u64 * v.cluster - at))]);
            } else {
                e.lost.body = Body::Runs(if e.whole { v.whole(e.first, e.lost.size) } else { v.chain(e.first, e.lost.size) });
            }
            let Body::Runs(p) = &e.lost.body else { continue };
            e.lost.cut = p.iter().map(|p| p.1).sum::<u64>() < e.lost.size;
            out.push(e.lost);
        }
        let Some((c, size, next, is)) = todo.pop() else { return out };
        (bytes, path, alive) = (v.folder(c, size, is), next, is);
    }
}

/// The clusters whose number ends like that.
fn firsts(v: &Volume, low: u32) -> Vec<u32> {
    (0..=(v.count + 1) >> 16).map(|h| h << 16 | low & 0xFFFF).filter(|c| v.known(*c)).collect()
}

fn looks_like_folder(v: &Volume, b: &[u8], first: u32) -> bool {
    if v.ex {
        return !exfat_entries(b).is_empty();
    }
    // the first entry names the folder itself, with its own place
    b.len() >= 64 && &b[..11] == b".          " && (u16_at(b, 20).unwrap_or(0) as u32) << 16 | u16_at(b, 26).unwrap_or(0) as u32 == if v.count >= 65525 { first } else { first & 0xFFFF } && b[32..34] == *b".."
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn set(name: &str, first: u32, size: u64, whole: bool, dir: bool) -> Vec<u8> {
        let wide: Vec<u16> = name.encode_utf16().collect();
        let pieces = wide.len().div_ceil(15);
        let mut b = vec![0u8; 64];
        (b[0], b[1], b[4], b[32]) = (0x85, pieces as u8 + 1, if dir { 0x10 } else { 0x20 }, 0xC0);
        b[12..16].copy_from_slice(&[0, 0x60, 0x9F, 0x5D]); // 2026-12-31 12:00
        (b[33], b[35]) = (if whole { 3 } else { 1 }, wide.len() as u8);
        b[40..48].copy_from_slice(&size.to_le_bytes());
        b[52..56].copy_from_slice(&first.to_le_bytes());
        b[56..64].copy_from_slice(&size.to_le_bytes());
        for p in wide.chunks(15) {
            let mut e = vec![0xC1, 0];
            e.extend(p.iter().flat_map(|c| c.to_le_bytes()));
            e.resize(32, 0);
            b.extend(e);
        }
        let sum = checksum(&b);
        b[2..4].copy_from_slice(&sum.to_le_bytes());
        b
    }

    pub fn unused(mut set: Vec<u8>) -> Vec<u8> {
        set.chunks_exact_mut(32).for_each(|e| e[0] &= 0x7F);
        set
    }

    /// 64 clusters of 512 bytes; the table at 1024, the clusters from 2048.
    pub fn exfat(root: Vec<u8>, folder: Vec<u8>) -> Vec<u8> {
        let mut d = vec![0u8; 2048 + 64 * 512];
        d[3..11].copy_from_slice(b"EXFAT   ");
        for (at, v) in [(80, 2u32), (84, 1), (88, 4), (92, 64), (96, 4)] {
            d[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        (d[108], d[109]) = (9, 0);
        let next = |d: &mut Vec<u8>, c: usize, n: u32| d[1024 + c * 4..1028 + c * 4].copy_from_slice(&n.to_le_bytes());
        next(&mut d, 4, 5); // the root folder has two clusters
        next(&mut d, 5, u32::MAX);
        next(&mut d, 20, 30); // a deleted file in two pieces
        next(&mut d, 30, u32::MAX);
        let mut top = vec![0u8; 32];
        top[0] = 0x81;
        top[20..24].copy_from_slice(&2u32.to_le_bytes());
        top[24..32].copy_from_slice(&8u64.to_le_bytes());
        top.extend(root);
        assert!(top.len() <= 1024 && folder.len() <= 512);
        d[2048..2050].copy_from_slice(&[0b1101, 0]); // clusters 2, 4 and 5 are in use
        d[3072..3072 + top.len()].copy_from_slice(&top);
        d[2048 + 8 * 512..2048 + 8 * 512 + folder.len()].copy_from_slice(&folder);
        d
    }

    #[test]
    fn exfat_keeps_the_entry() {
        let inside = set("inside.txt", 12, 10, true, false);
        let d = exfat([set("alive.txt", 11, 10, true, false), unused(set("a longer name than fifteen.jpg", 14, 1000, true, false)), unused(set("two.bin", 20, 600, false, false)), unused(set("Folder", 10, 512, true, true))].concat(), inside);
        let v = open(&d).unwrap();
        let mut got = deleted(&v, &mut |_, _| true);
        got.sort_by(|a, b| a.name.cmp(&b.name));
        let at = |c: u64| 2048 + (c - 2) * 512;
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.folder.as_str(), f.size, f.body.clone())).collect();
        assert_eq!(
            see,
            [
                ("a longer name than fifteen.jpg", "", 1000, Body::Runs(vec![(Some(at(14)), 1024)])),
                ("inside.txt", "Folder", 10, Body::Runs(vec![(Some(at(12)), 512)])),
                ("two.bin", "", 600, Body::Runs(vec![(Some(at(20)), 512), (Some(at(30)), 512)])),
            ]
        );
        let used = v.bits().unwrap();
        assert_eq!([2u64, 3, 4, 5, 6].map(|c| used.free(at(c))), [false, true, false, false, true]);
    }

    #[test]
    fn a_set_with_a_piece_missing_is_left_out() {
        let mut s = unused(set("photo.jpg", 9, 10, true, false));
        assert_eq!(exfat_entries(&s).len(), 1);
        s[70] ^= 1; // another file's name lies over the last entry
        assert!(exfat_entries(&s).is_empty());
    }

    #[test]
    fn fat_names() {
        let mut short = vec![0u8; 32];
        short[..11].copy_from_slice(b"\xE5EADME  TXT");
        (short[11], short[12], short[26], short[28]) = (0x20, 0x18, 7, 100);
        let mut long = vec![0xFFu8; 32];
        (long[0], long[11], long[12], long[13]) = (0xE5, 0x0F, 0, 0x77);
        let text: Vec<u8> = "Read me.txt\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        for (to, from) in [(1..11, 0..10), (14..26, 10..22), (28..30, 22..24)] {
            long[to].copy_from_slice(&text[from]);
        }
        let see = |b: &[u8]| fat_entries(b, true).into_iter().map(|e| (e.lost.name, e.first, e.half, e.alive)).collect::<Vec<_>>();
        assert_eq!(see(&short), [("_eadme.txt".to_string(), 7, true, false)]);
        assert_eq!(see(&[long.clone(), short.clone()].concat()), [("Read me.txt".to_string(), 7, true, false)]);
        // the long name of another, living entry isn't taken
        long[0] = 0x41;
        assert_eq!(see(&[long, short].concat()), [("_eadme.txt".to_string(), 7, true, false)]);
    }

    #[test]
    fn no_volume_of_this_kind() {
        assert!(open(&vec![0u8; 4096]).is_none());
        let mut d = exfat(vec![], vec![]);
        d[109] = 60; // clusters larger than exFAT allows
        assert!(open(&d).is_none());
    }
}
