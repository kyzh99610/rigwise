//! What NTFS still knows about deleted files (undelete.rs): their records in the file table (MFT) stay until
//! another file gets them, and those of a volume that was formatted lie about in the free space (`Collect`).
//! Layout: "NTFS documentation" of the Linux-NTFS project, Microsoft's NTFS_FILE_RECORD_HEADER and
//! ATTRIBUTE_RECORD_HEADER.

use std::collections::HashMap;

use crate::undelete::{filetime, read_most, u16_at, u32_at, u64_at, utf16, Body, Bits, Lost, Run, Source};

const DATA: u32 = 0x80;
const ROOT: u64 = 5;

pub struct Geometry {
    pub cluster: u64,
    record: u64,
    mft: u64,
    /// where the copy of the table's first records lies
    mirror: Option<u64>,
    /// the size of the volume
    room: u64,
}

pub fn geometry(src: &dyn Source) -> Option<Geometry> {
    let mut b = [0u8; 512];
    src.read(0, &mut b).ok()?;
    if &b[3..11] != b"NTFS    " {
        return None;
    }
    let sector = u16_at(&b, 11)? as u64;
    let per = match b[13] {
        n if n > 0x80 => 1u64.checked_shl(256 - n as u32)?,
        n => n as u64,
    };
    let cluster = sector.checked_mul(per)?;
    let record = match b[0x40] as i8 {
        n if n < 0 => 1u64.checked_shl(-(n as i32) as u32)?,
        n => n as u64 * cluster,
    };
    let sane = sector.is_power_of_two() && cluster.is_power_of_two() && (512..=2 << 20).contains(&cluster) && record.is_power_of_two() && (512..=65536).contains(&record);
    sane.then_some(Geometry { cluster, record, mft: u64_at(&b, 0x30)?.checked_mul(cluster)?, mirror: u64_at(&b, 0x38)?.checked_mul(cluster), room: src.size() })
}

/// Puts back the last two bytes of every 512, which NTFS swaps for a check number. False: a torn or foreign record.
fn fixup(r: &mut [u8]) -> bool {
    let (Some(at), Some(n)) = (u16_at(r, 4), u16_at(r, 6)) else { return false };
    let (at, n) = (at as usize, n as usize);
    if &r[..4] != b"FILE" || n != r.len() / 512 + 1 || at + n * 2 > 510 {
        return false;
    }
    for i in 1..n {
        let end = i * 512 - 2;
        if r[end..end + 2] != r[at..at + 2] {
            return false;
        }
        let (a, b) = (r[at + i * 2], r[at + i * 2 + 1]);
        r[end] = a;
        r[end + 1] = b;
    }
    true
}

/// More than any file on a PC has (1 PB). Sums of sizes and pieces up to this can't overflow.
const MOST: u64 = 1 << 50;

/// Where the content lies: pairs of length and distance from the piece before, both with as many bytes as the
/// first half bytes say. A piece without a place is a hole. `room`: how big the volume is.
fn runs(mut b: &[u8], cluster: u64, room: u64) -> Option<Vec<Run>> {
    let (mut out, mut lcn, mut real, mut all) = (vec![], 0i64, 0u64, 0u64);
    loop {
        let head = *b.first()?;
        if head == 0 {
            return Some(out);
        }
        let (n, m) = ((head & 15) as usize, (head >> 4) as usize);
        if n == 0 || n > 8 || m > 8 || b.len() < 1 + n + m {
            return None;
        }
        let len = (0..n).fold(0u64, |v, i| v | (b[1 + i] as u64) << (8 * i));
        let at = if m == 0 {
            None
        } else {
            let mut d = (0..m).fold(0i64, |v, i| v | (b[1 + n + i] as i64) << (8 * i));
            if m < 8 && b[n + m] & 0x80 != 0 {
                d |= -1i64 << (8 * m);
            }
            lcn = lcn.checked_add(d)?;
            Some(u64::try_from(lcn).ok()?.checked_mul(cluster)?)
        };
        let len = len.checked_mul(cluster).filter(|l| *l > 0)?;
        all = all.checked_add(len).filter(|a| *a <= MOST)?;
        if let Some(at) = at {
            // inside the volume, and all pieces of a file together no more than it holds
            real += len;
            if at.checked_add(len)? > room || real > room {
                return None;
            }
        }
        out.push((at, len));
        b = &b[1 + n + m..];
    }
}

/// One piece of a record: its type, whether it has a name of its own, its flags and all its bytes.
struct Attr<'a> {
    kind: u32,
    named: bool,
    flags: u16,
    b: &'a [u8],
}

