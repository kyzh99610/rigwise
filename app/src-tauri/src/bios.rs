//! BIOS / UEFI firmware: what this PC runs, which published security fixes its BIOS has, and what
//! Windows recorded about firmware updates. Everything here only reads: RigWise never flashes
//! firmware (the board's own tool does it from a USB stick: M-Flash, EZ Flash, Q-Flash, Instant Flash).
//!
//! AMD's client bulletins name, per processor family, the Platform Initialization firmware (AGESA,
//! e.g. ComboAM5PI 1.2.0.3) that carries each fix and the date AMD released it to board makers.
//! Many AMD boards write their AGESA into the SMBIOS strings ("AGESA!V9 ComboAm5PI 1.3.0.1d" in
//! type 40 on the MSI B850M POWER, `hw::Board.agesa`), so a BIOS is compared by version where AMD
//! lists its branch, and otherwise by date: a BIOS dated before AMD released a fix can't contain it.
//! Sources, read on amd.com 2026-12-17: AMD-SB-7014 "SMM Lock Bypass" (revised 2024-11-07) and
//! AMD-SB-7033 "AMD CPU Microcode Signature Verification Vulnerability" (revised 2025-06-03), client
//! desktop and mobile tables; server, HEDT, workstation and embedded parts are left out.
//!
//! Board makers publish desktop BIOSes on their own sites only (no catalog entry for the B850M
//! POWER's firmware GUID; MSI's and GIGABYTE's sites refuse automated requests), so for a desktop
//! the window shows the facts to compare and opens the maker's support page. Laptop and brand-PC
//! firmware is often in the Microsoft Update Catalog: `catdrv::firmware_offer`.

use chrono::NaiveDate;
use serde::Serialize;
use std::cmp::Ordering;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::hw::{Board, Cpu, Sm};

/// One firmware version that carries a fix, as the bulletin names it.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct FixedIn {
    /// "ComboAM5PI 1.2.0.3", "微码 0x12F"
    pub what: String,
    /// when AMD released it to board makers (YYYY-MM-DD), empty when the source gives none
    pub date: String,
}

/// A published security or stability fix this processor needs from the BIOS.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Fix {
    /// the bulletin ("AMD-SB-7014"), or "INTEL-VMIN" for Intel's 13th/14th-gen microcode fix
    pub id: String,
    /// short name (translated)
    pub name: String,
    pub cve: String,
    /// "high" | "medium": the maker's own rating
    pub severity: String,
    /// the firmware versions that fix it for this processor
    pub fixed_in: Vec<FixedIn>,
    /// "fixed" | "missing" | "unknown"
    pub state: String,
    /// how that was decided (translated)
    pub why: String,
    /// the bulletin, empty when there is no single page for it
    pub url: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Firmware {
    /// BIOS release date as YYYY-MM-DD (SMBIOS writes MM/DD/YYYY), empty when unknown
    pub date: String,
    /// whole days since that date, -1 when unknown
    pub age_days: i64,
    pub fixes: Vec<Fix>,
    /// the system firmware's GUID in the ESRT (lower case, no braces): Windows Update and the
    /// Microsoft Update Catalog know this PC's BIOS by it; empty without an ESRT
    pub esrt_guid: String,
    /// the ESRT firmware version: a number the maker picks for each BIOS, 0 when there is none
    pub esrt_version: u32,
    /// the last firmware update Windows tried did not work: why (translated); otherwise empty
    pub last_attempt: String,
    /// the board's own BIOS flash tool (desktop boards of the big four makers), otherwise empty
    pub flash_tool: String,
    /// the maker's support site
    pub site_label: String,
    pub site_url: String,
    /// what to type into that site's search box: the board, or the PC model for brand PCs
    pub model: String,
    /// a brand PC (Dell, Lenovo, HP): its BIOS comes from the PC maker, like a laptop's
    pub brand_pc: bool,
}

// ------------------------------------------------------------------ AMD's bulletins

struct Pi {
    program: &'static str,
    version: &'static str,
    date: &'static str,
}

const fn pi(program: &'static str, version: &'static str, date: &'static str) -> Pi {
    Pi { program, version, date }
}

