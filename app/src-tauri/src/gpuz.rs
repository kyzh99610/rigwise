//! GPU-Z's shared memory (`GPUZShMem`), read-only. TechPowerUp's GPU-Z publishes what its first tab
//! shows while it runs, for the card picked in its drop-down. RigWise takes from it only what no
//! documented NVIDIA / AMD call gives: the ROP count (known.rs: RTX 50 cards that shipped with fewer
//! ROPs; GPU-Z's ROPs/TMUs field is how NVIDIA and the press told owners to check).
//!
//! Layout (TechPowerUp's published struct, packed): u32 version, u32 busy (set while GPU-Z writes),
//! u32 last update (GetTickCount), then 128 records of key[256] / value[256] UTF-16, then 128 sensor
//! records (not read). GPU-Z 2.72.0 on the Ryzen 9 9950X / MSI RTX 5070 Ti (2026-12-19, elevated):
//! version 0, 83 records, among them NumROPs 96, NumTMUs 280, VendorID 10DE, DeviceID 2C05,
//! SubvendorID 1462, SubsysID 5318, Bus 1. Any program may create a mapping of that name, so its
//! values are only shown as GPU-Z's reading, never acted on.

use std::collections::HashMap;

const NAME: &str = "GPUZShMem";
const HEADER: usize = 12;
const RECORDS: usize = 128;
/// key + value, 256 UTF-16 units each
const RECORD: usize = 1024;
const SIZE: usize = HEADER + RECORDS * RECORD;

/// The card GPU-Z shows: its PCI ids (upper-case hex, 4 digits) and ROP count.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub vendor: String,
    pub device: String,
    pub subvendor: String,
    pub subsys: String,
    pub rops: Option<u32>,
}

impl Card {
    /// Whether `pci` ("PCI\VEN_10DE&DEV_2C05&SUBSYS_53181462&REV_A1…") is this card's model and board.
    pub fn matches(&self, pci: &str) -> bool {
        let p = pci.to_ascii_uppercase();
        !self.vendor.is_empty()
            && !self.device.is_empty()
            && !self.subsys.is_empty()
            && p.contains(&format!("VEN_{}&DEV_{}", self.vendor, self.device))
            && p.contains(&format!("SUBSYS_{}{}", self.subsys, self.subvendor))
    }
}

/// The card GPU-Z publishes now; None when GPU-Z isn't running or its block can't be read.
pub fn card() -> Option<Card> {
    from_records(&records()?)
}

fn from_records(r: &HashMap<String, String>) -> Option<Card> {
    let hex = |k: &str| {
        let v = r.get(k).map(|s| s.trim().to_ascii_uppercase()).unwrap_or_default();
        if v.is_empty() || v.len() > 4 || !v.chars().all(|c| c.is_ascii_hexdigit()) {
            String::new()
        } else {
            format!("{v:0>4}")
        }
    };
    let c = Card {
        vendor: hex("VendorID"),
        device: hex("DeviceID"),
        subvendor: hex("SubvendorID"),
        subsys: hex("SubsysID"),
        rops: r.get("NumROPs").and_then(|s| s.trim().parse().ok()).filter(|n| *n > 0),
    };
    (!c.vendor.is_empty() && !c.device.is_empty()).then_some(c)
}

