//! More kinds of files that are recognised by what is in them (undel_raw.rs). The same rule: the start is
//! unmistakable, and the file itself tells how long it is. A kind that doesn't is left out, because a guess would
//! cut a file off or glue the next one to it.

use crate::undel_raw::{Reader, Told, PHOTO};
use crate::undelete::{u16_at, u32_at, u64_at};

pub type Measure = fn(&mut Reader) -> Option<Told>;

/// Of `b` at least 16 bytes.
pub fn kind(b: &[u8]) -> Option<Measure> {
    Some(match b {
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => gif,
        [b'B', b'M', _, _, _, _, 0, 0, 0, 0, _, _, 0, 0, _, 0, ..] => bmp,
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] | [b'I', b'I', b'R', b'O' | b'S', ..] => tiff,
        [b'F', b'U', b'J', b'I', b'F', b'I', b'L', b'M', b'C', b'C', b'D', ..] => raf,
        [b'8', b'B', b'P', b'S', 0, 1 | 2, ..] => psd,
        [b'I', b'D', b'3', 2..=4, ..] | [0xFF, 0xFA | 0xFB | 0xF2 | 0xF3, ..] => mp3,
        [b'f', b'L', b'a', b'C', 0 | 0x80, 0, 0, 34, ..] => flac,
        [b'O', b'g', b'g', b'S', 0, 2, ..] => ogg,
        [0x1A, 0x45, 0xDF, 0xA3, ..] => matroska,
        [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, ..] => asf,
        // a program table comes first, as cameras begin a file; the middle of one must not count as a start
        [_, _, _, _, 0x47, b, 0, ..] if b & 0x5F == 0x40 => transport,
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, ..] => seven_zip,
        [b'R', b'a', b'r', b'!', 0x1A, 7, 0, ..] => rar4,
        [b'R', b'a', b'r', b'!', 0x1A, 7, 1, 0, ..] => rar5,
        [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, ..] => ole,
        [b'!', b'B', b'D', b'N', _, _, _, _, b'S', b'M' | b'O', ..] => outlook,
        [b'S', b'Q', b'L', b'i', b't', b'e', b' ', b'f', b'o', b'r', b'm', b'a', b't', b' ', b'3', 0, ..] => sqlite,
        [b'{', b'\\', b'r', b't', b'f', b'1', ..] => rtf,
        _ => return None,
    })
}

fn whole(r: &Reader, size: u64, ext: &'static str) -> Option<Told> {
    (size > 0 && size <= r.end).then_some((size, ext, None))
}

fn gif(r: &mut Reader) -> Option<Told> {
    r.end = r.end.min(PHOTO);
    let colours = |flags: u8| if flags & 0x80 != 0 { 3u64 << ((flags & 7) + 1) } else { 0 };
    let head: [u8; 13] = r.take()?;
    r.skip(colours(head[10]))?;
    let mut pictures = 0;
    loop {
        match r.byte()? {
            0x3B if pictures > 0 => return whole(r, r.pos, "gif"),
            0x2C => {
                let b: [u8; 9] = r.take()?;
                r.skip(colours(b[8]) + 1)?;
                pictures += 1;
            }
            0x21 => r.skip(1)?,
            _ => return None,
        }
        loop {
            match r.byte()? {
                0 => break,
                n => r.skip(n as u64)?,
            }
        }
    }
}

fn bmp(r: &mut Reader) -> Option<Told> {
    let b = r.some(0, 34)?;
    let (size, pixels, head) = (u32_at(&b, 2)? as u64, u32_at(&b, 10)? as u64, u32_at(&b, 14)?);
    let deep = u16_at(&b, 28)?;
    let sound = matches!(head, 40 | 52 | 56 | 64 | 108 | 124) && u16_at(&b, 26)? == 1 && [1, 4, 8, 16, 24, 32].contains(&deep);
    let (wide, high) = (u32_at(&b, 18)? as u64, (u32_at(&b, 22)? as i32).unsigned_abs() as u64);
    let row = (wide.checked_mul(deep as u64)?.checked_add(31)? / 32).checked_mul(4)?;
    // unpacked pixels need this much, and the head must agree
    let needs = pixels.checked_add(row.checked_mul(high)?)?;
    (sound && pixels >= 54 && size <= PHOTO && (u32_at(&b, 30)? != 0 && size > pixels || size >= needs && size < needs + 4096)).then(|| whole(r, size, "bmp"))?
}

