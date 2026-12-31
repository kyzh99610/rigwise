//! Hardware errors Windows recorded (WHEA-Logger events in the System log, readable without admin
//! rights): fatal errors the firmware reported at the next start after a hang or reset, machine
//! checks by processor core, PCI Express errors by port and the device behind it, memory errors.
//! Reads only. Decodes the language-independent parts (EventData fields, the CPER record in
//! RawData, MCA error codes), never the translated message text.

use crate::util;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Serialize, Clone, Debug, Default)]
pub struct HwErrors {
    /// days looked back
    pub days: u32,
    /// fatal errors the firmware reported at the following start: the PC hung or reset before
    /// Windows could write anything (a BERT boot error record)
    pub boot: u32,
    /// local time of the newest of those
    pub boot_last: String,
    /// the other errors by kind and place, fatal first, then the most frequent
    pub groups: Vec<ErrGroup>,
    /// Windows had more events than were read (`MAX_EVENTS`, newest first): the counts are lower
    /// bounds and the oldest days are missing
    pub truncated: bool,
    /// why the event log couldn't be read ("" = read)
    pub error: String,
}

/// How many WHEA-Logger events are read at most. A flaky PCIe link logs corrected errors by the
/// thousand; 500 was too few for the 9950X's riser (HWiNFO counted 65535 receiver errors there).
const MAX_EVENTS: usize = 3000;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct ErrGroup {
    /// "cpu" / "pcie" / "memory" / "other"
    pub kind: &'static str,
    pub fatal: bool,
    pub count: u32,
    /// local time of the newest
    pub last: String,
    /// where, translated ("P 核 2", "NVIDIA GeForce RTX 5070 所在的 PCIe 插槽" …); empty when unknown
    pub place: String,
    /// what, translated ("内部奇偶校验错误", "重传超时" …)
    pub what: String,
    /// PCIe: the bus of the device the error is about (the one behind the port), to match it with a
    /// graphics card
    #[serde(skip)]
    pub dev_bus: Option<u32>,
    /// the newest error happened after Windows last started, i.e. with the link settings in use now
    #[serde(skip)]
    pub since_boot: bool,
    #[serde(skip)]
    pub(crate) newest: Option<DateTime<Utc>>,
}

impl HwErrors {
    pub fn count(&self, kind: &str, fatal: bool) -> u32 {
        self.groups.iter().filter(|g| g.kind == kind && g.fatal == fatal).map(|g| g.count).sum()
    }
}

// CPER (UEFI spec, appendix N) GUIDs, lower case
const NOTIFY_BOOT: &str = "3d61a466-ab40-409a-a698-f362d464b38f";
const SEC_PROC_GENERIC: &str = "9876ccad-47b4-4bdb-b65e-16f193c4f3db";
const SEC_PROC_X86: &str = "dc3ea0b0-a144-4797-b95b-53fa242b6e1d";
const SEC_XPF_MCA: &str = "8a1e1d01-42f9-4557-9c33-565e5cc3f7e8";
const SEC_MEMORY: &str = "a5bc1114-6f64-4ede-b863-3e83ed7c83b1";
const SEC_MEMORY2: &str = "61ec04fc-48e6-d813-25c9-8daa44750b12";
const SEC_PCIE: &str = "d995e954-bbc1-430f-ad91-b44dcb3c6f35";

/// `Kind::Pcie` bus when the record doesn't say where
const NOWHERE: u32 = u32::MAX;

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Boot,
    /// `unit`: the AMD block that reported it (tk! key), from the record's MCA_IPID
    Cpu { apic: Option<u32>, code: u16, unit: Option<&'static str> },
    Pcie { bus: u32, dev: u32, func: u32, endpoint: bool, corr: u32, uncorr: u32 },
    Memory,
    Other,
}

#[derive(Debug, Clone)]
struct Ev {
    fatal: bool,
    time: Option<DateTime<Utc>>,
    kind: Kind,
}