impl<'a> Attr<'a> {
    fn resident(&self) -> Option<&'a [u8]> {
        if *self.b.get(8)? != 0 {
            return None;
        }
        let (len, at) = (u32_at(self.b, 16)? as usize, u16_at(self.b, 20)? as usize);
        self.b.get(at..at.checked_add(len)?)
    }

    /// (first cluster in the file, its pieces, size, how much of that was ever written)
    fn outside(&self, g: &Geometry) -> Option<(u64, Vec<Run>, u64, u64)> {
        if *self.b.get(8)? != 1 {
            return None;
        }
        let first = u64_at(self.b, 16)?;
        let pieces = runs(self.b.get(u16_at(self.b, 32)? as usize..)?, g.cluster, g.room)?;
        // only the first part of a list says how long the whole is
        let (size, written) = if first == 0 { (u64_at(self.b, 48)?, u64_at(self.b, 56)?) } else { (0, 0) };
        (size <= MOST && first <= MOST / g.cluster).then_some((first, pieces, size, written))
    }
}

fn attributes(r: &[u8]) -> Vec<Attr<'_>> {
    let mut out = vec![];
    let mut at = u16_at(r, 20).unwrap_or(0) as usize;
    while let (Some(kind), Some(len)) = (u32_at(r, at), u32_at(r, at + 4)) {
        let Some(b) = r.get(at..at + len as usize).filter(|b| kind != u32::MAX && b.len() >= 24) else { break };
        out.push(Attr { kind, named: b[9] != 0, flags: u16_at(b, 12).unwrap_or(0), b });
        at += len as usize;
    }
    out
}

struct Folder {
    parent: u64,
    seq: u16,
    alive: bool,
    name: String,
}

struct Name {
    parent: u64,
    text: String,
}

/// The long name of a record; a short one (8.3) only when there is no other.
fn name_of(all: &[Attr]) -> Option<Name> {
    let mut best: Option<(bool, Name)> = None;
    for c in all.iter().filter(|a| a.kind == 0x30).filter_map(|a| a.resident()) {
        let n = *c.get(64)? as usize;
        let short = *c.get(65)? == 2;
        let text = utf16(c.get(66..66 + n * 2)?);
        if best.as_ref().is_none_or(|b| b.0 && !short) {
            best = Some((short, Name { parent: u64_at(c, 0)?, text }));
        }
    }
    best.map(|b| b.1)
}

const NUMBER: u64 = 0xFFFF_FFFF_FFFF;

struct Table<'a> {
    src: &'a dyn Source,
    g: Geometry,
    pieces: Vec<Run>,
}

impl Table<'_> {
    fn place(&self, record: u64) -> Option<u64> {
        let mut off = record.checked_mul(self.g.record)?;
        for (at, len) in &self.pieces {
            if off < *len {
                return Some((*at)? + off);
            }
            off -= len;
        }
        None
    }

    fn read(&self, record: u64) -> Option<Vec<u8>> {
        let mut r = vec![0u8; self.g.record as usize];
        self.src.read(self.place(record)?, &mut r).ok()?;
        fixup(&mut r).then_some(r)
    }
}

/// Finds the file table. In a long used volume it lies in many pieces, and the list of them is itself spread
/// over several records.
fn table(src: &dyn Source, g: Geometry) -> Option<Table<'_>> {
    let mirror = g.mirror;
    let mut t = Table { src, pieces: vec![(Some(g.mft), 16 * g.record)], g };
    // a copy of the first four records lies elsewhere on the volume
    let first = t.read(0).or_else(|| {
        t.pieces = vec![(Some(mirror?), 4 * t.g.record)];
        t.read(0)
    })?;
    let all = attributes(&first);
    let mut parts = vec![all.iter().find(|a| a.kind == DATA && !a.named)?.outside(&t.g)?];
    t.pieces = parts[0].1.clone();
    if let Some(l) = all.iter().find(|a| a.kind == 0x20) {
        let list = match l.resident() {
            Some(b) => b.to_vec(),
            None => {
                let (_, pieces, size, _) = l.outside(&t.g)?;
                read_all(src, &pieces, size.min(1 << 20))?
            }
        };
        let (mut at, mut last) = (0, 0);
        while let (Some(kind), Some(len)) = (u32_at(&list, at), u16_at(&list, at + 4)) {
            if len < 26 {
                break;
            }
            let (start, r) = (u64_at(&list, at + 8)?, u64_at(&list, at + 16)? & NUMBER);
            if kind == DATA && start > last && r != 0 {
                last = start;
                let b = t.read(r)?;
                parts.push(attributes(&b).iter().filter(|a| a.kind == DATA && !a.named).filter_map(|a| a.outside(&t.g)).find(|p| p.0 == start)?);
                t.pieces.extend(parts[parts.len() - 1].1.iter().cloned());
                if parts.len() > 4096 {
                    return None;
                }
            }
            at += len as usize;
        }
    }
    Some(t)
}

fn read_all(src: &dyn Source, pieces: &[Run], size: u64) -> Option<Vec<u8>> {
    let mut out = vec![];
    for (at, len) in pieces {
        let mut b = vec![0u8; (*len).min(size - out.len() as u64) as usize];
        if let Some(at) = at {
            src.read(*at, &mut b).ok()?;
        }
        out.extend(b);
    }
    Some(out)
}

