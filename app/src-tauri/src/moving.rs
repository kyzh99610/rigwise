//! 搬到新硬盘: which other disk of this PC Windows would fit on, and the tool the maker of that disk gives away
//! for copying a whole system to it. RigWise copies nothing itself: a copy that starts Windows has to get the boot
//! partition, the drive letters and a running Windows right, the makers' tools do that and answer for it.
//! Read-only.
//!
//! The tools and their pages, looked up on 2026-12-30 (docs/notes/care.md says what each page states).

use crate::util;
use crate::wipe::{Part, WipeDisk};
use serde::Serialize;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Mover {
    pub label: &'static str,
    pub url: &'static str,
    pub note: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Target {
    pub name: String,
    pub bus: String,
    pub size: u64,
    /// "yes", "smaller" (than the old disk, but what is on that fits), "no", "unknown"
    pub fits: &'static str,
    /// it holds something, which the move takes away
    pub full: bool,
    pub tool: Option<Mover>,
    /// why there is no tool to name
    pub why: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Moving {
    pub from: String,
    pub size: u64,
    /// None: a partition's content couldn't be read
    pub used: Option<u64>,
    /// BitLocker on the Windows drive. None: not known
    pub locked: Option<bool>,
    pub targets: Vec<Target>,
}

/// What of a disk has to be copied. A partition Windows can't look into (the boot loader's, the recovery
/// system's) counts whole; a big one of those makes the sum useless.
fn used(parts: &[Part]) -> Option<u64> {
    parts.iter().map(|p| p.used.or((p.size < 4 << 30).then_some(p.size))).sum()
}

fn fits(from: u64, used: Option<u64>, to: u64) -> &'static str {
    match used {
        _ if to >= from => "yes",
        None => "unknown",
        // room to work in, not just the bytes
        Some(u) if u + u / 10 <= to => "smaller",
        Some(_) => "no",
    }
}

/// The maker's own free tool for the disk with this name, else why there is none.
fn mover(model: &str) -> Result<Mover, String> {
    let m = model.trim().to_lowercase();
    let word = |w: &str| m.split(|c: char| !c.is_ascii_alphanumeric()).any(|x| x == w);
    let tool = |label, url, note| Ok(Mover { label, url, note });
    if m.starts_with("samsung mz") || m.starts_with("mz") {
        return Err(tr!("这是三星供给整机厂的盘，三星的搬家工具不支持它。"));
    }
    if m.contains("samsung") {
        return tool("Samsung Magician", "https://apps.microsoft.com/detail/XPDDT99J9GKB5C", tr!("用里面的“数据迁移”（Data Migration）。只支持三星零售的固态硬盘。"));
    }
    // "WDC WD40EZRZ" is a hard disk, "WDC WDS500G…" and "WD_BLACK SN850X" are SSDs, SanDisk's since the split
    if m.strip_prefix("wdc wd").is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit())) {
        return tool("Acronis True Image for Western Digital", "https://support-en.wd.com/app/products/downloads/softwaredownloads", tr!("要接着西数的硬盘才能安装，用里面的“克隆磁盘”。"));
    }
    if m.starts_with("wd") || m.contains("western digital") || m.contains("sandisk") {
        return tool("Acronis True Image for Sandisk", "https://support-en.sandisk.com/app/products/downloads/softwaredownloads", tr!("西数和闪迪的固态硬盘都用它，要接着这种盘才能安装，用里面的“克隆磁盘”。"));
    }
    if m.contains("crucial") || m.starts_with("ct") && m.contains("ssd") {
        return tool("Acronis True Image for Crucial", "https://eu.crucial.com/eur/en/acronis-for-crucial-faq", tr!("要接着英睿达的固态硬盘才能安装，用里面的“克隆磁盘”。官网的说明里只写了 BX 和 MX 系列。"));
    }
    if m.contains("kingston") {
        return tool("Acronis True Image for Kingston", "https://www.kingston.com/en/support/technical/acronis-download", tr!("先装金士顿的 SSD Manager，在它的 Acronis 页里下载。要接着金士顿的固态硬盘。"));
    }
    if m.contains("corsair") {
        return tool("CORSAIR SSD Toolbox", "https://www.corsair.com/us/en/explorer/diy-builder/storage/corsair-ssd-toolbox-explained/", tr!("用里面的“数据迁移”（Data Migration）。"));
    }
    if m.contains("lexar") {
        return tool("Lexar DiskMaster", "https://americas.lexar.com/support/download/", tr!("用里面的数据迁移。新硬盘不能比旧的小，否则它会报错。"));
    }
    if m.contains("sk hynix") || m.contains("skhynix") || word("shgp31") || word("shgs31") {
        return tool("SK hynix System Migration Utility", "https://www.macrium.com/sk-hynix", tr!("海力士和做这个工具的 Macrium 已经不再合作，最后一版是 2022 年的，说明书只写到 Windows 10，较新的型号不一定能用。"));
    }
    Err(tr!("没有查到这个牌子自己的搬家工具。可以问问卖家，或者在新硬盘上重装 Windows，再把文件拷过去。"))
}