/// The WHEA-Logger events of the last `days` days.
pub fn scan(days: u32) -> HwErrors {
    let ms = days as u64 * 86_400_000;
    let q = format!("/q:*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and TimeCreated[timediff(@SystemTime) <= {ms}]]]");
    let mut out = HwErrors { days, ..Default::default() };
    let count = format!("/c:{MAX_EVENTS}");
    let o = match util::run("wevtutil", &["qe", "System", &q, "/f:xml", "/rd:true", &count], Duration::from_secs(45)) {
        Ok(o) if o.timed_out => {
            out.error = tr!("Windows 的事件日志 45 秒内没有读完");
            return out;
        }
        Ok(o) if o.ok() => o,
        Ok(o) => {
            out.error = tr!("读不了 Windows 的事件日志：{e}", e = o.stderr.trim().lines().next().unwrap_or("").to_string());
            return out;
        }
        Err(e) => {
            out.error = tr!("读不了 Windows 的事件日志：{e}", e);
            return out;
        }
    };
    out.truncated = o.stdout.matches("<Event ").count() >= MAX_EVENTS;
    let evs = parse(&o.stdout);
    let apics = if evs.iter().any(|e| matches!(e.kind, Kind::Cpu { apic: Some(_), .. })) { apic_names() } else { HashMap::new() };
    group(&evs, &mut out, &apics, &mut |b, d, f| pci_names(b, d, f));
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let boot = Utc::now() - chrono::Duration::milliseconds(up as i64);
    for g in &mut out.groups {
        g.since_boot = g.newest.is_some_and(|t| t >= boot);
    }
    out
}

fn local(t: Option<DateTime<Utc>>) -> String {
    t.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// What `pci_names` finds at a bus/device/function: its name, the first device behind it (for a
/// port) and that device's bus.
type PciNames = (Option<String>, Option<String>, Option<u32>);

fn group(evs: &[Ev], out: &mut HwErrors, apics: &HashMap<u32, String>, pci: &mut dyn FnMut(u32, u32, u32) -> PciNames) {
    let mut by: Vec<(String, ErrGroup, Option<DateTime<Utc>>, u32, u32)> = vec![]; // key, group, newest, PCIe bits
    // one device lookup per address, failed ones included: up to 3000 events of one flaky port
    // would otherwise walk every PCI device 3000 times (0.8.18 review)
    let mut names: HashMap<(u32, u32, u32), PciNames> = HashMap::new();
    for e in evs {
        let mut dev_bus = None;
        let (key, kind, place, what): (String, &'static str, String, String) = match &e.kind {
            Kind::Boot => {
                out.boot += 1;
                if out.boot_last.is_empty() {
                    out.boot_last = local(e.time);
                }
                continue;
            }
            Kind::Cpu { apic, code, unit } => {
                let place = apic.map(|a| apics.get(&a).cloned().unwrap_or_else(|| tr!("逻辑处理器（APIC {a}）", a))).unwrap_or_default();
                let what = match unit {
                    Some(u) => tr!("{what}，出在{unit}", what = mca_text(*code), unit = crate::i18n::t(u)),
                    None => mca_text(*code),
                };
                // by core: both threads of one core share its caches and name
                (format!("cpu|{place}|{code}|{}", unit.unwrap_or("")), "cpu", place, what)
            }
            Kind::Pcie { bus, dev, func, endpoint, .. } => {
                let (me, kid, kid_bus) = if *bus == NOWHERE { (None, None, None) } else { names.entry((*bus, *dev, *func)).or_insert_with(|| pci(*bus, *dev, *func)).clone() };
                if *bus != NOWHERE {
                    dev_bus = if *endpoint { Some(*bus) } else { kid_bus };
                }
                let place = match (endpoint, me, kid) {
                    (false, _, Some(k)) => tr!("{device} 所在的 PCIe 插槽", device = k),
                    (_, Some(m), _) => tr!("PCIe 设备：{device}", device = m),
                    _ if *bus == NOWHERE => String::new(),
                    _ => tr!("PCIe 端口 {bus}:{dev}.{func}", bus = bus, dev = dev, func = func),
                };
                (format!("pcie|{bus}|{dev}|{func}"), "pcie", place, String::new())
            }
            Kind::Memory => ("memory".into(), "memory", String::new(), tr!("内存错误")),
            Kind::Other => ("other".into(), "other", String::new(), tr!("其他硬件错误")),
        };
        let key = format!("{key}|{}", e.fatal);
        let (corr, uncorr) = match e.kind {
            Kind::Pcie { corr, uncorr, .. } => (corr, uncorr),
            _ => (0, 0),
        };
        match by.iter_mut().find(|x| x.0 == key) {
            Some(x) => {
                x.1.count += 1;
                x.3 |= corr;
                x.4 |= uncorr;
                if x.2.is_none() || e.time > x.2 {
                    x.2 = e.time;
                }
            }
            None => by.push((key, ErrGroup { kind, fatal: e.fatal, count: 1, place, what, dev_bus, ..Default::default() }, e.time, corr, uncorr)),
        }
    }
    for (_, mut g, newest, corr, uncorr) in by {
        g.last = local(newest);
        g.newest = newest;
        if g.kind == "pcie" {
            g.what = pcie_text(corr, uncorr);
        }
        out.groups.push(g);
    }
    out.groups.sort_by(|a, b| b.fatal.cmp(&a.fatal).then(b.count.cmp(&a.count)));
}

// ------------------------------------------------------------------ parsing

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn tag(ev: &str, name: &str) -> Option<String> {
    let r = ev.split(&format!("<{name}")).nth(1)?;
    let r = r.split_once('>')?.1;
    Some(r.split('<').next().unwrap_or("").trim().to_string())
}

/// `<Data Name='X'>value</Data>` and `<Data Name='X'/>` of one event
fn fields(ev: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for part in ev.split("<Data Name='").skip(1) {
        let Some((name, rest)) = part.split_once('\'') else { continue };
        let value = if rest.starts_with("/>") { "" } else { rest.strip_prefix('>').and_then(|r| r.split("</Data>").next()).unwrap_or("") };
        m.insert(name.to_string(), unescape(value.trim()));
    }
    m
}

fn num(s: &str) -> Option<u64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn hex_bytes(s: &str) -> Vec<u8> {
    let s = s.trim().as_bytes();
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(std::str::from_utf8(&s[2 * i..2 * i + 2]).ok()?, 16).ok()).collect()
}