/// Processors by CPUID (family, model), desktop or mobile, and the firmware that fixes them.
struct Row {
    cpus: &'static [(u32, u32)],
    mobile: bool,
    pis: &'static [Pi],
}

struct Bulletin {
    id: &'static str,
    name: &'static str,
    cve: &'static str,
    severity: &'static str,
    rows: &'static [Row],
}

// CPUID models as `hw::codename` names them
const PINNACLE: &[(u32, u32)] = &[(0x17, 0x08)];
const RAVEN: &[(u32, u32)] = &[(0x17, 0x11)];
const PICASSO: &[(u32, u32)] = &[(0x17, 0x18)];
const RENOIR: &[(u32, u32)] = &[(0x17, 0x60)];
const LUCIENNE: &[(u32, u32)] = &[(0x17, 0x68)];
const MATISSE: &[(u32, u32)] = &[(0x17, 0x71)];
const MENDOCINO: &[(u32, u32)] = &[(0x17, 0xA0)];
const VERMEER: &[(u32, u32)] = &[(0x19, 0x21)];
/// Barcelo is the same die
const CEZANNE: &[(u32, u32)] = &[(0x19, 0x50)];
const REMBRANDT: &[(u32, u32)] = &[(0x19, 0x44)];
/// mobile: Dragon Range
const RAPHAEL: &[(u32, u32)] = &[(0x19, 0x61)];
/// Phoenix, Hawk Point and Phoenix 2 (8500G / 8300G, 7545U): AMD lists the 8000G and 7040 / 8040
/// series, which are built on all three
const PHOENIX: &[(u32, u32)] = &[(0x19, 0x74), (0x19, 0x75), (0x19, 0x78)];
/// mobile: Fire Range (9000HX)
const GRANITE: &[(u32, u32)] = &[(0x1A, 0x44)];
const STRIX: &[(u32, u32)] = &[(0x1A, 0x24)];
const STRIX_HALO: &[(u32, u32)] = &[(0x1A, 0x70)];