/// TIFF, and what most cameras call raw: lists of entries that point at everything there is in the file. The file
/// ends where the last of it does.
fn tiff(r: &mut Reader) -> Option<Told> {
    let head = r.some(0, 16)?;
    let big = head[0] == b'M';
    let n16 = |b: &[u8], at: usize| Some(if big { u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) } else { u16_at(b, at)? } as u64);
    let n32 = |b: &[u8], at: usize| Some(if big { u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) } else { u32_at(b, at)? } as u64);
    let mut lists = vec![n32(&head, 4)?];
    let mut seen = std::collections::HashSet::new();
    let (mut end, mut maker, mut dng, mut when, mut pictures) = (0u64, String::new(), false, None, false);
    while let Some(at) = lists.pop() {
        if at == 0 || !seen.insert(at) {
            continue;
        }
        if seen.len() > 64 {
            return None;
        }
        let n = n16(&r.some(at, 2)?, 0)?;
        if n == 0 || n > 1000 {
            return None;
        }
        let b = r.some(at + 2, n * 12 + 4)?;
        end = end.max(at + 2 + n * 12 + 4);
        let mut places: [Vec<u64>; 6] = Default::default();
        for e in b.chunks_exact(12).take(n as usize) {
            let (tag, kind, count) = (n16(e, 0)?, n16(e, 2)?, n32(e, 4)?);
            let one = match kind {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => return None,
            };
            let long = count * one;
            let to = n32(e, 8)?;
            if long > 4 {
                end = end.max(to.checked_add(long)?);
                if end > r.end {
                    return None;
                }
            }
            let value = |most: u64| if long > 4 { r.some(to, long.min(most)) } else { Some(e[8..8 + long as usize].to_vec()) };
            let numbers = || -> Option<Vec<u64>> {
                let v = value(1 << 20)?;
                Some(match kind {
                    3 => (0..v.len() / 2).filter_map(|i| n16(&v, i * 2)).collect(),
                    4 | 13 => (0..v.len() / 4).filter_map(|i| n32(&v, i * 4)).collect(),
                    _ => vec![],
                })
            };
            match tag {
                0x10F => maker = String::from_utf8_lossy(&value(32)?).to_uppercase(),
                0xC612 => dng = true,
                0x14A | 0x8769 | 0x8825 | 0xA005 => lists.extend(numbers()?),
                0x132 | 0x9003 if when.is_none() => when = crate::undel_raw::photo_time(&value(20)?),
                0x111 => places[0] = numbers()?,
                0x117 => places[1] = numbers()?,
                0x144 => places[2] = numbers()?,
                0x145 => places[3] = numbers()?,
                0x201 => places[4] = numbers()?,
                0x202 => places[5] = numbers()?,
                _ => {}
            }
        }
        for pair in places.chunks(2) {
            if pair[0].len() != pair[1].len() {
                return None;
            }
            for (a, n) in pair[0].iter().zip(&pair[1]) {
                pictures = true;
                end = end.max(a.checked_add(*n)?);
            }
        }
        lists.push(n32(&b, n as usize * 12)?);
    }
    let ext = match maker.as_str() {
        _ if dng => "dng",
        _ if &head[8..10] == b"CR" => "cr2",
        m if m.starts_with("NIKON") => "nef",
        m if m.starts_with("SONY") => "arw",
        m if m.starts_with("PENTAX") || m.starts_with("RICOH") => "pef",
        _ if head[2] == b'R' => "orf",
        m if m.starts_with("OLYMPUS") || m.starts_with("OM DIGITAL") => "orf",
        _ => "tif",
    };
    (pictures && end <= r.end).then_some((end, ext, when))
}

/// Fujifilm: three places with their lengths near the front.
fn raf(r: &mut Reader) -> Option<Told> {
    let b = r.some(84, 24)?;
    let n = |at: usize| Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as u64);
    let end = [n(0)? + n(4)?, n(8)? + n(12)?, n(16)? + n(20)?].into_iter().max()?;
    let photo = r.some(n(0)?, 3)?;
    let when = crate::undel_raw::photo_time(&r.some(n(0)?, 4096)?);
    (photo == [0xFF, 0xD8, 0xFF] && end > n(0)? && end <= r.end).then_some((end, "raf", when))
}