fn guid(b: &[u8]) -> String {
    if b.len() < 16 {
        return String::new();
    }
    format!(
        "{:08x}-{:04x}-{:04x}-{}-{}",
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        b[8..10].iter().map(|x| format!("{x:02x}")).collect::<String>(),
        b[10..16].iter().map(|x| format!("{x:02x}")).collect::<String>()
    )
}

struct Cper {
    /// 0 recoverable, 1 fatal, 2 corrected, 3 informational
    severity: u32,
    notify: String,
    sections: Vec<String>,
}

/// A UEFI Common Platform Error Record: header (128 bytes), then 72-byte section descriptors.
fn cper(b: &[u8]) -> Option<Cper> {
    if b.len() < 128 || &b[..4] != b"CPER" {
        return None;
    }
    let n = u16::from_le_bytes([b[10], b[11]]) as usize;
    let severity = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    let sections = (0..n.min(32)).filter_map(|i| b.get(128 + 72 * i + 16..128 + 72 * i + 32).map(guid)).collect();
    Some(Cper { severity, notify: guid(&b[80..96]), sections })
}

/// The AMD block whose Scalable MCA bank reported the error, from MCA_IPID: HWID (bits 43:32) and
/// McaType (bits 63:48), the pairs of Linux's `smca_hwid_mcatypes` (arch/x86/kernel/cpu/mce/amd.c).
/// The bank number alone can't say: SMCA assigns banks per model. On AMD, Windows copies IPID into
/// the XPF MCA section as the first extended register (WHEA_AMD_EXTENDED_REGISTERS: IPID, SYND,
/// CONFIG, DESTAT, DEADDR, MISC1–4, RasCap). Section layout (packed): CpuVendor at 4 (2 = AMD),
/// BankNumber 36, Status 40, ExtendedRegisterCount 64, ApicId 68, ExtendedRegisters from 72.
/// On the 8700G test PC, four corrected errors on core 7 (bank 3, MciStat 0x9820000000010150)
/// carry IPID 0x000300B0_200E9700: HWID 0xB0, McaType 3 = the decode unit (it holds the op cache,
/// so the MCA code's "L0 instruction read" fits). Linux dropped its per-code descriptions of the
/// extended error code (bits 21:16) because they differ between families, so neither is named.
fn amd_unit(raw: &[u8]) -> Option<&'static str> {
    if raw.len() < 128 || &raw[..4] != b"CPER" {
        return None;
    }
    let u32_at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let n = u16::from_le_bytes([raw[10], raw[11]]) as usize;
    let sec = (0..n.min(32)).find_map(|i| {
        let d = 128 + 72 * i;
        if raw.get(d + 16..d + 32).map(guid).as_deref() != Some(SEC_XPF_MCA) {
            return None;
        }
        let (off, len) = (u32_at(raw, d)? as usize, u32_at(raw, d + 4)? as usize);
        raw.get(off..off.checked_add(len)?)
    })?;
    if u32_at(sec, 4)? != 2 || u32_at(sec, 64)? == 0 {
        return None;
    }
    let ipid = u64::from_le_bytes(sec.get(72..80)?.try_into().ok()?);
    Some(match ((ipid >> 32) & 0xFFF, ipid >> 48) {
        (0xB0, 0x0 | 0x10) => tk!("加载/存储单元"),
        (0xB0, 0x1) => tk!("取指单元"),
        (0xB0, 0x2) => tk!("二级缓存"),
        (0xB0, 0x3) => tk!("解码单元"),
        (0xB0, 0x5) => tk!("执行单元"),
        (0xB0, 0x6) => tk!("浮点单元"),
        (0xB0, 0x7) => tk!("三级缓存"),
        (0x96, 0x0 | 0x1) => tk!("内存控制器"),
        (0x2E, 0x0 | 0x1 | 0x2 | 0x4) => tk!("Infinity Fabric 互连"),
        (0x46, 0x0 | 0x1) => tk!("PCIe 控制器"),
        _ => return None,
    })
}

