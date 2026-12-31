//! What FAT16, FAT32 and exFAT still know about deleted files (undelete.rs): the entry in the folder stays, only
//! marked as unused. Layout: Microsoft's "FAT: General Overview of On-Disk Format" and "exFAT file system
//! specification".
//!
//! exFAT says whether a file lies in one piece, and leaves the chain of its clusters alone when it is deleted.
//! FAT wipes the chain, and Windows wipes the upper half of the first cluster's number in the entry too: the
//! file is taken to lie in one piece, and the upper half is looked for (`Lost::maybe`).
//!
//! A format empties the table and the top folder; the other folders stay in the free space (`old_files`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::undelete::{dos_time, read_most, stopped, u16_at, u32_at, u64_at, utf16, Bits, Body, Lost, Run, Source};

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
    /// where the table is, how long it is, and how many copies there are
    table: (u64, u64, u8),
    wide: bool,
}

/// What the boot sector says, without the table itself.
fn layout(src: &dyn Source) -> Option<Volume<'_>> {
    let mut b = [0u8; 512];
    src.read(0, &mut b).ok()?;
    let ex = &b[3..11] == b"EXFAT   ";
    let (sector, cluster, fat, fat_len, heap, count, root, wide, copies);
    if ex {
        sector = 1u64.checked_shl(b[108] as u32).filter(|s| (512..=4096).contains(s))?;
        cluster = sector.checked_shl(b[109] as u32).filter(|c| (sector..=32 << 20).contains(c))?;
        fat = u32_at(&b, 80)? as u64 * sector;
        fat_len = u32_at(&b, 84)? as u64 * sector;
        heap = u32_at(&b, 88)? as u64 * sector;
        count = u32_at(&b, 92)?;
        root = Root::Cluster(u32_at(&b, 96)?);
        wide = true;
        copies = b[110];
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
        copies = b[16];
    }
    // a wrong number must not ask for more memory than the table can hold, nor lead out of the volume
    let width = if wide { 4 } else { 2 };
    let entries = (count as u64 + 2).min(fat_len / width);
    if fat + entries * width > src.size() || heap + count as u64 * cluster > src.size() || entries > 1 << 28 {
        return None;
    }
    Some(Volume { src, ex, cluster, heap, count, root, next: vec![], table: (fat, entries * width, copies), wide })
}

pub fn open(src: &dyn Source) -> Option<Volume<'_>> {
    let mut v = layout(src)?;
    let (at, len, copies) = v.table;
    let mut table = vec![0u8; len as usize];
    // what FAT calls the length of a table is that of all its sectors, and the copy begins behind them
    let second = if v.ex { None } else { second_table(src).filter(|_| copies > 1) };
    for (i, part) in table.chunks_mut(1 << 20).enumerate() {
        let off = (i as u64) << 20;
        // a place that can't be read: from the copy, else around it
        if src.read(at + off, part).is_err() && second.is_none_or(|s| src.read(s + off, part).is_err()) {
            read_most(src, at + off, part, 4096);
            if stopped() {
                return None;
            }
        }
    }
    v.next = if v.wide {
        table.chunks_exact(4).map(|e| u32::from_le_bytes([e[0], e[1], e[2], e[3]]) & if v.ex { u32::MAX } else { 0x0FFF_FFFF }).collect()
    } else {
        table.chunks_exact(2).map(|e| u16::from_le_bytes([e[0], e[1]]) as u32).collect()
    };
    Some(v)
}

fn second_table(src: &dyn Source) -> Option<u64> {
    let mut b = [0u8; 512];
    src.read(0, &mut b).ok()?;
    let len = match u16_at(&b, 22)? {
        0 => u32_at(&b, 36)? as u64,
        n => n as u64,
    };
    Some((u16_at(&b, 14)? as u64 + len) * u16_at(&b, 11)? as u64)
}