/// What the recycle bin wrote down beside a file ($I…): where it was, and when it was thrown away.
/// Version 1: a path of 260 characters; version 2 (Windows 10): its length first.
pub fn thrown_away(b: &[u8]) -> Option<(String, i64)> {
    let path = match u64_at(b, 0)? {
        1 => b.get(24..)?,
        2 => b.get(28..28 + (u32_at(b, 24)? as usize).checked_mul(2)?)?,
        _ => return None,
    };
    let path = utf16(path).split('\0').next()?.to_string();
    (path.get(1..3) == Some(":\\")).then_some((path, filetime(u64_at(b, 16)?)?))
}

/// The allocation bitmap, a file of its own (record 6).
pub fn bits(src: &dyn Source) -> Option<Bits> {
    let t = table(src, geometry(src)?)?;
    let r = t.read(6)?;
    let (_, pieces, size, _) = attributes(&r).iter().find(|a| a.kind == DATA && !a.named)?.outside(&t.g)?;
    if size > t.g.room / t.g.cluster / 8 + (1 << 20) {
        return None;
    }
    Some(Bits { bits: read_all(src, &pieces, size)?, base: 0, cluster: t.g.cluster })
}

/// Goes through records one after the other, and at the end gives the files with their folders.
pub struct Collect {
    g: Geometry,
    /// files that are still there as well: for a volume Windows doesn't open any more
    living: bool,
    /// records of a volume that was formatted: whatever was there then is gone now
    old: bool,
    folders: HashMap<u64, Folder>,
    bin: HashMap<(u64, String), (String, i64)>,
    files: Vec<(u64, Lost)>,
    // the content of a file in many pieces goes on in other records, which name the first one
    more: HashMap<u64, Vec<(u64, Vec<Run>)>>,
    long: Vec<(usize, u64)>,
    /// those OneDrive and the like look after
    cloud: Vec<usize>,
}

/// Compressed by NTFS: how many bytes are packed together, 0 = the file isn't.
fn unit_of(a: &Attr, g: &Geometry) -> u64 {
    let per = if a.flags & 1 != 0 { u16_at(a.b, 34).unwrap_or(0) } else { 0 };
    if (1..=8).contains(&per) { g.cluster << per } else { 0 }
}

impl Collect {
    fn new(g: Geometry, living: bool, old: bool) -> Self {
        Collect { g, living, old, folders: HashMap::new(), bin: HashMap::new(), files: vec![], more: HashMap::new(), long: vec![], cloud: vec![] }
    }

    /// For the records of a volume that is gone: they lie about in the free space, and each knows its number.
    pub fn after_a_format(cluster: u64, room: u64) -> Self {
        Collect::new(Geometry { cluster, record: 1024, mft: 0, mirror: None, room }, false, true)
    }

    /// A piece of free space: takes a record that lies there. True: it was one.
    pub fn old_record(&mut self, b: &[u8]) -> bool {
        if !b.starts_with(b"FILE") || b.len() < 1024 {
            return false;
        }
        let mut r = b[..1024].to_vec();
        // Windows writes a record's own number into it since XP; without it the folders can't be told
        if !fixup(&mut r) || u16_at(&r, 4).is_none_or(|n| n < 0x30) {
            return false;
        }
        let me = u32_at(&r, 44).unwrap_or(0) as u64;
        if me == 0 {
            self.learn(&r);
        }
        self.add(me, &r);
        true
    }

    /// The table's own record tells how large the clusters were.
    fn learn(&mut self, r: &[u8]) {
        let all = attributes(r);
        let Some(a) = all.iter().find(|a| a.kind == DATA && !a.named) else { return };
        let (Some(last), Some(room)) = (u64_at(a.b, 24), u64_at(a.b, 40)) else { return };
        let cluster = room / last.saturating_add(1).max(1);
        if cluster.is_power_of_two() && (512..=2 << 20).contains(&cluster) {
            self.g.cluster = cluster;
        }
    }