fn classify(id: u32, level: u32, f: &HashMap<String, String>, raw: &[u8]) -> (Kind, bool) {
    let c = cper(raw);
    let fatal = level == 1 || level == 2 || c.as_ref().is_some_and(|c| c.severity == 1);
    if c.as_ref().is_some_and(|c| c.notify == NOTIFY_BOOT) {
        return (Kind::Boot, true);
    }
    if f.contains_key("MciStat") || f.contains_key("ApicId") {
        let apic = f.get("ApicId").and_then(|v| num(v)).map(|v| v as u32);
        let code = f.get("MciStat").and_then(|v| num(v)).map(|v| v as u16).unwrap_or(0);
        return (Kind::Cpu { apic, code, unit: amd_unit(raw) }, fatal);
    }
    if f.contains_key("Bus") && f.contains_key("Device") && f.contains_key("Function") {
        let g = |k: &str| f.get(k).and_then(|v| num(v)).unwrap_or(0) as u32;
        // PortType 0 / 1: an endpoint reports its own error; root and downstream ports report for the device behind them
        let endpoint = matches!(f.get("PortType").and_then(|v| num(v)), Some(0 | 1));
        return (Kind::Pcie { bus: g("Bus"), dev: g("Device"), func: g("Function"), endpoint, corr: g("CorrectableErrorStatus"), uncorr: g("UncorrectableErrorStatus") }, fatal);
    }
    if let Some(c) = c {
        let has = |g: &str| c.sections.iter().any(|s| s == g);
        if has(SEC_PROC_GENERIC) || has(SEC_PROC_X86) || has(SEC_XPF_MCA) {
            return (Kind::Cpu { apic: None, code: 0, unit: amd_unit(raw) }, fatal);
        }
        if has(SEC_PCIE) {
            return (Kind::Pcie { bus: NOWHERE, dev: 0, func: 0, endpoint: true, corr: 0, uncorr: 0 }, fatal);
        }
        if has(SEC_MEMORY) || has(SEC_MEMORY2) {
            return (Kind::Memory, fatal);
        }
    }
    // last, WHEA-Logger's own event IDs
    match id {
        17 | 20 => (Kind::Pcie { bus: NOWHERE, dev: 0, func: 0, endpoint: true, corr: 0, uncorr: 0 }, fatal),
        18 | 19 => (Kind::Cpu { apic: None, code: 0, unit: None }, fatal),
        47 => (Kind::Memory, fatal),
        _ => (Kind::Other, fatal),
    }
}

/// How many of these events (wevtutil /f:xml, newest first) are fatal errors, and the newest one's time.
pub(crate) fn fatal(xml: &str) -> (usize, Option<DateTime<Utc>>) {
    let evs: Vec<Ev> = parse(xml).into_iter().filter(|e| e.fatal).collect();
    (evs.len(), evs.iter().filter_map(|e| e.time).max())
}

/// wevtutil /f:xml output, newest first
fn parse(xml: &str) -> Vec<Ev> {
    xml.split("<Event ")
        .skip(1)
        .map(|ev| {
            let id = tag(ev, "EventID").and_then(|v| v.parse().ok()).unwrap_or(0);
            let level = tag(ev, "Level").and_then(|v| v.parse().ok()).unwrap_or(3);
            let f = fields(ev);
            let raw = f.get("RawData").map(|h| hex_bytes(h)).unwrap_or_default();
            let (kind, fatal) = classify(id, level, &f, &raw);
            let time = ev
                .split("SystemTime='")
                .nth(1)
                .and_then(|r| r.get(..19))
                .and_then(|x| chrono::NaiveDateTime::parse_from_str(x, "%Y-%m-%dT%H:%M:%S").ok())
                .map(|t| t.and_utc());
            Ev { fatal, time, kind }
        })
        .collect()
}

// ------------------------------------------------------------------ meaning

/// The MCA error code (IA32_MCi_STATUS bits 15:0, same encoding on AMD), Intel SDM vol. 3B 16.9.
fn mca_text(code: u16) -> String {
    let c = code & 0xEFFF; // bit 12 only says whether corrections were filtered
    match c {
        0x0001 => tr!("未分类的内部错误"),
        0x0002 => tr!("微码 ROM 校验错误"),
        0x0003 => tr!("外部错误"),
        0x0004 => tr!("FRC 错误"),
        0x0005 => tr!("内部奇偶校验错误"),
        0x0006 => tr!("SMM 访问违规"),
        0x0400 => tr!("内部计时器错误（处理器内部超时）"),
        0x0E0B => tr!("I/O 错误"),
        _ if c & 0xFC00 == 0x0400 => tr!("未分类的内部错误"),
        _ if c & 0xFFFC == 0x000C || c & 0xFF00 == 0x0100 => tr!("缓存错误"),
        _ if c & 0xFFF0 == 0x0010 => tr!("TLB（地址转换缓存）错误"),
        _ if c & 0xFF80 == 0x0080 => tr!("内存控制器错误"),
        _ if c & 0xF800 == 0x0800 => tr!("总线 / 互连错误"),
        _ => tr!("处理器错误"),
    }
}