/// The volume's name; None when what the boot sector says doesn't fit what is there.
pub fn label(src: &dyn Source) -> Option<String> {
    let v = layout(src)?;
    let mut first = [0u8; 4];
    src.read(v.table.0, &mut first).ok()?;
    if first[0] < 0xF0 || first[1] != 0xFF {
        return None; // a table begins with the kind of the drive and an end mark
    }
    let mut b = vec![0u8; match v.root { Root::Fixed(_, len) => len, _ => v.cluster.min(1 << 20) } as usize];
    let at = match v.root {
        Root::Cluster(c) if v.known(c) => v.at(c),
        Root::Cluster(_) => return None,
        Root::Fixed(at, _) => at,
    };
    src.read(at, &mut b).ok()?;
    if v.ex {
        let mut e = b.chunks_exact(32).take(64);
        // the list of used places stands in every top folder
        e.clone().find(|e| e[0] == 0x81)?;
        return Some(e.find(|e| e[0] == 0x83).map(|e| utf16(&e[2..2 + (e[1].min(11) as usize) * 2])).unwrap_or_default());
    }
    if b[..4096.min(b.len())].iter().any(|x| *x != 0) && !entries_like(&b) {
        return None;
    }
    let name = b.chunks_exact(32).take_while(|e| e[0] != 0).find(|e| e[11] & 0x3F == 0x08 && e[0] != 0xE5);
    Some(name.map(|e| e[..11].iter().map(|c| if c.is_ascii_graphic() || *c == b' ' { *c as char } else { '_' }).collect::<String>().trim().to_string()).unwrap_or_default())
}

/// A FAT32 boot sector made anew, when it and its copy are gone (a stick somebody began to write something else
/// to): from the two tables, which look the same and follow each other, and the top folder behind them.
pub fn boot_of_tables(src: &dyn Source) -> Option<[u8; 512]> {
    let mut b = vec![0u8; src.size().min(16 << 20) as usize & !511];
    read_most(src, 0, &mut b, 64 << 10);
    let heads: Vec<usize> = b
        .chunks_exact(512)
        .enumerate()
        .filter(|(_, s)| s[0] >= 0xF0 && s[1..3] == [0xFF, 0xFF] && s[3] & 15 == 15 && s[4..7] == [0xFF; 3] && s[7] & 3 == 3 && s[8..12] != [0; 4])
        .map(|(i, _)| i)
        .take(64)
        .collect();
    let (first, second) = heads.iter().enumerate().flat_map(|(i, a)| heads[i + 1..].iter().map(move |z| (*a, *z))).find(|(a, z)| b[a * 512..][..512] == b[z * 512..][..512] && *a < 65536)?;
    let (long, all) = (second - first, u32::try_from(src.size() / 512).ok()?);
    let heap = second + long;
    let boot = |per: u8| {
        let mut b = [0u8; 512];
        b[..13].copy_from_slice(b"\xEB\x58\x90MSDOS5.0\0\x02");
        b[13] = per;
        b[14..16].copy_from_slice(&(first as u16).to_le_bytes());
        b[16] = 2;
        b[21] = 0xF8;
        // no more than the table has entries for: what is read may be longer than the volume
        let most = (heap as u64 + (long as u64 * 128 - 2) * per as u64).min(all as u64) as u32;
        b[32..36].copy_from_slice(&most.to_le_bytes());
        b[36..40].copy_from_slice(&(long as u32).to_le_bytes());
        b[44] = 2;
        b[82..90].copy_from_slice(b"FAT32   ");
        b[510..].copy_from_slice(&[0x55, 0xAA]);
        b
    };
    let sizes = || (0..8).map(|i| 1u8 << i);
    // the clusters are at least so large that the table has an entry for each
    let enough = |per: &u8| ((all as usize).saturating_sub(heap) / *per as usize + 2).div_ceil(128) <= long;
    // better: a folder says itself which cluster it lies in
    let right = |per: &u8| {
        let at = |c: u32| (heap as u64 + (c as u64 - 2) * *per as u64) * 512;
        let mut top = [0u8; 4096];
        src.read(at(2), &mut top).ok()?;
        let of = |e: &[u8]| Some((u16_at(e, 20)? as u32) << 16 | u16_at(e, 26)? as u32);
        let c = top.chunks_exact(32).take_while(|e| e[0] != 0).find(|e| e[0] != 0xE5 && e[11] & 0x18 == 0x10).and_then(of).filter(|c| *c > 2)?;
        let mut in_it = [0u8; 512];
        src.read(at(c), &mut in_it).ok()?;
        (in_it.starts_with(b".          ") && of(&in_it[..32]) == Some(c)).then_some(())
    };
    sizes().find(|p| right(p).is_some()).or_else(|| sizes().find(enough)).map(boot)
}