/// Versions as AMD writes them, with the casing of the last part fixed where the page mixes it
/// ("1.2.0.cb" = 1.2.0.Cb, "1.0.0ba" = 1.0.0.Ba, "1.0.0.3e." = 1.0.0.3e).
const BULLETINS: &[Bulletin] = &[
    Bulletin {
        id: "AMD-SB-7014",
        name: tk!("SMM 锁绕过（Sinkclose）"),
        cve: "CVE-2023-31315",
        severity: "high",
        rows: &[
            Row { cpus: MATISSE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cc", "2024-08-16"), pi("ComboAM4PI", "1.0.0.Ba", "2024-08-16")] },
            Row { cpus: VERMEER, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: PICASSO, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: CEZANNE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: RAPHAEL, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.1", "2024-08-07")] },
            Row { cpus: RAVEN, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: PINNACLE, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.C", "2024-10-17")] },
            Row { cpus: RENOIR, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.Cb", "2024-07-30")] },
            Row { cpus: PHOENIX, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.1", "2024-08-07")] },
            Row { cpus: PICASSO, mobile: true, pis: &[pi("PicassoPI-FP5", "1.0.1.2", "2024-08-06")] },
            Row { cpus: RENOIR, mobile: true, pis: &[pi("RenoirPI-FP6", "1.0.0.E", "2024-08-07")] },
            Row { cpus: LUCIENNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1", "2024-07-31")] },
            Row { cpus: CEZANNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1", "2024-07-31")] },
            Row { cpus: MENDOCINO, mobile: true, pis: &[pi("MendocinoPI-FT6", "1.0.0.7", "2024-08-01")] },
            Row { cpus: REMBRANDT, mobile: true, pis: &[pi("RembrandtPI-FP7", "1.0.0.B", "2024-07-03")] },
            Row { cpus: PHOENIX, mobile: true, pis: &[pi("PhoenixPI-FP8-FP7", "1.1.0.3", "2024-07-18")] },
            Row { cpus: RAPHAEL, mobile: true, pis: &[pi("DragonRangeFL1", "1.0.0.3e", "2024-07-31")] },
        ],
    },
    Bulletin {
        id: "AMD-SB-7033",
        name: tk!("微码签名校验漏洞（EntrySign）"),
        cve: "CVE-2024-36347",
        severity: "medium",
        rows: &[
            Row { cpus: VERMEER, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: CEZANNE, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.EX", "2025-01-22")] },
            Row { cpus: MATISSE, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.D", "2025-01-14"), pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: PICASSO, mobile: false, pis: &[pi("ComboAM4PI", "1.0.0.D", "2025-01-14"), pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row {
                cpus: RAPHAEL,
                mobile: false,
                pis: &[pi("ComboAM5PI", "1.0.0.A", "2025-01-07"), pi("ComboAM5PI", "1.1.0.3c", "2025-01-27"), pi("ComboAM5PI", "1.2.0.3", "2025-01-08")],
            },
            Row { cpus: RENOIR, mobile: false, pis: &[pi("ComboAM4v2PI", "1.2.0.E", "2025-01-22")] },
            Row { cpus: PHOENIX, mobile: false, pis: &[pi("ComboAM5PI", "1.1.0.3c", "2025-01-27"), pi("ComboAM5PI", "1.2.0.3", "2025-01-08")] },
            Row { cpus: GRANITE, mobile: false, pis: &[pi("ComboAM5PI", "1.2.0.3c", "2025-03-27")] },
            Row { cpus: PICASSO, mobile: true, pis: &[pi("PicassoPI-FP5", "1.0.1.2b", "2025-02-17")] },
            Row { cpus: RENOIR, mobile: true, pis: &[pi("RenoirPI-FP6", "1.0.0.Eb", "2025-01-14")] },
            Row { cpus: LUCIENNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1b", "2024-12-27")] },
            Row { cpus: CEZANNE, mobile: true, pis: &[pi("CezannePI-FP6", "1.0.1.1b", "2024-12-27")] },
            Row { cpus: MENDOCINO, mobile: true, pis: &[pi("MendocinoPI-FT6", "1.0.0.7b", "2025-01-07")] },
            Row { cpus: REMBRANDT, mobile: true, pis: &[pi("RembrandtPI-FP7", "1.0.0.Bb", "2024-12-26")] },
            Row { cpus: PHOENIX, mobile: true, pis: &[pi("PhoenixPI-FP8-FP7", "1.2.0.0", "2024-12-16")] },
            Row { cpus: RAPHAEL, mobile: true, pis: &[pi("DragonRangeFL1", "1.0.0.3g", "2024-12-18")] },
            Row { cpus: STRIX, mobile: true, pis: &[pi("StrixKrackenPI-FP8", "1.1.0.0b", "2025-03-26")] },
            Row { cpus: STRIX_HALO, mobile: true, pis: &[pi("StrixHaloPI-FP11", "1.0.0.1", "2025-03-20")] },
            Row { cpus: GRANITE, mobile: true, pis: &[pi("FireRangeFL1PI", "1.0.0.0a", "2025-04-23")] },
        ],
    },
];

/// One spelling for a PI program: AMD and board makers write "ComboAm5PI" / "ComboAM5PI" and
/// "Picasso-FP5" / "PicassoPI-FP5". Lower case, letters and digits, every "pi" dropped (also inside
/// "picasso", which is harmless because both sides go through this).
fn program_key(p: &str) -> String {
    p.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().replace("pi", "")
}

/// "1.2.0.3c" -> ([1, 2, 0], 3, "c"): the branch, then one hex digit and an optional patch suffix
/// ("1.2.0.Cc", "1.0.0.Ba", "1.2.0.EX"). None for anything else.
fn pi_version(v: &str) -> Option<([u32; 3], u32, String)> {
    let p: Vec<&str> = v.trim().trim_end_matches('.').split('.').collect();
    if p.len() != 4 {
        return None;
    }
    let branch = [p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?];
    let mut last = p[3].chars();
    let digit = last.next()?.to_digit(16)?;
    let patch = last.as_str().to_ascii_lowercase();
    patch.chars().all(|c| c.is_ascii_alphabetic()).then_some((branch, digit, patch))
}

/// SMBIOS "09/03/2026" (or already "2026-09-03") -> a date.
pub fn bios_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    NaiveDate::parse_from_str(s, "%m/%d/%Y").or_else(|_| NaiveDate::parse_from_str(s, "%Y-%m-%d")).ok()
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// Does this BIOS have the fix? `agesa` is `Board.agesa` ("ComboAm5PI 1.3.0.1d", may be empty).
/// By version when the BIOS's AGESA belongs to a branch AMD lists, or to a newer branch than all of
/// them (and the BIOS is no older than the fix); otherwise by date, where only "older than the fix"
/// is certain.
fn judge(pis: &[Pi], agesa: &str, bios: Option<NaiveDate>) -> (&'static str, String) {
    let earliest = pis.iter().filter_map(|p| date(p.date)).min();
    if let Some((prog, ver)) = agesa.trim().rsplit_once(' ') {
        if let Some(have) = pi_version(ver) {
            let same: Vec<(&Pi, ([u32; 3], u32, String))> = pis.iter().filter(|p| program_key(p.program) == program_key(prog)).filter_map(|p| pi_version(p.version).map(|v| (p, v))).collect();
            if let Some((p, fix)) = same.iter().find(|(_, v)| v.0 == have.0) {
                let ok = (have.0, have.1, &have.2).cmp(&(fix.0, fix.1, &fix.2)) != Ordering::Less;
                return if ok {
                    ("fixed", tr!("AGESA {have} 不低于 AMD 的修复版 {fix}", have = ver, fix = p.version))
                } else {
                    ("missing", tr!("AGESA {have} 低于 AMD 的修复版 {fix}", have = ver, fix = p.version))
                };
            }
            if !same.is_empty() && same.iter().all(|(_, v)| v.0 < have.0) && bios.zip(earliest).is_some_and(|(b, e)| b >= e) {
                return ("fixed", tr!("AGESA {have} 是 AMD 修复版之后的新分支", have = ver));
            }
        }
    }
    match (bios, earliest) {
        (Some(b), Some(e)) if b < e => ("missing", tr!("BIOS 日期 {bios} 早于 AMD 发布修复的日期 {fixed}", bios = b.format("%Y-%m-%d"), fixed = e.format("%Y-%m-%d"))),
        (Some(_), Some(_)) if agesa.trim().is_empty() => ("unknown", tr!("BIOS 晚于 AMD 发布修复的日期，但它没有写出 AGESA 版本，没法确认是否已包含")),
        (Some(_), Some(_)) => ("unknown", tr!("AGESA {agesa} 不在 AMD 列出的修复版本里，BIOS 又晚于修复发布的日期，没法确认", agesa = agesa.trim())),
        _ => ("unknown", tr!("BIOS 没有写日期，没法对照")),
    }
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

/// The fixes this processor needs from its BIOS, and whether this BIOS has them.
pub fn fixes(cpu: &Cpu, board: &Board) -> Vec<Fix> {
    let mut out = Vec::new();
    let bios = bios_date(&board.bios_date);
    if cpu.vendor.contains("AMD") {
        for b in BULLETINS {
            let Some(row) = b.rows.iter().find(|r| r.mobile == cpu.mobile && r.cpus.contains(&(cpu.family, cpu.model))) else { continue };
            let (state, why) = judge(row.pis, &board.agesa, bios);
            out.push(Fix {
                id: b.id.into(),
                name: crate::i18n::t(b.name),
                cve: b.cve.into(),
                severity: b.severity.into(),
                fixed_in: row.pis.iter().map(|p| FixedIn { what: format!("{} {}", p.program, p.version), date: p.date.into() }).collect(),
                state: state.into(),
                why,
                url: format!("https://www.amd.com/en/resources/product-security/bulletin/{}.html", b.id.to_ascii_lowercase()),
            });
        }
    }
    // Intel 13th/14th-gen desktop (Raptor Lake die): the Vmin-shift fix is microcode in the BIOS,
    // 0x12B and then 0x12F (the same facts as the tip in tips.rs)
    if cpu.vendor.contains("Intel") && cpu.family == 6 && cpu.model == 0xB7 && !cpu.mobile {
        let (state, why) = match hex(&cpu.microcode) {
            Some(v) if v >= 0x12F => ("fixed", tr!("微码 {mc} 已包含 Intel 的修复", mc = cpu.microcode)),
            Some(_) => ("missing", tr!("微码 {mc} 低于 Intel 的修复版 0x12F", mc = cpu.microcode)),
            None => ("unknown", tr!("读不到微码版本")),
        };
        out.push(Fix {
            id: "INTEL-VMIN".into(),
            name: tr!("13/14 代酷睿电压过高损坏（Vmin Shift）"),
            cve: String::new(),
            severity: "high".into(),
            fixed_in: vec![FixedIn { what: tr!("微码 {mc}", mc = "0x12F"), date: String::new() }],
            state: state.into(),
            why,
            url: String::new(),
        });
    }
    out
}

// ------------------------------------------------------------------ Windows' firmware records

/// The system firmware's entry in the EFI System Resource Table, as Windows copies it to the
/// registry (`HKLM\HARDWARE\UEFI\ESRT\{guid}`, Type 1 = system firmware). Readable without admin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Esrt {
    /// lower case, no braces
    pub guid: String,
    pub version: u32,
    pub lowest: u32,
    pub last_version: u32,
    pub last_status: u32,
}

pub fn esrt_system() -> Option<Esrt> {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\UEFI\ESRT").ok()?;
    for name in root.enum_keys().flatten() {
        let Ok(k) = root.open_subkey(&name) else { continue };
        let get = |n: &str| k.get_value::<u32, _>(n).unwrap_or(0);
        if get("Type") != 1 {
            continue;
        }
        let guid = name.trim_matches(['{', '}']).to_ascii_lowercase();
        if guid.len() != 36 {
            continue;
        }
        return Some(Esrt { guid, version: get("Version"), lowest: get("LowestSupportedVersion"), last_version: get("LastAttemptVersion"), last_status: get("LastAttemptStatus") });
    }
    None
}

/// UEFI's LAST_ATTEMPT_STATUS codes, as the user can act on them.
fn attempt_text(e: &Esrt) -> String {
    if e.last_status == 0 {
        return String::new();
    }
    let why = match e.last_status {
        1 => tr!("固件没有接受这次更新"),
        2 => tr!("固件的空间或内存不够"),
        3 => tr!("版本不对（比现在的旧，或者不适用于这台电脑）"),
        4 => tr!("更新文件的格式不对"),
        5 => tr!("签名校验没有通过"),
        6 => tr!("更新时没插电源"),
        7 => tr!("电池电量不够"),
        s => tr!("状态码 {s}", s),
    };
    tr!("Windows 上次更新 BIOS（固件版本 {v}）没有成功：{why}", v = e.last_version, why)
}

/// The board maker's own BIOS flash tool (in the BIOS setup, from a FAT32 USB stick).
fn flash_tool(board: &Board) -> &'static str {
    if board.laptop {
        return "";
    }
    let m = board.maker.to_ascii_lowercase();
    if m.contains("micro-star") || m.contains("msi") {
        "M-Flash"
    } else if m.contains("asus") {
        "EZ Flash"
    } else if m.contains("gigabyte") {
        "Q-Flash"
    } else if m.contains("asrock") {
        "Instant Flash"
    } else {
        ""
    }
}

pub fn firmware(cpu: &Cpu, board: &Board, sm: &[Sm]) -> Firmware {
    let d = bios_date(&board.bios_date);
    let esrt = esrt_system().unwrap_or_default();
    let (sys_maker, sys_model) = crate::hw::system_id(sm);
    let (site_label, site_url, model, brand_pc) = match crate::drivers::board_link(&board.maker, &sys_maker) {
        Some((label, url, brand_pc)) => (label, url.to_string(), if brand_pc { sys_model } else { board.product.clone() }, brand_pc),
        None => Default::default(),
    };
    Firmware {
        date: d.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
        age_days: d.map(|d| (chrono::Local::now().date_naive() - d).num_days().max(0)).unwrap_or(-1),
        fixes: fixes(cpu, board),
        last_attempt: attempt_text(&esrt),
        esrt_guid: esrt.guid,
        esrt_version: esrt.version,
        flash_tool: flash_tool(board).into(),
        site_label,
        site_url,
        model,
        brand_pc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amd(family: u32, model: u32, mobile: bool) -> Cpu {
        Cpu { vendor: "AuthenticAMD".into(), family, model, mobile, ..Default::default() }
    }

    fn board(agesa: &str, date: &str) -> Board {
        Board { agesa: agesa.into(), bios_date: date.into(), ..Default::default() }
    }

    fn states(f: &[Fix]) -> Vec<(&str, &str)> {
        f.iter().map(|x| (x.id.as_str(), x.state.as_str())).collect()
    }

    #[test]
    fn agesa_from_smbios() {
        // MSI B850M POWER, SMBIOS type 40 (2026-12-17)
        assert_eq!(crate::hw::agesa_text("AGESA!V9 ComboAm5PI 1.3.0.1d").as_deref(), Some("ComboAm5PI 1.3.0.1d"));
        assert_eq!(crate::hw::agesa_text("AGESA V9 CezannePI-FP6 1.0.1.1").as_deref(), Some("CezannePI-FP6 1.0.1.1"));
        assert_eq!(crate::hw::agesa_text("AGESA!V9 ComboAm4v2PI 1.2.0.Cc").as_deref(), Some("ComboAm4v2PI 1.2.0.Cc"));
        assert_eq!(crate::hw::agesa_text("To be filled by O.E.M."), None);
        assert_eq!(crate::hw::agesa_text("AGESA!V9"), None);
    }

    #[test]
    fn pi_versions_and_programs() {
        assert_eq!(pi_version("1.2.0.3c"), Some(([1, 2, 0], 3, "c".into())));
        assert_eq!(pi_version("1.2.0.Cc"), Some(([1, 2, 0], 12, "c".into())));
        assert_eq!(pi_version("1.0.0.3e."), Some(([1, 0, 0], 3, "e".into())));
        assert_eq!(pi_version("1.2.0"), None);
        assert!(pi_version("1.2.0.9") < pi_version("1.2.0.A"));
        assert!(pi_version("1.2.0.3") < pi_version("1.2.0.3c"));
        assert_eq!(program_key("ComboAm5PI"), program_key("ComboAM5PI"));
        assert_eq!(program_key("Picasso-FP5"), program_key("PicassoPI-FP5"));
        assert_ne!(program_key("ComboAM4PI"), program_key("ComboAM4v2PI"));
    }

    #[test]
    fn this_8700g() {
        // Ryzen 7 8700G (Phoenix, family 19h model 75h) on the MSI B850M POWER, BIOS 1.A3A
        let f = fixes(&amd(0x19, 0x75, false), &board("ComboAm5PI 1.3.0.1d", "09/03/2026"));
        assert_eq!(states(&f), [("AMD-SB-7014", "fixed"), ("AMD-SB-7033", "fixed")]);
        assert!(f[0].why.contains("1.3.0.1d"), "{}", f[0].why);
        assert_eq!(f[1].fixed_in.len(), 2);
    }

    #[test]
    fn same_branch_is_compared_by_version() {
        let phoenix = amd(0x19, 0x75, false);
        // 1.2.0.0 is below both fixes on its branch
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.2.0.0", "06/01/2024"))), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        // 1.2.0.2b: Sinkclose fixed (1.2.0.1), EntrySign not yet (1.2.0.3), whatever the date says
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.2.0.2b", "12/20/2024"))), [("AMD-SB-7014", "fixed"), ("AMD-SB-7033", "missing")]);
        // the 1.1.0 branch: EntrySign's 1.1.0.3c is listed; Sinkclose names only 1.2.0.1, so the
        // date decides, and a 2025 BIOS can't be called fixed or missing
        assert_eq!(states(&fixes(&phoenix, &board("ComboAm5PI 1.1.0.3c", "02/10/2025"))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "fixed")]);
    }

    #[test]
    fn newer_branch_needs_a_date_after_the_fix() {
        let granite = amd(0x1A, 0x44, false);
        assert_eq!(states(&fixes(&granite, &board("ComboAm5PI 1.3.0.0", "05/01/2025"))), [("AMD-SB-7033", "fixed")]);
        // a newer branch but a BIOS from before the fix: not trusted
        assert_eq!(states(&fixes(&granite, &board("ComboAm5PI 1.3.0.0", "01/01/2025"))), [("AMD-SB-7033", "missing")]);
    }

    #[test]
    fn by_date_without_agesa() {
        // Raphael desktop, an old BIOS that names no AGESA
        assert_eq!(states(&fixes(&amd(0x19, 0x61, false), &board("", "10/01/2023"))), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        // the same die in a laptop is Dragon Range, with its own firmware
        let f = fixes(&amd(0x19, 0x61, true), &board("", "08/15/2024"));
        assert_eq!(states(&f), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "missing")]);
        assert_eq!(f[0].fixed_in[0].what, "DragonRangeFL1 1.0.0.3e");
        // Ryzen 9 5980HX laptop (Cezanne FP6): a December 2024 BIOS is after Sinkclose, before EntrySign
        assert_eq!(states(&fixes(&amd(0x19, 0x50, true), &board("", "12/01/2024"))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "missing")]);
        // no date at all
        assert_eq!(states(&fixes(&amd(0x19, 0x21, false), &board("", ""))), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
    }

    #[test]
    fn only_the_same_program_is_compared() {
        // Matisse on a ComboAM4v2PI board: compared with that program's fix (1.2.0.Cc), not ComboAM4PI's
        let f = fixes(&amd(0x17, 0x71, false), &board("ComboAM4v2PI 1.2.0.B", "03/01/2024"));
        assert_eq!(states(&f), [("AMD-SB-7014", "missing"), ("AMD-SB-7033", "missing")]);
        assert!(f[0].why.contains("1.2.0.Cc"), "{}", f[0].why);
        // Vermeer's fixes are all ComboAM4v2PI: a ComboAM4PI BIOS goes by its date
        let f = fixes(&amd(0x19, 0x21, false), &board("ComboAM4PI 1.0.0.9", "03/01/2025"));
        assert_eq!(states(&f), [("AMD-SB-7014", "unknown"), ("AMD-SB-7033", "unknown")]);
    }

    #[test]
    fn intel_and_unknown_processors() {
        let mut i = Cpu { vendor: "GenuineIntel".into(), family: 6, model: 0xB7, microcode: "0x12B".into(), ..Default::default() };
        assert_eq!(states(&fixes(&i, &board("", "01/01/2025"))), [("INTEL-VMIN", "missing")]);
        i.microcode = "0x12F".into();
        assert_eq!(states(&fixes(&i, &board("", "01/01/2025"))), [("INTEL-VMIN", "fixed")]);
        i.mobile = true;
        assert!(fixes(&i, &board("", "01/01/2025")).is_empty());
        // a model the bulletins don't list
        assert!(fixes(&amd(0x1A, 0x99, false), &board("", "01/01/2025")).is_empty());
    }

    #[test]
    fn esrt_failures_say_why() {
        assert_eq!(attempt_text(&Esrt { last_status: 0, ..Default::default() }), "");
        let t = attempt_text(&Esrt { last_version: 402, last_status: 6, ..Default::default() });
        assert!(t.contains("402") && t.contains("没插电源"), "{t}");
    }

    #[test]
    fn dates() {
        assert_eq!(bios_date("09/03/2026"), NaiveDate::from_ymd_opt(2026, 9, 3));
        assert_eq!(bios_date("2026-09-03"), NaiveDate::from_ymd_opt(2026, 9, 3));
        assert_eq!(bios_date(""), None);
    }
}

#[cfg(test)]
mod live {
    /// Prints what the BIOS card and the tips get on this PC.
    /// `cargo test --lib live_bios -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bios() {
        let sm = crate::hw::smbios();
        let cpu = crate::hw::cpu(&sm);
        let h = crate::hw::info();
        println!("cpu {} family {:#x} model {:#x} mobile {} microcode {}", cpu.name, cpu.family, cpu.model, cpu.mobile, cpu.microcode);
        println!("board {} {} | BIOS {} {} {} | AGESA {:?}", h.board.maker, h.board.product, h.board.bios_vendor, h.board.bios_version, h.board.bios_date, h.board.agesa);
        println!("esrt {:?}", super::esrt_system());
        println!("{:#?}", h.bios);
    }
}