/// The PCIe AER status bits that are set, in words.
fn pcie_text(corr: u32, uncorr: u32) -> String {
    let mut v: Vec<String> = vec![];
    for (bit, name) in [
        (0, tr!("接收错误")),
        (6, tr!("数据包损坏（Bad TLP）")),
        (7, tr!("链路包损坏（Bad DLLP）")),
        (8, tr!("重传次数用尽")),
        (12, tr!("重传超时")),
        (13, tr!("非致命提示错误")),
        (14, tr!("内部错误（已纠正）")),
    ] {
        if corr >> bit & 1 == 1 {
            v.push(name);
        }
    }
    for (bit, name) in [
        (4, tr!("数据链路协议错误")),
        (5, tr!("设备意外断开")),
        (12, tr!("数据包中毒")),
        (14, tr!("完成超时")),
        (15, tr!("完成方中止")),
        (16, tr!("意外完成")),
        (17, tr!("接收溢出")),
        (18, tr!("数据包格式错误")),
        (20, tr!("不支持的请求")),
        (22, tr!("内部错误")),
    ] {
        if uncorr >> bit & 1 == 1 {
            v.push(name);
        }
    }
    if v.is_empty() {
        return tr!("传输错误");
    }
    v.join(tr!("、").as_str())
}

// ------------------------------------------------------------------ where

/// Each logical processor's APIC ID → the core's name as the BIOS shows it ("P 核 2", "E 核 5",
/// "核心 3"), from CPUID on that processor.
fn apic_names() -> HashMap<u32, String> {
    let lps = crate::clock::logical();
    std::thread::spawn(move || {
        let mut ids: Vec<(u32, crate::clock::Lp)> = vec![];
        for lp in lps {
            if !crate::clock::pin(&lp) {
                continue;
            }
            #[cfg(target_arch = "x86_64")]
            let apic = {
                use std::arch::x86_64::{__cpuid, __cpuid_count};
                // leaf 0xB is valid only when its first level reports processors (EBX[15:0])
                if __cpuid(0).eax >= 0xB && __cpuid_count(0xB, 0).ebx & 0xFFFF != 0 {
                    __cpuid_count(0xB, 0).edx
                } else {
                    __cpuid(1).ebx >> 24
                }
            };
            #[cfg(not(target_arch = "x86_64"))]
            let apic = lp.id;
            ids.push((apic, lp));
        }
        name_cores(&ids)
    })
    .join()
    .unwrap_or_default()
}

/// Number the cores within each kind in Windows' core order, from 0 like the BIOS.
fn name_cores(ids: &[(u32, crate::clock::Lp)]) -> HashMap<u32, String> {
    let mut cores: Vec<(u32, String)> = vec![];
    for (_, lp) in ids {
        if !cores.iter().any(|c| c.0 == lp.core) {
            cores.push((lp.core, lp.kind.clone()));
        }
    }
    cores.sort();
    ids.iter()
        .map(|(apic, lp)| {
            let n = cores.iter().filter(|c| c.1 == lp.kind && c.0 < lp.core).count();
            let name = match lp.kind.as_str() {
                "P" => tr!("P 核 {n}", n),
                "E" => tr!("E 核 {n}", n),
                _ => tr!("核心 {n}", n),
            };
            (*apic, name)
        })
        .collect()
}

