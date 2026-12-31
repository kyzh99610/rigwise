//! Files found by what is in them (undelete.rs), when nothing remembers their names any more: a card that was
//! formatted, or folders that are gone. Only kinds whose start is unmistakable and whose length the file itself
//! tells; each is taken to lie in one piece, as on a card that a camera filled.

use std::collections::HashSet;

use crate::undel_kinds;
use crate::undelete::{read_most, stopped, u16_at, u32_at, Bits, Body, Lost, Source};

const BLOCK: usize = 4 << 20;
/// longer than any single photo; a video or an archive may be as long as the free space after it
pub const PHOTO: u64 = 256 << 20;

/// Reads on from a place, byte by byte or in pieces.
pub struct Reader<'a> {
    src: &'a dyn Source,
    start: u64,
    /// from `start`
    pub pos: u64,
    pub end: u64,
    buf: Vec<u8>,
    buf_at: u64,
}

impl<'a> Reader<'a> {
    pub fn new(src: &'a dyn Source, start: u64, most: u64) -> Self {
        Reader { src, start, pos: 0, end: most, buf: vec![], buf_at: 0 }
    }

    fn fill(&mut self) -> Option<&[u8]> {
        if self.pos >= self.end {
            return None;
        }
        let have = self.buf_at..self.buf_at + self.buf.len() as u64;
        if !have.contains(&self.pos) {
            let at = self.pos & !0xFFFF;
            self.buf.resize((1u64 << 18).min(self.end - at) as usize, 0);
            self.buf_at = at;
            if stopped() || self.src.read(self.start + at, &mut self.buf).is_err() {
                self.buf.clear();
                return None;
            }
        }
        Some(&self.buf[(self.pos - self.buf_at) as usize..])
    }

    pub fn byte(&mut self) -> Option<u8> {
        let b = *self.fill()?.first()?;
        self.pos += 1;
        Some(b)
    }

    pub fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut out = [0; N];
        for b in &mut out {
            *b = self.byte()?;
        }
        Some(out)
    }

    pub fn skip(&mut self, n: u64) -> Option<()> {
        self.pos = self.pos.checked_add(n)?;
        (self.pos <= self.end).then_some(())
    }

    /// Goes behind the next place where `what` stands.
    fn find(&mut self, what: &[u8]) -> Option<()> {
        loop {
            let b = self.fill()?;
            match b.iter().position(|c| *c == what[0]) {
                Some(n) => self.pos += n as u64,
                None => {
                    self.pos += b.len() as u64;
                    continue;
                }
            }
            let at = self.pos;
            if what.iter().all(|c| self.byte() == Some(*c)) {
                return Some(());
            }
            self.pos = at + 1;
        }
    }

    /// Less at the end, but never nothing.
    pub fn some(&self, at: u64, len: u64) -> Option<Vec<u8>> {
        let mut b = vec![0u8; len.min(self.end.checked_sub(at)?) as usize];
        self.src.read(self.start + at, &mut b).ok()?;
        Some(b)
    }

    /// The next few bytes, without going on; all of what is asked for, except at the end.
    pub fn near(&mut self, n: usize) -> Vec<u8> {
        let at = self.pos;
        let b = (0..n).map_while(|_| self.byte()).collect();
        self.pos = at;
        b
    }
}