/// Whether a cluster holds what a FAT folder holds.
fn entries_like(b: &[u8]) -> bool {
    let mut n = 0;
    for e in b.chunks_exact(32).take_while(|e| e[0] != 0) {
        let long = e[11] & 0x3F == 0x0F && e[26..28] == [0, 0];
        let short = e[11] & 0xC8 == 0 || e[11] & 0x3F == 0x08;
        let plain = e[1..11].iter().all(|c| *c >= 0x20 && !b"\"*+,/:;<=>?[\\]|".contains(c));
        if !long && !(short && plain) {
            return false;
        }
        n += 1;
    }
    n > 0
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
        if self.ex { exfat_entries(b) } else { fat_entries(b, self.wide) }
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

/// Fills in where a file lies. False: nothing is known about that.
fn place(v: &Volume, used: Option<&Bits>, kept: &mut usize, e: &mut Entry, alive: bool) -> bool {
    let room = v.count as u64 * v.cluster;
    if e.lost.size == 0 || e.lost.size > room || !v.known(e.first) && !e.half {
        return false;
    }
    if e.half {
        e.lost.guessed = true;
        e.lost.maybe = firsts(v, e.first).into_iter().filter(|c| used.is_none_or(|u| u.free(v.at(*c)))).map(|c| v.at(c)).collect();
        let Some(at) = e.lost.maybe.first().copied() else { return false };
        // hundreds of places each on a large volume: at some point only the first one is kept
        if *kept > 16 << 20 {
            e.lost.maybe.truncate(1);
        }
        *kept += e.lost.maybe.len();
        e.lost.maybe.shrink_to_fit();
        e.lost.body = Body::Runs(vec![(Some(at), e.lost.size.next_multiple_of(v.cluster).min(v.heap + v.count as u64 * v.cluster - at))]);
    } else {
        // the chain of a file that is there is right; of a deleted one only exFAT keeps it
        e.lost.guessed = !alive && !(v.ex && e.whole);
        e.lost.body = Body::Runs(if e.whole && (v.ex || !alive) { v.whole(e.first, e.lost.size) } else { v.chain(e.first, e.lost.size) });
    }
    let Body::Runs(p) = &e.lost.body else { return false };
    e.lost.cut = p.iter().map(|p| p.1).sum::<u64>() < e.lost.size;
    e.lost.alive = alive;
    true
}

/// Every deleted file whose entry is still there, and with `living` those that aren't deleted too.
/// `step(folders read, 0)` answers false to stop.
pub fn files(v: &Volume, living: bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Vec<Lost> {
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
            if !gone && !living || !place(v, used.as_ref(), &mut places_kept, &mut e, !gone) {
                continue;
            }
            e.lost.folder = path.clone();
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

// ------------------------------------------------------------------ folders of a volume that was formatted

/// Where a folder of an old volume begins, and the number of that cluster when it says so (FAT). A quick format
/// empties the top folder and the table only: the folders below it stay in the free space.
pub fn old_folder(b: &[u8]) -> Option<Option<u32>> {
    if b.len() < 96 {
        return None;
    }
    if &b[..11] == b".          " && &b[32..43] == b"..         " && b[11] & 0x10 != 0 && b[43] & 0x10 != 0 {
        return Some(Some((u16_at(b, 20)? as u32) << 16 | u16_at(b, 26)? as u32));
    }
    (matches!(b[0] & 0x7F, 0x05 | 0x40 | 0x41) && !exfat_entries(b).is_empty()).then_some(None)
}

/// A FAT32 volume whose boot sector and its copy are gone: two of its folders tell the size of the clusters and
/// where the first one was, since each says its own number.
fn guess<'a>(src: &'a dyn Source, starts: &[(u64, Option<u32>)]) -> Option<Volume<'a>> {
    let own: Vec<(u64, u64)> = starts.iter().filter_map(|(at, n)| Some((*at, (*n).filter(|n| *n > 1)? as u64))).take(2000).collect();
    let mut votes: HashMap<(u64, u64), usize> = HashMap::new();
    for w in own.windows(2) {
        let (Some(way), Some(steps)) = (w[1].0.checked_sub(w[0].0), w[1].1.checked_sub(w[0].1).filter(|n| *n > 0)) else { continue };
        let cluster = way / steps;
        if way % steps == 0 && cluster.is_power_of_two() && (512..=1 << 18).contains(&cluster)
            && let Some(heap) = w[0].0.checked_sub((w[0].1 - 2) * cluster)
        {
            *votes.entry((cluster, heap)).or_default() += 1;
        }
    }
    let ((cluster, heap), _) = votes.into_iter().max_by_key(|v| (v.1, v.0))?;
    let count = u32::try_from((src.size() - heap) / cluster).ok()?.max(65525);
    Some(Volume { src, ex: false, cluster, heap, count, root: Root::Fixed(0, 0), next: vec![], table: (0, 0, 0), wide: true })
}

/// The files in the folders that lie at `starts`. Each is taken to lie in one piece: the table that knew better
/// was emptied by the format.
pub fn old_files(src: &dyn Source, now: Option<Volume>, starts: &[(u64, Option<u32>)]) -> Vec<Lost> {
    let number = |v: &Volume, at: u64| at.checked_sub(v.heap).filter(|o| o % v.cluster == 0).and_then(|o| u32::try_from(o / v.cluster + 2).ok()).filter(|c| v.known(*c));
    let fits = |v: &Volume| {
        let right = starts.iter().filter(|(at, n)| number(v, *at).is_some_and(|c| if v.ex { n.is_none() } else { *n == Some(c) || !v.wide && *n == Some(c & 0xFFFF) })).count();
        right > 0 && right * 2 >= starts.len()
    };
    let Some(v) = now.filter(|v| fits(v)).or_else(|| guess(src, starts).filter(|v| fits(v))) else { return vec![] };
    let begins: HashSet<u32> = starts.iter().filter(|(_, n)| v.ex == n.is_none()).filter_map(|(at, _)| number(&v, *at)).collect();
    let read = |c: u32| {
        let mut b = vec![0u8; v.cluster as usize];
        read_most(v.src, v.at(c), &mut b, 4096);
        b
    };
    // folders that some entry names begin a new one, also when they lie right behind another
    let mut named: HashMap<u32, (String, u32)> = HashMap::new();
    let mut heads: BTreeMap<u32, Vec<u8>> = begins.iter().map(|c| (*c, vec![])).collect();
    for c in begins.iter().filter(|_| !stopped()) {
        for e in v.entries(&read(*c)).into_iter().filter(|e| e.dir && v.known(e.first) && !e.half) {
            named.insert(e.first, (e.lost.name, *c));
        }
    }
    if v.ex {
        heads.retain(|c, _| named.contains_key(c) || !begins.contains(&(c - 1)));
    }
    let starts: HashSet<u32> = heads.keys().copied().collect();
    let mut of: HashMap<u32, u32> = HashMap::new();
    for (c, bytes) in heads.iter_mut() {
        // it goes on in the next cluster as long as that holds entries as well
        for n in 0..(16 << 20) / v.cluster as u32 {
            let k = c + n;
            if stopped() || !v.known(k) || n > 0 && starts.contains(&k) {
                break;
            }
            let b = read(k);
            if n > 0 && !(if v.ex { begins.contains(&k) } else { entries_like(&b) }) {
                break;
            }
            of.insert(k, *c);
            bytes.extend(b);
        }
    }
    let way = |mut c: u32| {
        let mut names = vec![];
        for _ in 0..40 {
            let Some((name, parent)) = named.get(&c) else {
                names.push("…");
                break;
            };
            names.push(name.as_str());
            c = of.get(parent).copied().unwrap_or(*parent);
        }
        names.reverse();
        names.join("\\")
    };
    let (mut out, mut kept) = (vec![], 0);
    for (c, bytes) in &heads {
        let folder = way(*c);
        for mut e in v.entries(bytes).into_iter().filter(|e| !e.dir) {
            // exFAT says when a file lies in several pieces, and where the others are nobody knows any more
            let pieces = !e.whole;
            (e.whole, e.lost.folder) = (true, folder.clone());
            if place(&v, None, &mut kept, &mut e, false) {
                e.lost.cut |= pieces && e.lost.size > v.cluster;
                out.push(e.lost);
            }
        }
    }
    out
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
        next(&mut d, 0, 0xFFFF_FFF8);
        next(&mut d, 1, u32::MAX);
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
        let mut got = files(&v, false, &mut |_, _| true);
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
    fn folders_of_a_card_that_was_formatted() {
        let inside = [set("one.jpg", 40, 1000, true, false), set("Deeper", 25, 512, true, true)].concat();
        let mut d = exfat([set("alive.txt", 11, 10, true, false), set("Folder", 10, 512, true, true)].concat(), inside);
        let deeper = set("two.mp4", 50, 2000, false, false);
        d[2048 + 23 * 512..][..deeper.len()].copy_from_slice(&deeper);
        // the format: an empty table, an empty top folder
        d[1024..2048].fill(0);
        d[3072..4096].fill(0);
        d[3072] = 0x81;
        let grains: Vec<(u64, Option<u32>)> = (0..64).map(|c| 2048 + c * 512).filter_map(|at| Some((at as u64, old_folder(&d[at..at + 512])?))).collect();
        assert_eq!(grains.len(), 2);
        let got = old_files(&d, open(&d), &grains);
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.folder.as_str(), f.size, f.cut)).collect();
        // the top folder that named the first one is gone; the second film lay in pieces, and only the first is certain
        assert_eq!(see, [("one.jpg", "…", 1000, false), ("two.mp4", "…\\Deeper", 2000, true)]);
    }

    #[test]
    fn a_fat32_volume_whose_boot_sector_is_gone() {
        const C: usize = 4096;
        let entry = |name: &[u8; 11], kind: u8, first: u32, size: u32| {
            let mut e = [0u8; 32];
            e[..11].copy_from_slice(name);
            e[11] = kind;
            e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
            e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
            e[28..32].copy_from_slice(&size.to_le_bytes());
            e
        };
        let mut d = vec![0u8; 80 * C];
        let folder = |own: u32, above: u32, more: &[[u8; 32]]| [&[entry(b".          ", 0x10, own, 0), entry(b"..         ", 0x10, above, 0)][..], more].concat().concat();
        // cluster 2 lies at 5 * C
        for (c, b) in [(10u32, folder(10, 0, &[entry(b"PHOTO   JPG", 0x20, 30, 5000), entry(b"SUB        ", 0x10, 20, 0)])), (20, folder(20, 10, &[entry(b"NOTE    TXT", 0x20, 40, 7)]))] {
            d[(c as usize + 3) * C..][..b.len()].copy_from_slice(&b);
        }
        let starts: Vec<(u64, Option<u32>)> = (0..80).filter_map(|c| Some(((c * C) as u64, old_folder(&d[c * C..][..C])?))).collect();
        assert_eq!(starts, [(13 * C as u64, Some(10)), (23 * C as u64, Some(20))]);
        let got = old_files(&d, None, &starts);
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.folder.as_str(), f.body.clone())).collect();
        let at = |c: u64, n: u64| Body::Runs(vec![(Some((c + 3) * C as u64), n * C as u64)]);
        assert_eq!(see, [("PHOTO.JPG", "…", at(30, 2)), ("NOTE.TXT", "…\\SUB", at(40, 1))]);
    }

    #[test]
    fn a_boot_sector_made_from_the_tables() {
        let mut d = vec![0u8; 70_000 * 1024];
        // 32 sectors, two tables of 547, and behind them clusters of two sectors
        let (long, heap) = (547, 32 + 2 * 547);
        for t in [32, 32 + long] {
            d[t * 512..][..16].copy_from_slice(&[0xF8, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F]);
        }
        let entry = |name: &[u8; 11], first: u16| [&name[..], &[0x10], &[0; 14], &first.to_le_bytes(), &[0; 4]].concat();
        d[heap * 512..][..32].copy_from_slice(&entry(b"SUB        ", 3));
        d[(heap + 2) * 512..][..32].copy_from_slice(&entry(b".          ", 3));
        let b = boot_of_tables(&d).unwrap();
        assert_eq!((b[13], u16_at(&b, 14), u32_at(&b, 36)), (2, Some(32), Some(long as u32)));
        assert_eq!(crate::undel_parts::known(&d).map(|k| (k.fs, k.boot)), Some(("FAT32", Some(b))));
        // with one table only, nobody knows how long it was
        d[(32 + long) * 512] = 0;
        assert!(boot_of_tables(&d).is_none());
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