/// The PCI device at bus/device/function and the first device behind it (for a port), by name, and
/// the bus that device is on.
fn pci_names(bus: u32, dev: u32, func: u32) -> PciNames {
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    let node_name = |inst: u32| -> Option<String> {
        for prop in [di::CM_DRP_FRIENDLYNAME, di::CM_DRP_DEVICEDESC] {
            let mut buf = [0u16; 256];
            let mut len = (buf.len() * 2) as u32;
            if unsafe { di::CM_Get_DevNode_Registry_PropertyW(inst, prop, None, Some(buf.as_mut_ptr() as *mut _), &mut len, 0) } == di::CR_SUCCESS {
                let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    };
    unsafe {
        let Ok(set) = di::SetupDiGetClassDevsW(None, windows::core::w!("PCI"), None, di::DIGCF_PRESENT | di::DIGCF_ALLCLASSES) else { return (None, None, None) };
        let reg = |d: &di::SP_DEVINFO_DATA, p: di::SETUP_DI_REGISTRY_PROPERTY| -> Option<u32> {
            let mut b = [0u8; 4];
            di::SetupDiGetDeviceRegistryPropertyW(set, d, p, None, Some(&mut b), None).ok().map(|_| u32::from_le_bytes(b))
        };
        let mut found = (None, None, None);
        for i in 0..2048 {
            let mut d = di::SP_DEVINFO_DATA { cbSize: std::mem::size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if di::SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            if reg(&d, di::SPDRP_BUSNUMBER) == Some(bus) && reg(&d, di::SPDRP_ADDRESS) == Some(dev << 16 | func) {
                let mut child = 0u32;
                let has_kid = di::CM_Get_Child(&mut child, d.DevInst, 0) == di::CR_SUCCESS;
                let kid_bus = has_kid
                    .then(|| {
                        let mut b = 0u32;
                        let mut len = 4u32;
                        (di::CM_Get_DevNode_Registry_PropertyW(child, di::CM_DRP_BUSNUMBER, None, Some(&mut b as *mut u32 as *mut _), &mut len, 0) == di::CR_SUCCESS).then_some(b)
                    })
                    .flatten();
                found = (node_name(d.DevInst), has_kid.then(|| node_name(child)).flatten(), kid_bus);
                break;
            }
        }
        let _ = di::SetupDiDestroyDeviceInfoList(set);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // WHEA-Logger events as wevtutil prints them (13900KS test PC, 2026-12), shortened
    const XML: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WHEA-Logger'/><EventID>17</EventID><Level>3</Level><TimeCreated SystemTime='2026-12-07T14:54:48.1234567Z'/></System><EventData><Data Name='ErrorSource'>4</Data><Data Name='FRUText'></Data><Data Name='PortType'>4</Data><Data Name='Bus'>0x0</Data><Data Name='Device'>0x1</Data><Data Name='Function'>0x0</Data><Data Name='UncorrectableErrorStatus'>0x0</Data><Data Name='CorrectableErrorStatus'>0x1000</Data><Data Name='PrimaryDeviceName'>PCI\\VEN_8086&amp;DEV_A70D&amp;SUBSYS_86941043&amp;REV_01</Data></EventData></Event>\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WHEA-Logger'/><EventID>17</EventID><Level>3</Level><TimeCreated SystemTime='2026-12-01T10:00:00.0000000Z'/></System><EventData><Data Name='PortType'>4</Data><Data Name='Bus'>0x0</Data><Data Name='Device'>0x1</Data><Data Name='Function'>0x0</Data><Data Name='UncorrectableErrorStatus'>0x0</Data><Data Name='CorrectableErrorStatus'>0x1</Data></EventData></Event>\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WHEA-Logger'/><EventID>19</EventID><Level>3</Level><TimeCreated SystemTime='2026-12-04T00:16:20.0000000Z'/></System><EventData><Data Name='ErrorSource'>1</Data><Data Name='ApicId'>17</Data><Data Name='MCABank'>0</Data><Data Name='MciStat'>0x8000004000050005</Data><Data Name='ErrorType'>12</Data></EventData></Event>\
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-WHEA-Logger'/><EventID>1</EventID><Level>2</Level><TimeCreated SystemTime='2026-12-13T00:13:20.0000000Z'/></System><EventData><Data Name='Length'>200</Data><Data Name='RawData'>BOOTRECORD</Data></EventData></Event>";

    /// a CPER header with one firmware-error-record-reference section, reported at boot or not
    fn record(notify: &str, section: &str, severity: u32) -> String {
        let g = |s: &str| -> Vec<u8> {
            let h: String = s.chars().filter(|c| *c != '-').collect();
            let b = hex_bytes(&h);
            let mut v = vec![b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6]];
            v.extend_from_slice(&b[8..16]);
            v
        };
        let mut b = vec![0u8; 200];
        b[..4].copy_from_slice(b"CPER");
        b[10] = 1;
        b[12..16].copy_from_slice(&severity.to_le_bytes());
        b[80..96].copy_from_slice(&g(notify));
        b[144..160].copy_from_slice(&g(section));
        b.iter().map(|x| format!("{x:02X}")).collect()
    }

    #[test]
    fn whea_events_by_kind_and_place() {
        let xml = XML.replace("BOOTRECORD", &record(NOTIFY_BOOT, "81212a96-09ed-4996-9471-8d729c8e69ed", 1));
        let evs = parse(&xml);
        assert_eq!(evs.len(), 4);
        assert_eq!(evs[0].kind, Kind::Pcie { bus: 0, dev: 1, func: 0, endpoint: false, corr: 0x1000, uncorr: 0 });
        assert!(!evs[0].fatal);
        assert_eq!(evs[2].kind, Kind::Cpu { apic: Some(17), code: 5, unit: None });
        assert_eq!((evs[3].kind.clone(), evs[3].fatal), (Kind::Boot, true));

        let mut out = HwErrors::default();
        let apics = HashMap::from([(17, "P 核 2".to_string())]);
        let mut lookups = 0;
        group(&evs, &mut out, &apics, &mut |b, d, f| {
            assert_eq!((b, d, f), (0, 1, 0));
            lookups += 1;
            (Some("PCI Express Root Port".into()), Some("NVIDIA GeForce RTX 5070".into()), Some(1))
        });
        // two events on the same port, one lookup
        assert_eq!(lookups, 1);
        assert_eq!(out.boot, 1);
        assert!(!out.boot_last.is_empty());
        assert_eq!(out.groups.len(), 2);
        let p = &out.groups[0];
        assert_eq!((p.kind, p.count, p.fatal), ("pcie", 2, false));
        assert!(p.place.contains("RTX 5070"), "{}", p.place);
        assert_eq!(p.dev_bus, Some(1));
        assert!(p.what.contains("重传超时") && p.what.contains("接收错误"), "{}", p.what);
        let c = &out.groups[1];
        assert_eq!((c.kind, c.place.as_str(), c.what.as_str()), ("cpu", "P 核 2", "内部奇偶校验错误"));
        assert_eq!(out.count("pcie", false), 2);
    }

    #[test]
    fn both_threads_of_a_core_are_one_group() {
        // the 8700G test PC: corrected L0 instruction-cache errors (MciStat …0150) on APIC 14 and 15
        let ev = |apic| Ev { fatal: false, time: None, kind: Kind::Cpu { apic: Some(apic), code: 0x150, unit: None } };
        let apics = HashMap::from([(14, "核心 7".to_string()), (15, "核心 7".to_string()), (2, "核心 1".to_string())]);
        let mut out = HwErrors::default();
        group(&[ev(14), ev(15), ev(15), ev(2)], &mut out, &apics, &mut |_, _, _| panic!("no lookup"));
        let v: Vec<_> = out.groups.iter().map(|g| (g.place.as_str(), g.count)).collect();
        assert_eq!(v, [("核心 7", 3), ("核心 1", 1)]);
    }

    #[test]
    fn cper_sections_without_event_fields() {
        let f = HashMap::new();
        let raw = |n: &str, s: &str, sev: u32| hex_bytes(&record(n, s, sev));
        let other = "e8f56ffe-919c-4cc5-ba88-65abe14913bb"; // MCE notification
        assert_eq!(classify(1, 2, &f, &raw(other, SEC_PROC_X86, 1)), (Kind::Cpu { apic: None, code: 0, unit: None }, true));
        assert_eq!(classify(1, 3, &f, &raw(other, SEC_MEMORY2, 2)), (Kind::Memory, false));
        let nowhere = Kind::Pcie { bus: NOWHERE, dev: 0, func: 0, endpoint: true, corr: 0, uncorr: 0 };
        assert_eq!(classify(1, 3, &f, &raw(other, SEC_PCIE, 2)).0, nowhere);
        assert_eq!(classify(1, 3, &f, &[]), (Kind::Other, false));
        // neither fields nor a record: WHEA-Logger's event IDs
        assert_eq!(classify(47, 3, &f, &[]), (Kind::Memory, false));
        assert_eq!(classify(18, 2, &f, &[]), (Kind::Cpu { apic: None, code: 0, unit: None }, true));
        assert_eq!(classify(17, 3, &f, &[]).0, nowhere);
        // a PCIe error with no location is not looked up (0:0.0 would name the host bridge)
        let mut out = HwErrors::default();
        group(&[Ev { fatal: false, time: None, kind: nowhere }], &mut out, &HashMap::new(), &mut |_, _, _| panic!("no lookup"));
        assert_eq!(out.groups[0].place, "");
        assert_eq!(guid(&hex_bytes("66A4613D40AB9A40A698F362D464B38F")), NOTIFY_BOOT);
    }

    /// A CPER record with one XPF MCA section: the registers of the 8700G test PC's corrected errors
    /// (core 7, bank 3), with `vendor` and `ipid` swapped in.
    fn mca_record(vendor: u32, ipid: u64) -> Vec<u8> {
        let mut b = hex_bytes(&record("e8f56ffe-919c-4cc5-ba88-65abe14913bb", SEC_XPF_MCA, 2));
        b.resize(200, 0);
        b[128..132].copy_from_slice(&200u32.to_le_bytes()); // section offset
        b[132..136].copy_from_slice(&264u32.to_le_bytes()); // section length
        let mut s = vec![0u8; 264];
        s[0..4].copy_from_slice(&4u32.to_le_bytes()); // version
        s[4..8].copy_from_slice(&vendor.to_le_bytes());
        s[36..40].copy_from_slice(&3u32.to_le_bytes()); // bank
        s[40..48].copy_from_slice(&0x9820_0000_0001_0150u64.to_le_bytes());
        s[56..64].copy_from_slice(&0xD01A_0FFE_0000_0000u64.to_le_bytes()); // misc
        s[64..68].copy_from_slice(&10u32.to_le_bytes()); // extended registers
        s[68..72].copy_from_slice(&15u32.to_le_bytes()); // APIC
        s[72..80].copy_from_slice(&ipid.to_le_bytes());
        s[80..88].copy_from_slice(&0x1A00_0281u64.to_le_bytes()); // SYND
        s[88..96].copy_from_slice(&0x23_0000_01F9u64.to_le_bytes()); // CONFIG
        b.extend(s);
        b
    }

    #[test]
    fn amd_unit_from_ipid() {
        let f = HashMap::from([("ApicId".to_string(), "15".to_string()), ("MciStat".to_string(), "0x9820000000010150".to_string())]);
        let de = mca_record(2, 0x0003_00B0_200E_9700);
        assert_eq!(classify(19, 3, &f, &de), (Kind::Cpu { apic: Some(15), code: 0x0150, unit: Some("解码单元") }, false));
        assert_eq!(amd_unit(&mca_record(2, 0x0002_00B0_0000_0000)), Some("二级缓存"));
        assert_eq!(amd_unit(&mca_record(2, 0x0000_0096_0000_0000)), Some("内存控制器"));
        assert_eq!(amd_unit(&mca_record(1, 0x0003_00B0_200E_9700)), None, "Intel records carry no IPID");
        assert_eq!(amd_unit(&mca_record(2, 0x0042_0123_0000_0000)), None, "unknown block");
        assert_eq!(amd_unit(&mca_record(2, 0)), None);
        assert_eq!(amd_unit(&de[..300]), None, "cut short");
        let ev = Ev { fatal: false, time: None, kind: classify(19, 3, &f, &de).0 };
        let mut out = HwErrors::default();
        group(&[ev.clone(), ev], &mut out, &HashMap::from([(15, "核心 7".to_string())]), &mut |_, _, _| panic!("no lookup"));
        assert_eq!((out.groups[0].place.as_str(), out.groups[0].what.as_str(), out.groups[0].count), ("核心 7", "缓存错误，出在解码单元", 2));
    }

    #[test]
    fn machine_check_codes() {
        assert_eq!(mca_text(0x0005), "内部奇偶校验错误");
        assert_eq!(mca_text(0x1005), "内部奇偶校验错误"); // filtered bit
        assert_eq!(mca_text(0x0400), "内部计时器错误（处理器内部超时）");
        assert_eq!(mca_text(0x0136), "缓存错误"); // L2 data read
        assert_eq!(mca_text(0x000C), "缓存错误");
        assert_eq!(mca_text(0x0015), "TLB（地址转换缓存）错误");
        assert_eq!(mca_text(0x009F), "内存控制器错误");
        assert_eq!(mca_text(0x0E0F), "总线 / 互连错误");
        assert_eq!(pcie_text(0, 0), "传输错误");
        assert_eq!(pcie_text(0, 1 << 14), "完成超时");
    }

    #[test]
    fn cores_named_like_the_bios() {
        let lp = |id: u32, core: u32, kind: &str| crate::clock::Lp { id, group: 0, bit: id as u8, core, kind: kind.into() };
        let ids = vec![(0, lp(0, 0, "P")), (1, lp(1, 0, "P")), (8, lp(2, 1, "P")), (9, lp(3, 1, "P")), (64, lp(4, 2, "E")), (66, lp(5, 3, "E"))];
        let m = name_cores(&ids);
        assert_eq!(m[&9], "P 核 1");
        assert_eq!(m[&66], "E 核 1");
        let m = name_cores(&[(2, lp(1, 1, ""))]);
        assert_eq!(m[&2], "核心 0");
    }

    /// Read-only: this PC's hardware error records (cargo test --lib live_whea -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_whea() {
        let e = scan(60);
        println!("boot (fatal, reported at the next start): {} last {}", e.boot, e.boot_last);
        for g in &e.groups {
            println!("{} fatal={} ×{} last {} | {} | {}", g.kind, g.fatal, g.count, g.last, g.place, g.what);
        }
        let m = apic_names();
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort();
        println!("APIC → core: {v:?}");
    }
}