fn psd(r: &mut Reader) -> Option<Told> {
    let b: [u8; 26] = r.take()?;
    let be = |at: usize| u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as u64;
    let two = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]) as u64;
    let (big, layers, high, wide, deep) = (b[5] == 2, two(12), be(14), be(18), two(22));
    if !(1..=56).contains(&layers) || ![1, 8, 16, 32].contains(&deep) || high == 0 || wide == 0 || high.max(wide) > 300_000 {
        return None;
    }
    for part in 0..3 {
        let n = if big && part == 2 { u64::from_be_bytes(r.take()?) } else { u32::from_be_bytes(r.take()?) as u64 };
        r.skip(n)?;
    }
    let rows = high * layers;
    match u16::from_be_bytes(r.take()?) {
        0 => r.skip((wide * deep).div_ceil(8) * rows)?,
        1 => {
            let mut all = 0;
            for _ in 0..rows {
                all += if big { u32::from_be_bytes(r.take()?) as u64 } else { u16::from_be_bytes(r.take()?) as u64 };
            }
            r.skip(all)?;
        }
        _ => return None,
    }
    whole(r, r.pos, if big { "psb" } else { "psd" })
}

/// The length of a frame of MPEG audio, layer III; the second value stays the same through a file.
fn frame(b: [u8; 4]) -> Option<(u64, [u8; 2])> {
    const RATES: [[u64; 14]; 2] = [
        [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    ];
    let version = b[1] >> 3 & 3; // 3: MPEG 1, 2: MPEG 2, 0: MPEG 2.5
    if b[0] != 0xFF || b[1] & 0xE6 != 0xE2 || version == 1 {
        return None;
    }
    let old = version != 3;
    let rate = RATES[old as usize].get((b[2] >> 4).checked_sub(1)? as usize)? * 1000;
    let hertz = [44100, 48000, 32000].get((b[2] >> 2 & 3) as usize)? / [4, 1, 2, 1][version as usize];
    Some((if old { 72 } else { 144 } * rate / hertz + (b[2] >> 1 & 1) as u64, [b[1], b[2] & 0x0C]))
}

fn mp3(r: &mut Reader) -> Option<Told> {
    let head = r.some(0, 10)?;
    if head.starts_with(b"ID3") {
        if head[6..10].iter().any(|b| b & 0x80 != 0) {
            return None;
        }
        let long = head[6..10].iter().fold(0u64, |n, b| n << 7 | *b as u64);
        r.skip(10 + long + if head[5] & 0x10 != 0 { 10 } else { 0 })?;
        // some programs leave room behind the tag
        for _ in 0..4096 {
            match r.byte()? {
                0 => continue,
                _ => break,
            }
        }
        r.pos -= 1;
    }
    let (mut same, mut n) = (None, 0);
    loop {
        let at = r.pos;
        let one = r.take::<4>().and_then(frame).filter(|f| same.is_none_or(|s| s == f.1));
        r.pos = at;
        let Some((long, kind)) = one else { break };
        if r.skip(long).is_none() {
            r.pos = at;
            break;
        }
        same = Some(kind);
        n += 1;
    }
    if r.some(r.pos, 3).is_some_and(|b| b == b"TAG") {
        r.skip(128)?;
    }
    // half a second of frames, each where the one before says: that is no accident
    (n >= 20).then(|| whole(r, r.pos, "mp3"))?
}

fn crc(table: &[u32; 256], width: u32, sum: u32, b: u8) -> u32 {
    (sum << 8 ^ table[((sum >> (width - 8) ^ b as u32) & 0xFF) as usize]) & ((1 << width) - 1)
}

const fn crc_table(poly: u32, width: u32) -> [u32; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u32) << (width - 8);
        let mut k = 0;
        while k < 8 {
            c = if c & 1 << (width - 1) != 0 { c << 1 ^ poly } else { c << 1 };
            k += 1;
        }
        t[i] = c & ((1 << width) - 1);
        i += 1;
    }
    t
}

static CRC8: [u32; 256] = crc_table(0x07, 8);
static CRC16: [u32; 256] = crc_table(0x8005, 16);