    fn add(&mut self, me: u64, r: &[u8]) {
        let (Some(seq), Some(flags), Some(base)) = (u16_at(r, 16), u16_at(r, 22), u64_at(r, 32)) else { return };
        let base = base & NUMBER;
        let there = flags & 1 != 0;
        let alive = there && !self.old;
        let all = attributes(r);
        if base != 0 {
            if !alive || self.living {
                self.more.entry(base).or_default().extend(all.iter().filter(|a| a.kind == DATA && !a.named).filter_map(|a| a.outside(&self.g)).map(|p| (p.0, p.1)));
            }
            return;
        }
        let Some(name) = name_of(&all) else { return };
        if flags & 2 != 0 {
            self.folders.insert(me, Folder { parent: name.parent, seq, alive: there, name: name.text });
            return;
        }
        // the file system's own files: the table, its log, the list of used places
        if me < 24 && name.text.starts_with('$') {
            return;
        }
        let data = all.iter().find(|a| a.kind == DATA && !a.named);
        if let Some(rest) = name.text.strip_prefix("$I")
            && let Some(x) = data.and_then(|d| d.resident()).and_then(thrown_away)
        {
            self.bin.insert((name.parent & NUMBER, rest.to_uppercase()), x);
            return;
        }
        // a reparse point: a file OneDrive looks after, which lies here like any other once it was downloaded, or
        // one whose content is packed in another stream, or a link
        let tag = all.iter().find(|a| a.kind == 0xC0).map(|a| a.resident().and_then(|b| u32_at(b, 0)).unwrap_or(0));
        let cloud = tag.is_some_and(|t| t & 0xFFFF_0FFF == 0x9000_001A); // IO_REPARSE_TAG_CLOUD, _1 to _F
        if alive && !self.living || tag.is_some() && !cloud {
            return;
        }
        let about = all.iter().find(|a| a.kind == 0x10).and_then(|a| a.resident());
        let when = about.and_then(|b| filetime(u64_at(b, 8)?));
        const NOT_HERE: u32 = 0x0040_1000; // FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, _OFFLINE
        let online = cloud && about.and_then(|b| u32_at(b, 32)).is_some_and(|a| a & NOT_HERE != 0);
        let mut lost = Lost { name: name.text, when, place: name.parent, alive, online, ..Default::default() };
        match data {
            Some(d) if d.flags & 0x4000 != 0 => lost.locked = true,
            Some(d) => {
                if let Some(b) = d.resident() {
                    (lost.size, lost.written, lost.body) = (b.len() as u64, b.len() as u64, Body::Inline(b.to_vec()));
                } else if let Some((0, pieces, size, written)) = d.outside(&self.g) {
                    (lost.size, lost.written, lost.body) = (size, written, Body::Runs(pieces));
                    lost.unit = unit_of(d, &self.g);
                } else {
                    return;
                }
            }
            None => {}
        }
        if all.iter().any(|a| a.kind == 0x20) {
            self.long.push((self.files.len(), me));
        } else if data.is_none() || lost.size == 0 && !lost.locked {
            return;
        }
        if cloud {
            self.cloud.push(self.files.len());
        }
        self.files.push((me, lost));
    }

    pub fn finish(self) -> Vec<Lost> {
        self.finish_with(&|_| true)
    }

    /// Only those `keep` wants: a whole Windows has a million files.
    fn finish_with(mut self, keep: &dyn Fn(&Lost) -> bool) -> Vec<Lost> {
        for (i, me) in std::mem::take(&mut self.long) {
            let mut parts = self.more.remove(&me).unwrap_or_default();
            parts.sort_by_key(|p| p.0);
            if let Body::Runs(have) = &mut self.files[i].1.body {
                for (start, pieces) in parts {
                    // a gap: a record in between belongs to another file by now
                    let known = have.iter().map(|p| p.1).sum::<u64>();
                    if known == start * self.g.cluster && known <= MOST {
                        have.extend(pieces);
                    }
                }
            }
        }
        for i in std::mem::take(&mut self.cloud) {
            // what was never downloaded is a hole
            let f = &mut self.files[i].1;
            f.online |= matches!(&f.body, Body::Runs(p) if p.iter().any(|p| p.0.is_none()));
        }
        let mut out = vec![];
        for (_, mut f) in self.files {
            let known: u64 = match &f.body {
                Body::Runs(p) => p.iter().map(|p| p.1).sum(),
                Body::Inline(b) => b.len() as u64,
            };
            if !f.locked && (f.size == 0 || known == 0) {
                continue;
            }
            f.cut = !f.locked && known < f.size;
            let place = std::mem::take(&mut f.place);
            resolve(&mut f, place, &self.folders, &self.bin);
            if keep(&f) {
                out.push(f);
            }
        }
        out
    }
}