/// How long, which ending, and when it was taken, if it says so.
pub type Told = (u64, &'static str, Option<i64>);

fn jpeg(r: &mut Reader) -> Option<Told> {
    r.end = r.end.min(PHOTO);
    r.skip(2)?;
    let (mut when, mut frame, mut scan) = (None, false, false);
    let mut m = None;
    loop {
        let kind = match m.take() {
            Some(m) => m,
            None => {
                if r.byte()? != 0xFF {
                    return None;
                }
                let mut m = r.byte()?;
                while m == 0xFF {
                    m = r.byte()?;
                }
                m
            }
        };
        match kind {
            0xD9 => return (frame && scan).then_some((r.pos, "jpg", when)),
            0x01 | 0xD0..=0xD7 => continue,
            0xC0..=0xCF | 0xDA..=0xDF | 0xE0..=0xEF | 0xFE => {}
            _ => return None,
        }
        let at = r.pos;
        let len = u16::from_be_bytes(r.take()?) as u64;
        if len < 2 {
            return None;
        }
        frame |= matches!(kind, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if kind == 0xE1 && when.is_none() {
            when = photo_time(&r.some(at, len)?);
        }
        r.pos = at;
        r.skip(len)?;
        if kind == 0xDA {
            scan = true;
            loop {
                if r.byte()? != 0xFF {
                    continue;
                }
                let mut n = r.byte()?;
                while n == 0xFF {
                    n = r.byte()?;
                }
                if n != 0 && !(0xD0..=0xD7).contains(&n) {
                    m = Some(n);
                    break;
                }
            }
        }
    }
}

/// "2024:06:01 12:30:00", the way cameras write it into a photo.
pub fn photo_time(b: &[u8]) -> Option<i64> {
    let digits = |s: &[u8]| std::str::from_utf8(s).ok()?.parse::<u32>().ok();
    b.windows(20).filter(|w| w[19] == 0 && [w[4], w[7], w[13], w[16]] == *b"::::" && w[10] == b' ').find_map(|w| {
        let d = chrono::NaiveDate::from_ymd_opt(digits(&w[..4])? as i32, digits(&w[5..7])?, digits(&w[8..10])?)?;
        Some(d.and_hms_opt(digits(&w[11..13])?, digits(&w[14..16])?, digits(&w[17..19])?)?.and_utc().timestamp())
    })
}

fn png(r: &mut Reader) -> Option<Told> {
    r.end = r.end.min(PHOTO);
    r.skip(8)?;
    loop {
        let len = u32::from_be_bytes(r.take()?) as u64;
        let kind: [u8; 4] = r.take()?;
        if !kind.iter().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        r.skip(len + 4)?;
        if &kind == b"IEND" {
            return Some((r.pos, "png", None));
        }
    }
}

fn riff(r: &mut Reader) -> Option<Told> {
    let b: [u8; 12] = r.take()?;
    let ext = match &b[8..] {
        b"WAVE" => "wav",
        b"AVI " => "avi",
        b"WEBP" => "webp",
        _ => return None,
    };
    let len = |b: &[u8; 12]| (u32_at(b, 4).unwrap_or(0) as u64).next_multiple_of(2) + 8;
    let mut size = len(&b);
    if size <= 44 {
        return None; // a recording that was never finished
    }
    // a long AVI goes on in more parts
    while ext == "avi" {
        r.pos = size;
        match r.take::<12>() {
            Some(n) if &n[..4] == b"RIFF" && &n[8..] == b"AVIX" => size += len(&n),
            _ => break,
        }
    }
    (size <= r.end).then_some((size, ext, None))
}

/// MP4, MOV, HEIC and Canon's CR3 are all boxes one after the other, each with its length.
fn boxes(r: &mut Reader) -> Option<Told> {
    const KNOWN: [&[u8; 4]; 15] = [b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"udta", b"uuid", b"meta", b"moof", b"mfra", b"sidx", b"styp", b"pdin", b"idat"];
    let brand = r.some(8, 4)?;
    let (mut index, mut data, mut when) = (false, false, None);
    let mut size = 0;
    while let Some(b) = r.take::<8>() {
        let kind = &b[4..];
        if !KNOWN.iter().any(|k| k[..] == *kind) {
            break;
        }
        let mut len = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
        if len == 1 {
            len = u64::from_be_bytes(r.take()?);
        }
        if len < 8 {
            return None; // 0: "up to the end of the file", which nobody knows
        }
        if kind == b"moov" {
            when = r.some(size + 8, 28).and_then(|b| movie_time(&b));
        }
        index |= kind == b"moov" || kind == b"meta";
        data |= kind == b"mdat";
        size = size.checked_add(len).filter(|s| *s <= r.end)?;
        r.pos = size;
    }
    let ext = match &brand[..] {
        b"heic" | b"heix" | b"mif1" | b"msf1" | b"hevc" => "heic",
        b"avif" => "avif",
        b"crx " => "cr3",
        b"qt  " => "mov",
        b"M4A " => "m4a",
        _ => "mp4",
    };
    (index && data).then_some((size, ext, when))
}

/// Seconds since 1904, first thing in the index of a film.
fn movie_time(b: &[u8]) -> Option<i64> {
    let secs = match (b.get(4..8)?, b.get(8)?) {
        (b"mvhd", 0) => u32::from_be_bytes(b.get(12..16)?.try_into().ok()?) as i64,
        (b"mvhd", 1) => i64::from_be_bytes(b.get(12..20)?.try_into().ok()?),
        _ => return None,
    };
    // many cameras leave it empty
    secs.checked_sub(2_082_844_800).filter(|s| *s > 0)
}

fn pdf(r: &mut Reader) -> Option<Told> {
    let head = r.some(0, 1024)?;
    let number = |b: &[u8]| {
        let n: String = b.iter().skip_while(|c| c.is_ascii_whitespace()).take_while(|c| c.is_ascii_digit()).map(|c| *c as char).collect();
        n.parse::<u64>().ok()
    };
    let after = |b: &[u8], what: &[u8]| b.windows(what.len()).rposition(|w| w == what).map(|i| i + what.len());
    // made for reading from the web: it says how long it is
    if after(&head, b"/Linearized").is_some()
        && let Some(n) = after(&head, b"/L ").and_then(|i| number(&head[i..]))
        && (1024..=r.end).contains(&n)
        && after(&r.some(n - 32, 32)?, b"%%EOF").is_some()
    {
        return Some((n, "pdf", None));
    }
    let mut last = None;
    loop {
        if r.find(b"%%EOF").is_none() {
            return last;
        }
        let end = r.pos;
        let tail = r.some(end.saturating_sub(64), 64.min(end))?;
        let table = after(&tail, b"startxref").and_then(|i| number(&tail[i..])).filter(|n| *n < end)?;
        let at = r.some(table, 8)?;
        if !at.starts_with(b"xref") && !at.first()?.is_ascii_digit() {
            return last; // the end of another file
        }
        // a changed document has more parts, each with an end of its own
        let next = r.some(end, 16).unwrap_or_default();
        let blank = next.iter().take_while(|c| matches!(c, b'\r' | b'\n')).count();
        last = Some((end + blank.min(2) as u64, "pdf", None));
        if !next.get(blank).is_some_and(|c| c.is_ascii_digit()) {
            return last;
        }
    }
}

fn zip(r: &mut Reader) -> Option<Told> {
    loop {
        r.find(b"PK\x05\x06")?;
        let end = r.pos - 4;
        let b = r.some(end, 22)?;
        let (size, at) = (u32_at(&b, 12)? as u64, u32_at(&b, 16)? as u64);
        // the list of contents ends right here, or it is the end of an archive inside this one
        if size == 0 || at + size != end {
            continue;
        }
        let list = r.some(at, size.min(1 << 20))?;
        let has = |what: &[u8]| list.windows(what.len()).any(|w| w == what);
        let first = r.some(30, 60)?;
        let ext = if has(b"word/document") {
            "docx"
        } else if has(b"xl/workbook") {
            "xlsx"
        } else if has(b"ppt/presentation") {
            "pptx"
        } else if first.starts_with(b"mimetypeapplication/epub+zip") {
            "epub"
        } else {
            "zip"
        };
        return Some((end + 22 + u16_at(&b, 20)? as u64, ext, None)).filter(|t| t.0 <= r.end);
    }
}

fn kind(b: &[u8]) -> Option<undel_kinds::Measure> {
    Some(match b {
        [0xFF, 0xD8, 0xFF, 0xC0..=0xFE, ..] => jpeg,
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => png,
        [b'R', b'I', b'F', b'F', ..] => riff,
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => boxes,
        [b'%', b'P', b'D', b'F', b'-', ..] => pdf,
        [b'P', b'K', 3, 4, ..] => zip,
        _ => return undel_kinds::kind(b),
    })
}

/// How long the file is that starts at `at`, and what kind; None: there is none, or it isn't whole.
fn measure(src: &dyn Source, at: u64, head: &[u8], most: u64) -> Option<Told> {
    kind(head)?(&mut Reader::new(src, at, most))
}

/// The ending that fits a file's content.
pub fn ending(src: &dyn Source, at: u64, len: u64) -> Option<String> {
    let mut b = vec![0u8; len.min(16) as usize];
    src.read(at, &mut b).ok()?;
    b.resize(16, 0);
    if let Some(t) = measure(src, at, &b, len) {
        return Some(t.1.into());
    }
    // it goes on somewhere else, so only its beginning can tell
    let kind = match &b[..] {
        [0xFF, 0xD8, 0xFF, ..] => "jpg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "wav",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', ..] => "avi",
        [_, _, _, _, b'f', b't', b'y', b'p', b'q', b't', ..] => "mov",
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', ..] => "heic",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "mp4",
        [b'%', b'P', b'D', b'F', ..] => "pdf",
        [b'P', b'K', 3, 4, ..] => "zip",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'I', b'D', b'3', ..] => "mp3",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [0x1A, 0x45, 0xDF, 0xA3, ..] => "mkv",
        [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, ..] => "wmv",
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => "7z",
        [b'R', b'a', b'r', b'!', 0x1A, 7, ..] => "rar",
        [b'8', b'B', b'P', b'S', ..] => "psd",
        [b'!', b'B', b'D', b'N', ..] => "pst",
        _ => return None,
    };
    Some(kind.into())
}

/// Goes through all space no living file uses. `known`: where files begin that were found by name. `other` sees
/// every 4 KB on the way, and says whether it is a piece of an old file system.
pub fn find(src: &dyn Source, used: &Bits, known: &HashSet<u64>, other: &mut dyn FnMut(u64, &[u8]) -> bool, step: &mut dyn FnMut(u64, u64) -> bool) -> Vec<Lost> {
    let mut out: Vec<Lost> = vec![];
    // a card may have had smaller clusters before it was formatted
    let grain = used.cluster.min(4096);
    let spans = used.spans();
    let all: u64 = spans.iter().map(|s| s.1).sum();
    let (mut done, mut dead, mut buf) = (0, 0, vec![0u8; BLOCK]);
    for (start, len) in spans {
        let mut off = 0;
        while off < len {
            let n = (len - off).min(BLOCK as u64);
            let block = &mut buf[..n as usize];
            // the end of the file that was found last
            let mut next = 0;
            // around bad places, unless nothing at all can be read any more
            let lost = read_most(src, start + off, block, if dead < 4 { 64 << 10 } else { BLOCK });
            dead = if lost == n { dead + 1 } else { 0 };
            if dead == 256 {
                src.missed(all - done - n);
                return out;
            }
            if lost < n {
                let mut at = 0;
                while at + 16 <= n {
                    let head = &block[at as usize..][..16];
                    let place = start + off + at;
                    if other(place, &block[at as usize..(at + grain).min(n) as usize]) {
                        at += grain;
                        continue;
                    }
                    if !known.contains(&place)
                        && let Some((size, ext, when)) = measure(src, place, head, len - off - at)
                    {
                        let whole = size.next_multiple_of(used.cluster).min(len - off - at);
                        out.push(Lost { name: format!("{:06}.{ext}", out.len() + 1), size, written: size, when, nameless: true, body: Body::Runs(vec![(Some(place), whole)]), ..Default::default() });
                        next = at + size.next_multiple_of(grain);
                        at = next;
                        continue;
                    }
                    at += grain;
                }
            }
            let go = next.max(n).min(len - off);
            off += go;
            done += go;
            if !step(done, all) {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn photo(body: usize) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 60];
        b.extend(b"Exif\0\0");
        b.extend(b"2024:06:01 12:30:00\0");
        b.extend([0xFF, 0xD8, 0xFF, 0xD9]); // the small picture inside has an end of its own
        b.resize(6 + 58, 0);
        b.extend([0xFF, 0xC0, 0, 4, 1, 1, 0xFF, 0xDA, 0, 3, 0]);
        b.extend((0..body).flat_map(|i| if i % 50 == 0 { vec![0xFF, 0] } else { vec![(i % 200) as u8] }));
        b.extend([0xFF, 0xD0, 7, 0xFF, 0xD9]);
        b
    }

    fn sized(b: &[u8]) -> Option<(u64, &'static str)> {
        let mut long = b.to_vec();
        long.resize(b.len() + 5000, 0x55);
        measure(&long, 0, &long[..16], long.len() as u64).map(|t| (t.0, t.1))
    }

    fn film(brand: &[u8; 4]) -> Vec<u8> {
        let one = |kind: &[u8; 4], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat();
        let time = 3_800_000_000u32.to_be_bytes();
        [one(b"ftyp", &[&brand[..], &[0; 8]].concat()), one(b"mdat", &[9; 3000]), one(b"moov", &one(b"mvhd", &[&[0; 4][..], &time, &[0; 90]].concat()))].concat()
    }

    fn pdf(body: &str, x: usize) -> String {
        format!("{body}startxref\n{x}\n%%EOF\n")
    }

    fn docx() -> Vec<u8> {
        let local = [&b"PK\x03\x04"[..], &[0; 26], b"word/document.xml", &[7; 500]].concat();
        let list = [&b"PK\x01\x02"[..], &[0; 42], b"word/document.xml"].concat();
        [&local[..], &list, b"PK\x05\x06", &[0; 8], &(list.len() as u32).to_le_bytes(), &(local.len() as u32).to_le_bytes(), &[0, 0]].concat()
    }

    fn png() -> Vec<u8> {
        let chunk = |k: &[u8], n: u32| [&n.to_be_bytes()[..], k, &vec![1; n as usize + 4]].concat();
        [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", 13), &chunk(b"IDAT", 2000), &chunk(b"IEND", 0)].concat()
    }

    /// One file of every kind, a few hundred to a few thousand bytes each.
    pub fn samples() -> Vec<Vec<u8>> {
        let wav = [&b"RIFF"[..], &1000u32.to_le_bytes(), b"WAVE", &[1; 996]].concat();
        vec![photo(400), film(b"isom"), png(), wav, pdf("%PDF-1.4\n1 0 obj\nxref\n0 1\n", 17).into_bytes(), docx()]
    }

    #[test]
    fn every_kind_tells_its_length() {
        let p = photo(4000);
        assert_eq!(sized(&p), Some((p.len() as u64, "jpg")));
        assert_eq!(sized(&p[..p.len() - 2]), None, "no end");
        assert_eq!(sized(&png()), Some((png().len() as u64, "png")));
        for (brand, ext) in [(b"isom", "mp4"), (b"qt  ", "mov"), (b"heic", "heic")] {
            assert_eq!(sized(&film(brand)), Some((film(brand).len() as u64, ext)));
        }
        let wav = [&b"RIFF"[..], &1000u32.to_le_bytes(), b"WAVE", &[1; 996]].concat();
        assert_eq!(sized(&wav), Some((1008, "wav")));
        let one = pdf("%PDF-1.4\n1 0 obj\nxref\n0 1\n", 17);
        let two = pdf(&format!("{one}2 0 obj\nxref\n0 1\n"), one.len() + 8);
        assert_eq!(sized(one.as_bytes()), Some((one.len() as u64, "pdf")));
        assert_eq!(sized(two.as_bytes()), Some((two.len() as u64, "pdf")), "changed once");
        assert_eq!(sized(&docx()), Some((docx().len() as u64, "docx")));
        assert_eq!(sized(&[0u8; 3000]), None);
    }

    #[test]
    fn free_space_is_gone_through() {
        const C: usize = 4096;
        let mut d = vec![0x33u8; 64 * C];
        let p = photo(9000);
        // one in free space, one that a living file holds, one found by name already, one that runs into a living file
        for c in [3, 20, 40, 47] {
            d[c * C..c * C + p.len()].copy_from_slice(&p);
        }
        let mut bits = vec![0u8; 8];
        for c in (20..24).chain([49]) {
            bits[c / 8] |= 1 << (c % 8);
        }
        let used = Bits { bits, base: 0, cluster: C as u64 };
        let got = find(&d, &used, &HashSet::from([40 * C as u64]), &mut |_, _| false, &mut |_, _| true);
        let see: Vec<_> = got.iter().map(|f| (f.name.as_str(), f.size, f.body.clone())).collect();
        assert_eq!(see, [("000001.jpg", p.len() as u64, Body::Runs(vec![(Some(3 * C as u64), 3 * C as u64)]))]);
        assert_eq!(got[0].when, chrono::NaiveDate::from_ymd_opt(2024, 6, 1).unwrap().and_hms_opt(12, 30, 0).map(|t| t.and_utc().timestamp()));
        assert!(find(&d, &used, &HashSet::new(), &mut |_, _| false, &mut |_, _| false).len() <= 1);
    }
}