/// The head of a FLAC frame: how many samples it holds. Its own checksum tells it from anything else.
fn flac_frame(b: &[u8]) -> Option<u64> {
    if b.first()? != &0xFF || b.get(1)? & 0xFE != 0xF8 {
        return None;
    }
    let size = b.get(2)? >> 4;
    let rate = b[2] & 15;
    let lead = b.get(4)?.leading_ones() as usize;
    let mut at = 4 + lead.max(1);
    let samples = match size {
        0 => return None,
        1 => 192,
        2..=5 => 576 << (size - 2),
        6 => {
            at += 1;
            *b.get(at - 1)? as u64 + 1
        }
        7 => {
            at += 2;
            u16::from_be_bytes([*b.get(at - 2)?, *b.get(at - 1)?]) as u64 + 1
        }
        _ => 256 << (size - 8),
    };
    at += match rate {
        12 => 1,
        13 | 14 => 2,
        15 => return None,
        _ => 0,
    };
    let sum = b.get(..at)?.iter().fold(0, |s, x| crc(&CRC8, 8, s, *x));
    (sum == *b.get(at)? as u32).then_some(samples)
}

/// Frames don't say how long they are: each ends where its checksum fits and the next one begins.
fn flac(r: &mut Reader) -> Option<Told> {
    r.skip(4)?;
    let info = r.some(8, 34)?;
    let samples = u64::from_be_bytes(info[10..18].try_into().ok()?) & 0xF_FFFF_FFFF;
    let least = u32::from_be_bytes([0, info[4], info[5], info[6]]) as u64;
    let most = match u32::from_be_bytes([0, info[7], info[8], info[9]]) as u64 {
        0 => 1 << 20,
        n => n,
    };
    loop {
        let b: [u8; 4] = r.take()?;
        r.skip(u32::from_be_bytes([0, b[1], b[2], b[3]]) as u64)?;
        if b[0] & 0x80 != 0 {
            break;
        }
    }
    if samples == 0 {
        return None; // the program that wrote it never finished it
    }
    let mut done = 0;
    loop {
        let start = r.pos;
        done += flac_frame(&r.near(16))?;
        let last = done >= samples;
        let mut sum = 0;
        loop {
            sum = crc(&CRC16, 16, sum, r.byte()?);
            let long = r.pos - start;
            if long > most {
                return None;
            }
            if sum == 0 && long >= least.max(10) && (last || flac_frame(&r.near(16)).is_some()) {
                break;
            }
        }
        if last {
            return whole(r, r.pos, "flac");
        }
    }
}

fn ogg(r: &mut Reader) -> Option<Told> {
    let first = r.some(28, 16)?;
    let (mut open, mut ext) = (std::collections::HashSet::new(), if first.starts_with(b"OpusHead") { "opus" } else { "ogg" });
    if first.starts_with(b"\x80theora") {
        ext = "ogv";
    }
    loop {
        let b: [u8; 27] = r.take()?;
        if &b[..5] != b"OggS\0" {
            return None;
        }
        let mut body = 0;
        for _ in 0..b[26] {
            body += r.byte()? as u64;
        }
        r.skip(body)?;
        let stream = u32_at(&b, 14)?;
        if b[5] & 2 != 0 {
            open.insert(stream);
        }
        if b[5] & 4 != 0 {
            open.remove(&stream);
        }
        if open.is_empty() {
            return whole(r, r.pos, ext);
        }
    }
}

/// A number that says itself how long it is; None also for "not known".
fn vint(r: &mut Reader) -> Option<u64> {
    let first = r.byte()?;
    let more = first.leading_zeros();
    let mut n = first as u64 & ((1u64 << 7) >> more).saturating_sub(1);
    let mut all = n == ((1u64 << 7) >> more).saturating_sub(1);
    for _ in 0..more.min(7) {
        let b = r.byte()?;
        all &= b == 0xFF;
        n = n << 8 | b as u64;
    }
    (more < 8 && !all).then_some(n)
}

/// MKV and WebM. One that was never finished doesn't know its length.
fn matroska(r: &mut Reader) -> Option<Told> {
    r.skip(4)?;
    let long = vint(r).filter(|n| *n < 4096)?;
    let head = r.some(r.pos, long)?;
    r.skip(long)?;
    if r.take::<4>()? != [0x18, 0x53, 0x80, 0x67] {
        return None;
    }
    let long = vint(r)?;
    r.skip(long)?;
    whole(r, r.pos, if head.windows(4).any(|w| w == b"webm") { "webm" } else { "mkv" })
}