/// Every deleted file whose record is still there, and with `living` those that aren't deleted too.
/// `step(done, all)` answers false to stop.
pub fn files(src: &dyn Source, living: bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Option<Vec<Lost>> {
    files_with(src, living, &|_| true, step)
}

pub fn files_with(src: &dyn Source, living: bool, keep: &dyn Fn(&Lost) -> bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Option<Vec<Lost>> {
    let t = table(src, geometry(src)?)?;
    let rec = t.g.record as usize;
    let mut found = Collect::new(t.g, living, false);
    let all: u64 = t.pieces.iter().map(|p| p.1).sum();
    let (mut done, mut number) = (0u64, 0u64);
    let mut buf = vec![0u8; 1 << 20];
    for (at, len) in &t.pieces {
        let mut off = 0;
        if at.is_none() {
            number += len / rec as u64; // a table has no holes, unless it is damaged
            continue;
        }
        while off < *len {
            let n = (*len - off).min(buf.len() as u64) as usize;
            let read = at.is_some_and(|a| read_most(src, a + off, &mut buf[..n], 4096) < n as u64);
            for r in buf[..n].chunks_exact_mut(rec) {
                number += 1;
                if read && fixup(r) {
                    found.add(number - 1, r);
                }
            }
            off += n as u64;
            done += n as u64;
            if !step(done, all) {
                return Some(vec![]);
            }
        }
    }
    Some(found.finish_with(keep))
}

/// The volume's name; None when its file table can't be read.
pub fn label(src: &dyn Source) -> Option<String> {
    let t = table(src, geometry(src)?)?;
    let Some(r) = t.read(3) else { return Some(String::new()) };
    Some(attributes(&r).iter().find(|a| a.kind == 0x60).and_then(|a| a.resident()).map(utf16).unwrap_or_default())
}

/// A volume whose boot sector and the copy are gone. `at`: where the first record of its file table lies on the
/// disk. The answer is how far behind the volume's start that is, how long the volume is at most, and a boot
/// sector that says so.
pub fn boot_of_table(src: &dyn Source, at: u64) -> Option<(u64, u64, [u8; 512])> {
    let mut head = [0u8; 1024];
    src.read(at, &mut head).ok()?;
    let size = u32_at(&head, 28).filter(|n| matches!(n, 1024 | 4096))? as usize;
    let record = |n: u64| {
        let mut r = vec![0u8; size];
        src.read(at + n * size as u64, &mut r).ok()?;
        fixup(&mut r).then_some(r)
    };
    let called = |r: &[u8]| name_of(&attributes(r)).map(|n| n.text);
    let first = record(0)?;
    // the copy of the first four records elsewhere on the volume has no top folder behind them
    if called(&first)? != "$MFT" || called(&record(ROOT)?)? != "." {
        return None;
    }
    let all = attributes(&first);
    let data = all.iter().find(|a| a.kind == DATA && !a.named)?;
    let cluster = u64_at(data.b, 40)? / u64_at(data.b, 24)?.checked_add(1)?;
    if !cluster.is_power_of_two() || !(512..=2 << 20).contains(&cluster) {
        return None;
    }
    // counted in clusters, wherever they may lead
    let place = runs(data.b.get(u16_at(data.b, 32)? as usize..)?, 1, 1 << 40)?.first()?.0?;
    let mut b = [0u8; 512];
    b[..11].copy_from_slice(b"\xEB\x52\x90NTFS    ");
    b[11..13].copy_from_slice(&512u16.to_le_bytes());
    let per = cluster / 512;
    b[13] = if per <= 128 { per as u8 } else { (256 - per.trailing_zeros()) as u8 };
    b[0x30..0x38].copy_from_slice(&place.to_le_bytes());
    b[0x38..0x40].copy_from_slice(&place.to_le_bytes());
    b[0x40] = (size.trailing_zeros() as u8).wrapping_neg();
    // one bit for each cluster
    let marks = record(6).and_then(|r| u64_at(attributes(&r).iter().find(|a| a.kind == DATA && !a.named)?.b, 48));
    let long = marks.and_then(|n| n.checked_mul(8)?.checked_mul(cluster)?.checked_add(4096)).filter(|n| *n > 1 << 15).unwrap_or(u64::MAX);
    Some((place.checked_mul(cluster)?, long, b))
}

/// Unpacks what NTFS compressed (LZNT1, [MS-XCA] 2.5): chunks of 4096 bytes, each with its length before it.
/// None: that is no packed data.
pub fn unpack(mut b: &[u8], most: usize) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = vec![];
    while out.len() < most {
        let head = match u16_at(b, 0) {
            Some(0) | None => break,
            Some(h) => h,
        };
        let len = (head & 0xFFF) as usize + 1;
        if head >> 12 & 7 != 3 {
            return None;
        }
        let chunk = b.get(2..2 + len)?;
        b = &b[2 + len..];
        let start = out.len();
        if head & 0x8000 == 0 {
            out.extend(chunk);
            continue;
        }
        let mut i = 0;
        while i < chunk.len() {
            let marks = chunk[i];
            i += 1;
            for bit in 0..8 {
                if i >= chunk.len() {
                    break;
                }
                if marks >> bit & 1 == 0 {
                    out.push(chunk[i]);
                    i += 1;
                    continue;
                }
                let pair = u16_at(chunk, i)? as usize;
                i += 2;
                // the further into the chunk, the more bits say how far back, and the fewer how much
                let have = out.len() - start;
                let back = (0..12).find(|n| 16usize << n >= have.max(1))? + 4;
                let (off, many) = ((pair >> (16 - back)) + 1, (pair & ((1 << (16 - back)) - 1)) + 3);
                if off > have || have + many > 4096 {
                    return None;
                }
                for _ in 0..many {
                    out.push(out[out.len() - off]);
                }
            }
        }
        // a chunk that isn't the last one always stands for 4096 bytes
        if out.len() - start < 4096 && u16_at(b, 0).is_some_and(|h| h != 0) && out.len() < most {
            out.resize(start + 4096, 0);
        }
    }
    out.truncate(most);
    Some(out)
}

/// Fills in the folder. A deleted folder's record counts one up when it goes, so a file in it still names the
/// number before.
fn resolve(f: &mut Lost, mut parent: u64, folders: &HashMap<u64, Folder>, bin: &HashMap<(u64, String), (String, i64)>) {
    let mut way: Vec<String> = vec![];
    let mut name = f.name.clone();
    for _ in 0..128 {
        let (n, seq) = (parent & NUMBER, (parent >> 48) as u16);
        if let Some((path, when)) = name.strip_prefix("$R").and_then(|r| bin.get(&(n, r.to_uppercase()))) {
            // it went through the recycle bin: the name and the place it had before
            let (folder, own) = path.rsplit_once('\\').unwrap_or(("", path));
            let folder = folder.get(3..).unwrap_or("").to_string();
            if way.is_empty() {
                f.name = own.to_string();
                f.folder = folder;
            } else {
                way.pop();
                way.push(own.to_string());
                if !folder.is_empty() {
                    way.push(folder);
                }
                way.reverse();
                f.folder = way.join("\\");
            }
            (f.binned, f.when) = (true, Some(*when));
            return;
        }
        if n == ROOT {
            break;
        }
        let Some(d) = folders.get(&n).filter(|d| d.seq == seq || !d.alive && d.seq == seq.wrapping_add(1)) else {
            way.push("…".into());
            break;
        };
        way.push(d.name.clone());
        name = d.name.clone();
        parent = d.parent;
    }
    way.reverse();
    // Windows deletes a file that another program has open by moving it there, under a number: antivirus programs
    // and the search index hold files open all the time
    if way.len() >= 2 && way[0] == "$Extend" && way[1] == "$Deleted" {
        f.leaving = true;
        if way.len() == 2 {
            (f.held, f.nameless) = (true, true);
            way.clear();
        } else {
            way.splice(..3, ["…".to_string()]); // its folder went that way
        }
    }
    f.folder = way.join("\\");
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const C: usize = 1024;

    fn record(flags: u16, seq: u16, base: u64, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 0x38];
        r[..4].copy_from_slice(b"FILE");
        (r[4], r[6], r[0x30]) = (0x30, 3, 7); // the check number is 7, the bytes it stands for are 0
        r[28..32].copy_from_slice(&1024u32.to_le_bytes());
        r[16..18].copy_from_slice(&seq.to_le_bytes());
        r[20] = 0x38;
        r[22..24].copy_from_slice(&flags.to_le_bytes());
        r[32..40].copy_from_slice(&base.to_le_bytes());
        attrs.iter().for_each(|a| r.extend(a));
        r.extend([0xFF; 4]);
        r.resize(1024, 0);
        (r[510], r[1022]) = (7, 7);
        r
    }

    fn attr(kind: u32, outside: bool, head: &[u8], body: &[u8]) -> Vec<u8> {
        let len = (16 + head.len() + body.len()).next_multiple_of(8);
        let mut a = [&kind.to_le_bytes()[..], &(len as u32).to_le_bytes(), &[outside as u8, 0, 0, 0, 0, 0, 0, 0], head, body].concat();
        a.resize(len, 0);
        a
    }

    fn inside(kind: u32, body: &[u8]) -> Vec<u8> {
        attr(kind, false, &[&(body.len() as u32).to_le_bytes()[..], &[24, 0, 0, 0]].concat(), body)
    }

    /// `first`: the number of its first cluster within the file
    fn outside(first: u64, size: u64, runs: &[u8]) -> Vec<u8> {
        let room = size.next_multiple_of(C as u64);
        let head = [first, (first + room / C as u64).saturating_sub(1), 64, room, size, size].map(|n: u64| n.to_le_bytes()).concat();
        attr(DATA, true, &head, runs)
    }

    fn called(name: &str, parent: u64, seq: u64) -> Vec<u8> {
        let wide: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let mut b = vec![0u8; 66];
        b[..8].copy_from_slice(&(parent | seq << 48).to_le_bytes());
        (b[64], b[65]) = ((wide.len() / 2) as u8, 1);
        inside(0x30, &[b, wide].concat())
    }

    /// 64 clusters of 1024 bytes: the table in two pieces (4 to 19, 24 to 27), the bitmap in cluster 30.
    pub fn volume() -> Vec<u8> {
        let mut d = vec![0u8; 64 * C];
        d[..13].copy_from_slice(b"\xEB\x52\x90NTFS    \0\x02");
        (d[13], d[0x30], d[0x40]) = (2, 4, (-10i8) as u8);
        let mut put = |n: usize, mut r: Vec<u8>| {
            r[44] = n as u8;
            let at = if n < 16 { 4 + n } else { 24 + n - 16 };
            d[at * C..][..C].copy_from_slice(&r);
        };
        put(0, record(1, 1, 0, &[called("$MFT", 5, 5), outside(0, 20 * 1024, &[0x11, 16, 4, 0x11, 4, 20, 0])]));
        put(5, record(3, 5, 0, &[called(".", 5, 5)]));
        put(6, record(1, 6, 0, &[called("$Bitmap", 5, 5), outside(0, 8, &[0x11, 1, 30, 0])]));
        put(8, record(0, 2, 0, &[called("sea.jpg", 11, 3), outside(0, 2500, &[0x11, 2, 40, 0x11, 1, 4, 0])]));
        put(9, record(0, 2, 0, &[called("NOTE.TXT", 5, 5), inside(DATA, b"small")]));
        put(10, record(1, 1, 0, &[called("alive.txt", 5, 5), inside(DATA, b"alive")]));
        put(11, record(2, 4, 0, &[called("Trip", 5, 5)]));
        // a file in so many pieces that the list of them goes on in the second part of the table
        put(12, record(0, 2, 0, &[inside(0x20, &[0; 32]), called("long.bin", 5, 5), outside(0, 3000, &[0x11, 2, 48, 0])]));
        put(17, record(0, 2, 12, &[outside(2, 0, &[0x11, 1, 52, 0])]));
        // two that were open when they were deleted
        put(13, record(3, 1, 0, &[called("$Extend", 5, 5)]));
        put(14, record(3, 1, 0, &[called("$Deleted", 13, 1)]));
        put(18, record(0, 2, 0, &[called("00120000000000122B2F9C1A", 14, 1), inside(DATA, b"a note")]));
        put(19, record(0, 2, 0, &[called("00130000000000132B2F9C1B", 14, 1), outside(0, 900, &[0x11, 1, 56, 0])]));
        for c in (0..20).chain(24..28).chain([30]) {
            d[30 * C + c / 8] |= 1 << (c % 8);
        }
        for (c, b) in [(40, &[0xFF, 0xD8, 0xFF, 0xE0][..]), (41, b"x"), (44, b"y"), (48, b"long"), (52, b"end"), (56, b"\x89PNG\r\n\x1a\n")] {
            d[c * C..][..b.len()].copy_from_slice(b);
        }
        d
    }

    #[test]
    fn a_whole_volume() {
        let d = volume();
        let got = files(&d, false, &mut |_, _| true).unwrap();
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.folder.as_str(), f.size, f.cut, f.body.clone())).collect();
        let at = |c: usize, n: usize| (Some((c * C) as u64), (n * C) as u64);
        assert_eq!(
            see,
            [
                ("sea.jpg", "Trip", 2500, false, Body::Runs(vec![at(40, 2), at(44, 1)])),
                ("NOTE.TXT", "", 5, false, Body::Inline(b"small".to_vec())),
                ("long.bin", "", 3000, false, Body::Runs(vec![at(48, 2), at(52, 1)])),
                ("00120000000000122B2F9C1A", "", 6, false, Body::Inline(b"a note".to_vec())),
                ("00130000000000132B2F9C1B", "", 900, false, Body::Runs(vec![at(56, 1)])),
            ]
        );
        // one of them still open: not a file the PC still has
        let mut open = volume();
        let r = open.windows(4).enumerate().filter(|(i, w)| i % C == 0 && *w == b"FILE").map(|(i, _)| i).last().unwrap();
        open[r + 22] |= 1;
        let all = files_with(&open, true, &|f| f.alive, &mut |_, _| true).unwrap();
        assert_eq!(all.iter().map(|f| (f.name.as_str(), f.leaving)).collect::<Vec<_>>(), [("alive.txt", false), ("00130000000000132B2F9C1B", true)]);
        let used = bits(&d).unwrap();
        assert_eq!([19, 20, 27, 30, 40].map(|c| used.free((c * C) as u64)), [false, true, false, false, true]);
    }

    #[test]
    fn records_of_a_volume_that_was_formatted() {
        let d = volume();
        let mut c = Collect::after_a_format(4096, d.len() as u64);
        // the first record tells the size of the clusters, whatever was taken before
        let n = d.chunks_exact(C).filter(|r| c.old_record(r)).count();
        let got = c.finish();
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.folder.as_str(), f.size)).collect();
        assert_eq!(n, 13);
        assert_eq!(see.iter().filter(|f| ["sea.jpg", "alive.txt", "NOTE.TXT"].contains(&f.0)).collect::<Vec<_>>(), [&("sea.jpg", "Trip", 2500), &("NOTE.TXT", "", 5), &("alive.txt", "", 5)]);
        assert!(got.iter().all(|f| !f.alive));
    }

    #[test]
    fn packed_content() {
        // "abcdefgh" and then 24 more bytes from 8 back, as Windows writes it: a chunk with one pair
        let chunk = [&[0u8][..], b"abcdefgh", &[1], &((7u16) << 12 | 21).to_le_bytes()].concat();
        let b = [&(0xB000u16 | (chunk.len() as u16 - 1)).to_le_bytes()[..], &chunk, &[0, 0]].concat();
        assert_eq!(unpack(&b, 4096).unwrap(), b"abcdefgh".repeat(4));
        assert_eq!(unpack(&b, 20).unwrap(), &b"abcdefgh".repeat(4)[..20]);
        // a chunk that is stored as it is
        let b = [&(0x3000u16 | 4095).to_le_bytes()[..], &[7; 4096], &[0, 0]].concat();
        assert_eq!(unpack(&b, 65536), Some(vec![7; 4096]));
        assert_eq!(unpack(&[1, 0xB0, 1, 0, 0], 4096), None, "leads to before the start");
        assert_eq!(unpack(&[9, 9, 9], 4096), None);
    }

    #[test]
    fn pieces_of_a_file() {
        // 0x18 clusters at 0x5634, then 0x10 clusters 0x20 before that, then a hole of 8
        let b = [0x21, 0x18, 0x34, 0x56, 0x11, 0x10, 0xE0, 0x01, 0x08, 0x00];
        assert_eq!(runs(&b, 1, 1 << 20), Some(vec![(Some(0x5634), 0x18), (Some(0x5614), 0x10), (None, 8)]));
        assert_eq!(runs(&b[..4], 1, 1 << 20), None, "cut off");
        assert_eq!(runs(&[0x11, 1, 0xFF, 0], 1, 1 << 20), None, "before the start of the volume");
        assert_eq!(runs(&[0], 4096, 1 << 20), Some(vec![]));
        assert_eq!(runs(&[0x11, 2, 9, 0], 1, 10), None, "beyond the end of the volume");
        assert_eq!(runs(&[0x11, 6, 1, 0x11, 6, 0, 0], 1, 10), None, "more than the volume holds");
    }

    #[test]
    fn a_torn_record_is_left_out() {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        (r[4], r[6]) = (0x30, 3);
        r[0x30..0x36].copy_from_slice(&[7, 0, 1, 2, 3, 4]);
        for end in [510, 1022] {
            r[end..end + 2].copy_from_slice(&[7, 0]);
        }
        let mut torn = r.clone();
        torn[1022] = 6;
        assert!(fixup(&mut r) && r[510..512] == [1, 2] && r[1022..] == [3, 4]);
        assert!(!fixup(&mut torn));
        assert!(!fixup(&mut vec![0u8; 1024]));
    }

    #[test]
    fn the_recycle_bin_remembers_the_place() {
        let path = r"D:\Old photos\sea.jpg";
        let wide: Vec<u8> = format!("{path}\0").encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let when = 134_116_128_000_000_000u64; // 2025-12-31 00:00 UTC
        let head = |v: u64| [v.to_le_bytes(), 77u64.to_le_bytes(), when.to_le_bytes()].concat();
        let new = [head(2), (wide.len() as u32 / 2).to_le_bytes().to_vec(), wide.clone()].concat();
        let old = [head(1), wide, vec![0; 300]].concat();
        for b in [&new, &old] {
            assert_eq!(thrown_away(b), Some((path.to_string(), filetime(when).unwrap())));
        }
        assert_eq!(thrown_away(&new[..30]), None);
        assert_eq!(thrown_away(b"a file that only has such a name"), None);
    }

    #[test]
    fn folders_of_deleted_files() {
        let at = |n: u64, seq: u64| n | seq << 48;
        let folder = |parent, seq, alive, name: &str| Folder { parent, seq, alive, name: name.into() };
        let folders = HashMap::from([
            (40, folder(at(5, 5), 3, true, "Photos")),
            (41, folder(at(40, 3), 8, false, "2024")),          // deleted: files in it say 7
            (42, folder(at(5, 5), 9, true, "somebody else's")), // its record was used again
            (43, folder(at(5, 5), 1, true, "$Recycle.Bin")),
            (44, folder(at(43, 1), 1, true, "S-1-5-21")),
            (45, folder(at(44, 1), 2, false, "$RABCDEF")),
            (46, folder(at(45, 1), 2, false, "sub")),
        ]);
        let bin = HashMap::from([((44u64, "ABCDEF".to_string()), (r"C:\Trips\Rome".to_string(), 5i64)), ((44, "000001.TXT".into()), (r"C:\note.txt".into(), 6))]);
        let see = |name: &str, parent| {
            let mut f = Lost { name: name.into(), ..Default::default() };
            resolve(&mut f, parent, &folders, &bin);
            (f.folder, f.name, f.binned)
        };
        let is = |a: &str, b: &str, c| (a.to_string(), b.to_string(), c);
        assert_eq!(see("a.jpg", at(41, 7)), is(r"Photos\2024", "a.jpg", false));
        assert_eq!(see("a.jpg", at(42, 4)), is("…", "a.jpg", false));
        assert_eq!(see("a.jpg", at(5, 5)), is("", "a.jpg", false));
        assert_eq!(see("$R000001.txt", at(44, 1)), is("", "note.txt", true));
        assert_eq!(see("$R999999.txt", at(44, 1)), is(r"$Recycle.Bin\S-1-5-21", "$R999999.txt", false));
        assert_eq!(see("b.jpg", at(46, 1)), is(r"Trips\Rome\sub", "b.jpg", true));
    }
}
