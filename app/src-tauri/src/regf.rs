//! Reads a registry file of a Windows that isn't running (rescue.rs), without loading it: a hive that is loaded gets
//! written to, and RigWise changes nothing on a PC it only looks at. Layout: "Windows registry file format
//! specification" by Maxim Suhanov.
//!
//! What Windows had not yet moved from its log files (`SYSTEM.LOG1`) into the hive is missing here; `behind` says so.

use std::path::Path;

use crate::undelete::{u16_at, u32_at, utf16};

/// Where the first block begins; every place in the file is counted from there.
const BASE: usize = 0x1000;
const NONE: u32 = u32::MAX;

pub struct Hive {
    b: Vec<u8>,
}

#[derive(Clone)]
pub struct Key<'a> {
    h: &'a Hive,
    nk: &'a [u8],
}

impl Hive {
    /// An empty or foreign file is an error of the kind `InvalidData`.
    pub fn open(p: &Path) -> std::io::Result<Hive> {
        // the largest SOFTWARE hives have a few hundred MB
        const MOST: u64 = 2 << 30;
        let n = std::fs::metadata(p)?.len();
        if n > MOST {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Hive::of(std::fs::read(p)?).ok_or_else(|| std::io::ErrorKind::InvalidData.into())
    }

    pub fn of(b: Vec<u8>) -> Option<Hive> {
        let h = Hive { b };
        (h.b.starts_with(b"regf") && h.root().is_some()).then_some(h)
    }

    /// The last changes are still in the log files.
    pub fn behind(&self) -> bool {
        u32_at(&self.b, 4) != u32_at(&self.b, 8)
    }

    fn cell(&self, at: u32) -> Option<&[u8]> {
        let at = BASE.checked_add(at as usize)?;
        // a cell that is in use has a negative size
        let n = (u32_at(&self.b, at)? as i32).checked_neg().filter(|n| *n > 4)? as usize;
        self.b.get(at + 4..at.checked_add(n)?)
    }

    fn node(&self, at: u32) -> Option<Key<'_>> {
        let nk = self.cell(at)?;
        (nk.starts_with(b"nk") && nk.len() >= 0x4C).then_some(Key { h: self, nk })
    }

    pub fn root(&self) -> Option<Key<'_>> {
        self.node(u32_at(&self.b, 0x24)?)
    }

    pub fn key(&self, path: &str) -> Option<Key<'_>> {
        path.split('\\').try_fold(self.root()?, |k, name| k.sub(name))
    }
}

fn name(b: &[u8], narrow: bool) -> String {
    if narrow { b.iter().map(|c| *c as char).collect() } else { utf16(b) }
}

impl<'a> Key<'a> {
    pub fn name(&self) -> String {
        let n = u16_at(self.nk, 0x48).unwrap_or(0) as usize;
        name(self.nk.get(0x4C..0x4C + n).unwrap_or_default(), u16_at(self.nk, 2).unwrap_or(0) & 0x20 != 0)
    }