/// WMV and WMA
fn asf(r: &mut Reader) -> Option<Told> {
    const ABOUT: [u8; 16] = [0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65];
    const VIDEO: [u8; 16] = [0xC0, 0xEF, 0x19, 0xBC, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B];
    let long = u64_at(&r.some(0, 24)?, 16).filter(|n| (30..1 << 20).contains(n))?;
    let head = r.some(0, long)?;
    let at = head.windows(16).position(|w| w == ABOUT)?;
    whole(r, u64_at(&head, at + 40).filter(|n| *n > long)?, if head.windows(16).any(|w| w == VIDEO) { "wmv" } else { "wma" })
}

/// AVCHD: pieces of 192 bytes, each with the same mark.
fn transport(r: &mut Reader) -> Option<Told> {
    let mut n = 0u64;
    while n * 192 + 192 <= r.end {
        r.pos = n * 192 + 4;
        if r.byte()? != 0x47 {
            break;
        }
        n += 1;
    }
    (n >= 1000).then(|| whole(r, n * 192, "mts"))?
}

fn seven_zip(r: &mut Reader) -> Option<Told> {
    let b = r.some(0, 32)?;
    let (at, long) = (u64_at(&b, 12)?, u64_at(&b, 20)?);
    (long > 0).then(|| whole(r, at.checked_add(long)?.checked_add(32)?, "7z"))?
}

fn rar4(r: &mut Reader) -> Option<Told> {
    r.skip(7)?;
    loop {
        let start = r.pos;
        let b: [u8; 7] = r.take()?;
        let (kind, flags, long) = (b[2], u16_at(&b, 3)?, u16_at(&b, 5)? as u64);
        if !(0x72..=0x7B).contains(&kind) || long < 7 {
            return None;
        }
        let mut more = 0;
        if flags & 0x8000 != 0 {
            let part = r.some(start + 7, 33)?;
            more = u32_at(&part, 0)? as u64;
            // a file of more than 4 GB
            if matches!(kind, 0x74 | 0x7A) && flags & 0x100 != 0 {
                more |= (u32_at(&part, 25)? as u64) << 32;
            }
        }
        r.pos = start;
        r.skip(long.checked_add(more)?)?;
        if kind == 0x7B {
            return whole(r, r.pos, "rar");
        }
    }
}

fn rar5(r: &mut Reader) -> Option<Told> {
    fn number(r: &mut Reader) -> Option<u64> {
        let mut n = 0u64;
        for i in 0..9 {
            let b = r.byte()?;
            n |= ((b & 0x7F) as u64) << (7 * i);
            if b & 0x80 == 0 {
                return Some(n);
            }
        }
        None
    }
    r.skip(8)?;
    loop {
        r.skip(4)?;
        let long = number(r).filter(|n| (2..1 << 21).contains(n))?;
        let start = r.pos;
        let (kind, flags) = (number(r)?, number(r)?);
        if !(1..=5).contains(&kind) {
            return None;
        }
        if flags & 1 != 0 {
            number(r)?;
        }
        let more = if flags & 2 != 0 { number(r)? } else { 0 };
        r.pos = start;
        r.skip(long.checked_add(more)?)?;
        if kind == 5 {
            return whole(r, r.pos, "rar");
        }
    }
}

/// The old formats of Office, mails saved by Outlook, installers: a small file system of its own.
fn ole(r: &mut Reader) -> Option<Told> {
    let head = r.some(0, 512)?;
    let shift = u16_at(&head, 30).filter(|s| matches!(s, 9 | 12))?;
    let sector = 1u64 << shift;
    let place = |n: u32| (n as u64 + 1) << shift;
    let tables = u32_at(&head, 44).filter(|n| (1..100_000).contains(n))? as usize;
    let mut list: Vec<u32> = (0..109).filter_map(|i| u32_at(&head, 76 + i * 4)).collect();
    let mut next = u32_at(&head, 68)?;
    while list.len() < tables && next < 0xFFFF_FFFA {
        let b = r.some(place(next), sector)?;
        let n = sector as usize / 4 - 1;
        list.extend((0..n).filter_map(|i| u32_at(&b, i * 4)));
        next = u32_at(&b, n * 4)?;
    }
    let (mut last, mut chain) = (0u64, vec![]);
    for (i, t) in list.iter().take(tables).enumerate() {
        let b = r.some(place(*t), sector).filter(|b| b.len() as u64 == sector)?;
        let each = sector / 4;
        for k in 0..each {
            let n = u32_at(&b, k as usize * 4)?;
            if n != 0xFFFF_FFFF {
                last = last.max(i as u64 * each + k);
            }
            chain.push(n);
        }
    }
    let size = (last + 2) << shift;
    // what the parts are called says which program wrote it
    let (mut at, mut names) = (u32_at(&head, 48)?, vec![]);
    for _ in 0..64 {
        if at >= 0xFFFF_FFFA {
            break;
        }
        names.extend(r.some(place(at), sector)?.chunks_exact(128).map(|e| crate::undelete::utf16(&e[..64]).trim_end_matches('\0').to_string()));
        at = *chain.get(at as usize)?;
    }
    if names.first()? != "Root Entry" {
        return None;
    }
    let has = |what: &str| names.iter().any(|n| n.starts_with(what));
    let ext = if has("WordDocument") {
        "doc"
    } else if has("Workbook") || has("Book") {
        "xls"
    } else if has("PowerPoint Document") {
        "ppt"
    } else if has("__nameid_version") || has("__properties_version") {
        "msg"
    } else if has("VisioDocument") {
        "vsd"
    } else {
        return None; // an installer, a cache of thumbnails …
    };
    whole(r, size, ext)
}