/// Every record GPU-Z publishes now (key → value).
fn records() -> Option<HashMap<String, String>> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ};
    let h = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(NAME)) }.ok()?;
    // a view larger than the section fails, so a smaller block of that name is never read past its end
    let v = unsafe { MapViewOfFile(h, FILE_MAP_READ, 0, 0, SIZE) };
    let mut out = None;
    if !v.Value.is_null() {
        let base = v.Value as *const u8;
        let word = |o: usize| unsafe { std::ptr::read_volatile(base.add(o) as *const u32) };
        // GPU-Z sets `busy` while it rewrites the records: copy when it is clear and still clear after
        for _ in 0..20 {
            if word(4) == 0 {
                let stamp = word(8);
                let mut copy = vec![0u8; SIZE];
                unsafe { std::ptr::copy_nonoverlapping(base, copy.as_mut_ptr(), SIZE) };
                if word(4) == 0 && word(8) == stamp {
                    out = Some(parse(&copy));
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        unsafe {
            let _ = UnmapViewOfFile(v);
        }
    }
    unsafe {
        let _ = CloseHandle(h);
    }
    out
}

/// The key / value records of a copied block.
fn parse(b: &[u8]) -> HashMap<String, String> {
    let text = |s: &[u8]| {
        let units: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|u| *u != 0).collect();
        String::from_utf16_lossy(&units)
    };
    let mut out = HashMap::new();
    for i in 0..RECORDS {
        let o = HEADER + i * RECORD;
        let Some(rec) = b.get(o..o + RECORD) else { break };
        let key = text(&rec[..RECORD / 2]);
        if !key.is_empty() {
            out.insert(key, text(&rec[RECORD / 2..]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(recs: &[(&str, &str)]) -> Vec<u8> {
        let mut b = vec![0u8; SIZE];
        for (i, (k, v)) in recs.iter().enumerate() {
            let o = HEADER + i * RECORD;
            for (j, u) in k.encode_utf16().enumerate() {
                b[o + 2 * j..o + 2 * j + 2].copy_from_slice(&u.to_le_bytes());
            }
            for (j, u) in v.encode_utf16().enumerate() {
                b[o + 512 + 2 * j..o + 512 + 2 * j + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        b
    }

    /// The records GPU-Z 2.72.0 published for the 9950X PC's MSI RTX 5070 Ti.
    #[test]
    fn reads_the_5070_ti_record() {
        let b = block(&[
            ("BusInterface", "PCIe x16 5.0 @ x16 4.0"),
            ("CardName", "NVIDIA GeForce RTX 5070 Ti"),
            ("DeviceID", "2C05"),
            ("NumROPs", "96"),
            ("NumTMUs", "280"),
            ("SubsysID", "5318"),
            ("SubvendorID", "1462"),
            ("VendorID", "10DE"),
        ]);
        let r = parse(&b);
        assert_eq!(r.get("CardName").map(String::as_str), Some("NVIDIA GeForce RTX 5070 Ti"));
        let c = from_records(&r).unwrap();
        assert_eq!(c.rops, Some(96));
        assert!(c.matches(r"PCI\VEN_10DE&DEV_2C05&SUBSYS_53181462&REV_A1"));
        // same chip on another board, another chip
        assert!(!c.matches(r"PCI\VEN_10DE&DEV_2C05&SUBSYS_51701462&REV_A1"));
        assert!(!c.matches(r"PCI\VEN_10DE&DEV_2F04&SUBSYS_53181462&REV_A1"));
    }

    #[test]
    fn odd_values_give_nothing() {
        let r = parse(&block(&[("VendorID", "10de"), ("DeviceID", "2c05"), ("NumROPs", "n/a"), ("SubsysID", "")]));
        let c = from_records(&r).unwrap();
        assert_eq!((c.vendor.as_str(), c.device.as_str(), c.rops), ("10DE", "2C05", None));
        // without a board id nothing matches
        assert!(!c.matches(r"PCI\VEN_10DE&DEV_2C05&SUBSYS_53181462&REV_A1"));
        assert_eq!(from_records(&parse(&block(&[("NumROPs", "96")]))), None);
        assert!(parse(&vec![0u8; SIZE]).is_empty());
    }

    /// What GPU-Z publishes now (start GPU-Z first): cargo test --lib live_gpuz -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_gpuz() {
        let r = records().expect("GPU-Z isn't running, or its shared memory can't be opened");
        let mut keys: Vec<_> = r.iter().collect();
        keys.sort();
        for (k, v) in keys {
            println!("{k} = {v}");
        }
        println!("{:?}", card());
    }
}