    pub fn subs(&self) -> Vec<Key<'a>> {
        let mut out = vec![];
        if u32_at(self.nk, 0x14).unwrap_or(0) > 0 {
            self.list(u32_at(self.nk, 0x1C).unwrap_or(NONE), 0, &mut out);
        }
        out
    }

    fn list(&self, at: u32, deep: usize, out: &mut Vec<Key<'a>>) {
        const MOST: usize = 1 << 20;
        let Some(b) = self.h.cell(at).filter(|b| b.len() >= 4) else { return };
        let (step, more) = match &b[..2] {
            b"lf" | b"lh" => (8, false),
            b"li" => (4, false),
            b"ri" => (4, true),
            _ => return,
        };
        for i in 0..u16_at(b, 2).unwrap_or(0) as usize {
            let Some(at) = u32_at(b, 4 + i * step).filter(|_| out.len() < MOST) else { return };
            if !more {
                out.extend(self.h.node(at));
            } else if deep < 2 {
                self.list(at, deep + 1, out);
            }
        }
    }

    pub fn sub(&self, wanted: &str) -> Option<Key<'a>> {
        self.subs().into_iter().find(|k| k.name().eq_ignore_ascii_case(wanted))
    }

    /// (type, content). Windows stores the values without a name of their own under "".
    pub fn value(&self, wanted: &str) -> Option<(u32, Vec<u8>)> {
        let list = self.h.cell(u32_at(self.nk, 0x28)?)?;
        for i in 0..(u32_at(self.nk, 0x24)? as usize).min(list.len() / 4) {
            let Some(vk) = self.h.cell(u32_at(list, i * 4)?).filter(|b| b.starts_with(b"vk")) else { continue };
            let n = u16_at(vk, 2)? as usize;
            let own = name(vk.get(0x14..0x14 + n).unwrap_or_default(), u16_at(vk, 0x10).unwrap_or(0) & 1 != 0);
            if own.eq_ignore_ascii_case(wanted) {
                return Some((u32_at(vk, 12)?, self.content(vk)?));
            }
        }
        None
    }

    fn content(&self, vk: &[u8]) -> Option<Vec<u8>> {
        const PIECE: usize = 16344;
        let len = u32_at(vk, 4)?;
        // up to four bytes stand in the place of the address
        if len & 0x8000_0000 != 0 {
            return Some(vk.get(8..8 + (len & 7).min(4) as usize)?.to_vec());
        }
        let len = len as usize;
        if len == 0 {
            return Some(vec![]);
        }
        let b = self.h.cell(u32_at(vk, 8)?)?;
        if len <= PIECE || !b.starts_with(b"db") {
            return Some(b.get(..len)?.to_vec());
        }
        let list = self.h.cell(u32_at(b, 4)?)?;
        let mut out = vec![];
        for i in 0..u16_at(b, 2)? as usize {
            let piece = self.h.cell(u32_at(list, i * 4)?)?;
            out.extend(piece.get(..PIECE.min(len - out.len()))?);
            if out.len() >= len {
                return Some(out);
            }
        }
        None
    }

    pub fn text(&self, name: &str) -> Option<String> {
        let (_, b) = self.value(name).filter(|v| matches!(v.0, 1 | 2))?;
        Some(utf16(&b).split('\0').next()?.to_string())
    }

    /// The parts of a REG_MULTI_SZ, or the one text of a REG_SZ.
    pub fn texts(&self, name: &str) -> Vec<String> {
        let Some((_, b)) = self.value(name).filter(|v| matches!(v.0, 1 | 2 | 7)) else { return vec![] };
        utf16(&b).split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect()
    }

    pub fn dword(&self, name: &str) -> Option<u32> {
        self.value(name).filter(|v| v.0 == 4).and_then(|v| u32_at(&v.1, 0))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyW, RegLoadAppKeyW, RegSetValueExW, HKEY, KEY_ALL_ACCESS, REG_VALUE_TYPE};

    /// Has Windows write a hive of its own, which needs no rights and shows up nowhere in the registry.
    pub fn written(p: &Path, keys: &[(&str, &[(&str, u32, Vec<u8>)])]) {
        let (mut root, path) = (HKEY::default(), HSTRING::from(p));
        assert_eq!(unsafe { RegLoadAppKeyW(&path, &mut root, KEY_ALL_ACCESS.0, 0, None) }, ERROR_SUCCESS);
        for (key, values) in keys {
            let mut k = HKEY::default();
            assert_eq!(unsafe { RegCreateKeyW(root, &HSTRING::from(*key), &mut k) }, ERROR_SUCCESS);
            for (name, kind, b) in *values {
                assert_eq!(unsafe { RegSetValueExW(k, &HSTRING::from(*name), None, REG_VALUE_TYPE(*kind), Some(b)) }, ERROR_SUCCESS);
            }
            let _ = unsafe { RegCloseKey(k) };
        }
        let _ = unsafe { RegCloseKey(root) };
        // Windows lets go of the file a moment later
        for _ in 0..100 {
            if std::fs::read(p).is_ok_and(|b| b.starts_with(b"regf")) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    pub fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
    }

    fn sample() -> (std::path::PathBuf, Vec<u8>) {
        let dir = std::env::temp_dir().join(format!("rigwise-regf-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hive");
        let big: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
        let many: Vec<String> = (0..1500).map(|i| format!("Many\\key{i}")).collect();
        let mut keys: Vec<(&str, &[(&str, u32, Vec<u8>)])> = vec![];
        let values = [("Name", 1, wide("机灵")), ("Small", 4, 7u32.to_le_bytes().to_vec()), ("List", 7, [wide("a"), wide("b c"), vec![0, 0]].concat()), ("Big", 3, big.clone()), ("", 1, wide("own")), ("Empty", 3, vec![])];
        keys.push((r"One\Two Three", &values));
        keys.extend(many.iter().map(|k| (k.as_str(), &[][..])));
        written(&p, &keys);
        (dir, std::fs::read(p).unwrap())
    }

    #[test]
    fn a_hive_windows_wrote() {
        let (dir, b) = sample();
        let h = Hive::open(&dir.join("hive")).unwrap();
        let k = h.key(r"one\TWO three").unwrap();
        assert_eq!((k.name().as_str(), k.text("name").as_deref(), k.text("").as_deref()), ("Two Three", Some("机灵"), Some("own")));
        assert_eq!((k.dword("Small"), k.texts("List")), (Some(7), vec!["a".into(), "b c".into()]));
        assert_eq!(k.value("Big").unwrap().1, (0..40_000u32).map(|i| (i % 251) as u8).collect::<Vec<_>>());
        assert_eq!((k.value("Empty").unwrap().1.len(), k.value("Nothing"), k.dword("Name")), (0, None, None));
        // so many that Windows splits the list
        let many = h.key("Many").unwrap();
        assert_eq!(many.subs().len(), 1500);
        assert_eq!(many.sub("KEY1499").unwrap().name(), "key1499");
        assert!(h.key("Many\\key1500").is_none() && Hive::of(b[..100].to_vec()).is_none() && Hive::of(vec![0; 9000]).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Whatever stands in the file, reading it ends.
    #[test]
    fn a_damaged_hive_does_no_harm() {
        let (dir, whole) = sample();
        let _ = std::fs::remove_dir_all(dir);
        let places: Vec<usize> = (0..whole.len()).filter(|i| whole[*i] != 0).collect();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        fn walk(k: &Key, deep: usize) {
            for v in ["Name", "Small", "List", "Big", ""] {
                let _ = (k.text(v), k.dword(v), k.texts(v));
            }
            if deep < 3 {
                k.subs().iter().take(20).for_each(|k| walk(k, deep + 1));
            }
        }
        for _ in 0..std::env::var("RIGWISE_FUZZ").ok().and_then(|n| n.parse().ok()).unwrap_or(300) {
            let mut d = whole.clone();
            for _ in 0..=next(30) {
                let at = (places[next(places.len())] + next(9)).saturating_sub(4);
                d[at] = [0, 1, 0x7F, 0x80, 0xFF, next(256) as u8][next(6)];
            }
            if let Some(h) = Hive::of(d) {
                walk(&h.root().unwrap(), 0);
            }
        }
    }
}