/// Outlook's mailbox
fn outlook(r: &mut Reader) -> Option<Told> {
    let b = r.some(0, 192)?;
    let size = if u16_at(&b, 10)? >= 23 { u64_at(&b, 184)? } else { u32_at(&b, 168)? as u64 };
    (size > 1024).then(|| whole(r, size, if b[9] == b'O' { "ost" } else { "pst" }))?
}

fn sqlite(r: &mut Reader) -> Option<Told> {
    let b = r.some(0, 100)?;
    let page = match u16::from_be_bytes([b[16], b[17]]) as u64 {
        1 => 65536,
        n if n.is_power_of_two() && n >= 512 => n,
        _ => return None,
    };
    let n = u32::from_be_bytes(b[28..32].try_into().ok()?) as u64;
    // the count is right only when the last change wrote it too
    (b[24..28] == b[92..96]).then(|| whole(r, page * n, "db"))?
}

fn rtf(r: &mut Reader) -> Option<Told> {
    r.end = r.end.min(PHOTO);
    let mut deep = 0;
    loop {
        match r.byte()? {
            b'{' => deep += 1,
            b'\\' => {
                r.byte()?;
            }
            b'}' => {
                deep -= 1;
                if deep == 0 {
                    return whole(r, r.pos, "rtf");
                }
            }
            0 => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn sized(b: &[u8]) -> Option<(u64, &'static str)> {
        let mut long = b.to_vec();
        long.resize(b.len() + 5000, 0x55);
        let most = long.len() as u64;
        kind(&long[..16])?(&mut Reader::new(&long, 0, most)).map(|t| (t.0, t.1))
    }

    fn put(b: &mut [u8], at: usize, what: &[u8]) {
        b[at..at + what.len()].copy_from_slice(what);
    }

    fn a_tiff(maker: &[u8], more: &[(u16, u32)]) -> Vec<u8> {
        let mut tags = vec![(0x10F, 2, 8, 200), (0x111, 4, 1, 1000), (0x117, 4, 1, 2000)];
        tags.extend(more.iter().map(|(t, v)| (*t, 4, 1, *v)));
        let list = |tags: &[(u16, u16, u32, u32)]| {
            let mut b = (tags.len() as u16).to_le_bytes().to_vec();
            for (t, k, n, v) in tags {
                b.extend([&t.to_le_bytes()[..], &k.to_le_bytes(), &n.to_le_bytes(), &v.to_le_bytes()].concat());
            }
            b.extend([0; 4]);
            b
        };
        let mut b = vec![0u8; 3000];
        put(&mut b, 0, b"II*\0\x10\0\0\0");
        put(&mut b, 16, &list(&tags));
        put(&mut b, 200, maker);
        // a second list, with a small picture that lies further back
        put(&mut b, 300, &list(&[(0x201, 4, 1, 2500), (0x202, 4, 1, 1500)]));
        b.resize(4000, 9);
        b
    }

    fn a_flac(frames: usize) -> Vec<u8> {
        let mut info = [0u8; 34];
        info[10..18].copy_from_slice(&(192 * frames as u64).to_be_bytes());
        let mut b = [&b"fLaC\x80\0\0\x22"[..], &info].concat();
        for i in 0..frames {
            let mut f = vec![0xFF, 0xF8, 0x19, 0x18, i as u8];
            f.push(f.iter().fold(0, |s, x| crc(&CRC8, 8, s, *x)) as u8);
            f.extend((0..300).map(|k| (k * 7 + i) as u8));
            f.extend((f.iter().fold(0, |s, x| crc(&CRC16, 16, s, *x)) as u16).to_be_bytes());
            b.extend(f);
        }
        b
    }

    fn an_ole(part: &str) -> Vec<u8> {
        let mut b = vec![0u8; 512 * 6];
        put(&mut b, 0, &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        put(&mut b, 30, &[9, 0]);
        put(&mut b, 44, &1u32.to_le_bytes());
        put(&mut b, 48, &1u32.to_le_bytes());
        put(&mut b, 68, &0xFFFF_FFFEu32.to_le_bytes());
        b[76..512].fill(0xFF);
        put(&mut b, 76, &0u32.to_le_bytes());
        b[512..1024].fill(0xFF);
        for (i, n) in [0xFFFF_FFFDu32, 0xFFFF_FFFE, 3, 4, 0xFFFF_FFFE].iter().enumerate() {
            put(&mut b, 512 + i * 4, &n.to_le_bytes());
        }
        for (i, name) in ["Root Entry", part].iter().enumerate() {
            put(&mut b, 1024 + i * 128, &name.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        }
        b
    }

    #[test]
    fn more_kinds_tell_their_length() {
        let gif = [&b"GIF89a\x01\0\x01\0\x80\0\0"[..], &[0; 6], &[0x21, 0xF9, 4, 0, 0, 0, 0, 0], &[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x3B, 1, 0, 0x3B]].concat();
        let mut bmp = vec![7u8; 54 + 40 * 10];
        put(&mut bmp, 0, &[&b"BM"[..], &454u32.to_le_bytes(), &[0; 4], &54u32.to_le_bytes(), &40u32.to_le_bytes(), &10u32.to_le_bytes(), &10u32.to_le_bytes(), &[1, 0, 32, 0], &[0; 4]].concat());
        // MPEG 1, 128 kbit/s, 44.1 kHz: 417 bytes a frame
        let sound: Vec<u8> = (0..30).flat_map(|_| [&[0xFF, 0xFB, 0x90, 0][..], &[1; 413]].concat()).collect();
        let tagged = [&b"ID3\x03\0\0\0\0\x01\0"[..], &[0; 128], &sound, b"TAG", &[0; 125]].concat();
        let page = |flags: u8, n: u8| [&b"OggS\0"[..], &[flags], &[0; 8], &[5, 0, 0, 0], &[0; 8], &[1, n], &vec![b'x'; n as usize]].concat();
        let ogg = [page(2, 30), page(0, 200), page(4, 90)].concat();
        let mkv = |doc: &[u8]| [&[0x1A, 0x45, 0xDF, 0xA3, 0x80 | doc.len() as u8][..], doc, &[0x18, 0x53, 0x80, 0x67, 0x48, 0x00], &[3; 0x800]].concat();
        let mut asf = vec![0u8; 5000];
        put(&mut asf, 0, &[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0, 0xAA, 0, 0x62, 0xCE, 0x6C]);
        put(&mut asf, 16, &200u64.to_le_bytes());
        put(&mut asf, 30, &[0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0, 0xC0, 0x0C, 0x20, 0x53, 0x65]);
        put(&mut asf, 70, &5000u64.to_le_bytes());
        let mts: Vec<u8> = (0..1100).flat_map(|i| [&[0, 0, 0, 1, 0x47, if i == 0 { 0x40 } else { 0x41 }, 0][..], &[8; 185]].concat()).collect();
        let seven = [&b"7z\xBC\xAF\x27\x1C\0\x04\0\0\0\0"[..], &700u64.to_le_bytes(), &50u64.to_le_bytes(), &[0; 4], &[6; 750]].concat();
        let rar4 = [&b"Rar!\x1A\x07\0"[..], &[0, 0, 0x73, 0, 0, 13, 0, 0, 0, 0, 0, 0, 0], &[0, 0, 0x74, 0, 0x80, 40, 0], &500u32.to_le_bytes(), &[0; 29], &[4; 500], &[0, 0, 0x7B, 0, 0, 7, 0]].concat();
        let rar5 = [&b"Rar!\x1A\x07\x01\0"[..], &[0, 0, 0, 0, 3, 1, 0, 0], &[0, 0, 0, 0, 6, 2, 2, 0x84, 0x02, 0, 0], &[4; 260], &[0, 0, 0, 0, 3, 5, 0, 0]].concat();
        let mut sql = vec![0u8; 4096 * 3];
        put(&mut sql, 0, b"SQLite format 3\0\x10\0");
        put(&mut sql, 24, &[0, 0, 0, 7, 0, 0, 0, 3]);
        put(&mut sql, 92, &[0, 0, 0, 7]);
        let mut pst = vec![0u8; 9000];
        put(&mut pst, 0, b"!BDN\0\0\0\0SM\x17\0");
        put(&mut pst, 184, &9000u64.to_le_bytes());
        let rtf = br"{\rtf1 one \{ {two} \'e4}".to_vec();
        let mut psd = [&b"8BPS\0\x01"[..], &[0; 6], &[0, 3], &10u32.to_be_bytes(), &20u32.to_be_bytes(), &[0, 8, 0, 3], &[0; 12], &[0, 0]].concat();
        psd.extend(vec![5; 600]);
        let mut raf = vec![0u8; 6000];
        put(&mut raf, 0, b"FUJIFILMCCD-RAW ");
        put(&mut raf, 84, &[148u32, 1000, 1200, 300, 2000, 4000].map(u32::to_be_bytes).concat());
        put(&mut raf, 148, &[0xFF, 0xD8, 0xFF]);

        for (b, ext) in [
            (&gif, "gif"), (&bmp, "bmp"), (&sound, "mp3"), (&tagged, "mp3"), (&ogg, "ogg"), (&mkv(b"matroska"), "mkv"), (&mkv(b"webm"), "webm"), (&asf, "wma"), (&mts, "mts"),
            (&seven, "7z"), (&rar4, "rar"), (&rar5, "rar"), (&sql, "db"), (&pst, "pst"), (&rtf, "rtf"), (&psd, "psd"), (&raf, "raf"), (&a_flac(12), "flac"),
            (&a_tiff(b"NIKON\0", &[(0x14A, 300)]), "nef"), (&a_tiff(b"SONY\0", &[(0x14A, 300)]), "arw"), (&a_tiff(b"Someone\0", &[(0x14A, 300)]), "tif"), (&a_tiff(b"X\0", &[(0x14A, 300), (0xC612, 1)]), "dng"),
            (&an_ole("WordDocument"), "doc"), (&an_ole("Workbook"), "xls"), (&an_ole("PowerPoint Document"), "ppt"), (&an_ole("__nameid_version1.0"), "msg"),
        ] {
            assert_eq!(sized(b), Some((b.len() as u64, ext)), "{ext}");
        }
        assert_eq!(sized(&an_ole("Something")), None);
        assert_eq!(sized(&sound[..417 * 10]), None, "too few to be sure");
        assert_eq!(sized(&mts[..192 * 500]), None, "too few to be sure");
        // recordings that were never finished don't know their length
        assert_eq!(sized(&[&mkv(b"webm")[..9], &[0x18, 0x53, 0x80, 0x67, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 9, 9]].concat()), None);
    }

    #[test]
    fn damaged_content_does_no_harm() {
        let mut x = 7u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let starts: [&[u8]; 18] = [
            b"GIF89a", b"BM", b"II*\0", b"MM\0*", b"FUJIFILMCCD-RAW ", b"8BPS\0\x01", b"ID3\x03", &[0xFF, 0xFB], b"fLaC\0\0\0\x22", b"OggS\0\x02", &[0x1A, 0x45, 0xDF, 0xA3],
            &[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11], b"7z\xBC\xAF\x27\x1C\0", b"Rar!\x1A\x07\0", b"Rar!\x1A\x07\x01\0", &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1], b"!BDN\0\0\0\0SM", b"{\\rtf1",
        ];
        for round in 0..4000 {
            let mut b: Vec<u8> = (0..3000).map(|_| next() as u8 & if round % 3 == 0 { 3 } else { 0xFF }).collect();
            let s = starts[round % starts.len()];
            b[..s.len()].copy_from_slice(s);
            if let Some(n) = kind(&b[..16]).and_then(|k| k(&mut Reader::new(&b, 0, 3000))) {
                assert!(n.0 <= 3000);
            }
        }
    }
}