fn target(d: &WipeDisk, from: u64, need: Option<u64>) -> Target {
    let name = if d.inside.is_empty() { d.model.clone() } else { d.inside.clone() };
    // the bridge of an enclosure hides whose drive is inside
    let hidden = d.bus == "USB" && d.inside.is_empty();
    let found = match mover(&name) {
        Err(_) if hidden => Err(tr!("USB 硬盘盒挡住了里面硬盘的型号。请看硬盘上的标签是什么牌子，再到那个牌子的官网找搬家工具。")),
        x => x,
    };
    let (tool, why) = match found {
        Ok(t) => (Some(t), String::new()),
        Err(e) => (None, e),
    };
    // more than what a fresh volume has of its own
    let full = d.parts.iter().any(|p| !p.top.is_empty() || p.kind != "reserved" && p.fs.is_empty());
    Target { name, bus: d.bus.clone(), size: d.size, fits: fits(from, need, d.size), full, tool, why }
}

fn look(disks: &[WipeDisk], system: &str, locked: Option<bool>) -> Option<Moving> {
    let old = disks.iter().find(|d| d.parts.iter().any(|p| p.letter.eq_ignore_ascii_case(system)))?;
    let need = used(&old.parts);
    let targets = disks.iter().filter(|d| d.block.is_empty() && !d.removable).map(|d| target(d, old.size, need)).collect();
    Some(Moving { from: old.model.clone(), size: old.size, used: need, locked, targets })
}

pub fn scan() -> Result<Moving, String> {
    let disks = crate::wipe::list()?;
    let locked = crate::defender::system_drive_locked().map_err(|e| util::log(&format!("moving: BitLocker not read: {e}"))).ok();
    look(&disks, &util::system_drive(), locked).ok_or_else(|| tr!("没认出 Windows 装在哪块硬盘上。"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn makers_tools() {
        let label = |m: &str| mover(m).map(|t| t.label);
        for m in ["Samsung SSD 990 PRO 2TB", "Samsung SSD 970 EVO Plus 2TB"] {
            assert_eq!(label(m), Ok("Samsung Magician"));
        }
        for m in ["WD_BLACK SN850X 2000GB", "WDC WDS500G2B0A-00SM50", "WD Blue SN580 1TB", "SanDisk Ultra 3D"] {
            assert_eq!(label(m), Ok("Acronis True Image for Sandisk"), "{m}");
        }
        assert_eq!(label("WDC WD40EZRZ-00GXCB0"), Ok("Acronis True Image for Western Digital"));
        assert_eq!(label("CT2000T705SSD3"), Ok("Acronis True Image for Crucial"));
        assert_eq!(label("KINGSTON SKC3000S1024G"), Ok("Acronis True Image for Kingston"));
        assert_eq!(label("SHGP31-1000GM"), Ok("SK hynix System Migration Utility"));
        // a Samsung made for PC makers, and brands without a tool of their own
        for m in ["SAMSUNG MZVL2512HCJQ-00B00", "Netac NVMe SSD 1TB", "T-FORCE TM8FFE002T", "ST2000DM008-2FR102", "INTEL SSDPEKNU010TZ", "", "ROG ESD-S1C"] {
            assert!(label(m).is_err(), "{m}");
        }
    }

    #[test]
    fn whether_it_fits() {
        assert_eq!(fits(1000 * GB, None, 1000 * GB), "yes");
        assert_eq!(fits(1000 * GB, Some(400 * GB), 500 * GB), "smaller");
        assert_eq!(fits(1000 * GB, Some(480 * GB), 500 * GB), "no");
        assert_eq!(fits(1000 * GB, None, 500 * GB), "unknown");
        let part = |size, used| Part { kind: "data", letter: String::new(), label: String::new(), fs: String::new(), size, used, top: vec![], more: 0 };
        assert_eq!(used(&[part(GB, None), part(900 * GB, Some(300 * GB))]), Some(301 * GB));
        // a big partition of another system: nobody can say what is in it
        assert_eq!(used(&[part(500 * GB, None), part(400 * GB, Some(GB))]), None);
    }

    /// `cargo test --lib live_moving -- --ignored --nocapture`: read-only.
    #[test]
    #[ignore]
    fn live_moving() {
        println!("{:#?}", scan());
    }
}
