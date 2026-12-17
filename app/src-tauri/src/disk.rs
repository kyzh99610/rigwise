//! Disk health (SMART) for internal NVMe/SATA drives, portable SSDs, SSD enclosures and USB drives.
//!
//! Windows itself gives the list of disks, drive letters and a basic health flag. Detailed SMART
//! data (life left, data written, temperature, errors) comes from smartctl (smartmontools, the
//! open-source standard tool) when it is installed and we run as administrator. For USB
//! enclosures the right "bridge" mode is found by trying the known ones (ASMedia, JMicron,
//! Realtek NVMe bridges and SATA bridges).

use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

use crate::progress::Reporter;
use crate::util::{self, fmt_size, log};

#[derive(Serialize, Clone, Debug, Default)]
pub struct Attr {
    pub id: String,
    pub name: String,
    pub value: String,
    pub worst: String,
    pub thresh: String,
    pub raw: String,
    pub bad: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Tool {
    pub label: String,
    pub url: String,
    pub note: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Disk {
    pub index: i64,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub size: u64,
    pub size_text: String,
    /// NVMe / SATA / USB / ...
    pub bus: String,
    /// SSD / HDD / ""
    pub media: String,
    pub letters: Vec<String>,
    pub usb: bool,
    /// good / warn / bad / unknown
    pub health: String,
    pub health_text: String,
    pub life_left: Option<i64>,
    pub temp: Option<i64>,
    pub power_on_hours: Option<i64>,
    pub power_cycles: Option<i64>,
    pub written: Option<u64>,
    pub read: Option<u64>,
    pub unsafe_shutdowns: Option<i64>,
    pub media_errors: Option<i64>,
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    pub source: String,
    pub attrs: Vec<Attr>,
    pub tool: Option<Tool>,
    /// NVMe: the PCIe link of its controller (pcie.rs); `link_note` explains a link below the drive's maximum
    pub link: Option<crate::pcie::Link>,
    pub link_note: String,
    /// uncorrected read errors Windows counted; reported only when no SMART data replaces them
    #[serde(skip)]
    pub win_read_errors: i64,
    /// PnP instance id of the disk (Win32_DiskDrive.PNPDeviceID)
    #[serde(skip)]
    pub pnp: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskScan {
    pub disks: Vec<Disk>,
    pub smartctl: String,
    pub admin: bool,
    pub note: String,
}

// ------------------------------------------------------------------ smartctl

pub fn smartctl_path() -> Option<PathBuf> {
    let mut c = vec![
        PathBuf::from(format!("{}\\smartmontools\\bin\\smartctl.exe", util::env("ProgramFiles"))),
        PathBuf::from(format!("{}\\smartmontools\\bin\\smartctl.exe", util::env("ProgramFiles(x86)"))),
    ];
    for dir in util::env("PATH").split(';') {
        if !dir.trim().is_empty() {
            c.push(PathBuf::from(dir.trim()).join("smartctl.exe"));
        }
    }
    c.into_iter().find(|p| p.is_file())
}

fn smartctl_json(exe: &str, args: &[&str], secs: u64) -> Option<Value> {
    let o = util::run(exe, args, Duration::from_secs(secs)).ok()?;
    if o.timed_out {
        return None;
    }
    serde_json::from_str(&o.stdout).ok()
}

fn has_smart(v: &Value) -> bool {
    v.get("nvme_smart_health_information_log").is_some()
        || v.get("ata_smart_attributes").is_some()
        || v.get("smart_status").is_some()
}

/// Serial numbers compared without spaces, dashes, underscores, dots or case.
fn serial_key(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// Which Windows disk a smartctl result belongs to: by disk number when smartctl's name has one,
/// then by serial number, and only then by model, among disks that have no smartctl data yet
/// (so two identical drives are never mixed up).
fn match_disk(disks: &[Disk], filled: &[usize], idx: Option<i64>, v: &Value) -> Option<usize> {
    if let Some(p) = idx.and_then(|i| disks.iter().position(|d| d.index == i)) {
        return Some(p);
    }
    let sn = serial_key(&text(v, &["serial_number"]));
    if !sn.is_empty() {
        if let Some(p) = disks.iter().position(|d| serial_key(&d.serial) == sn) {
            return Some(p);
        }
    }
    let model = text(v, &["model_name"]).to_lowercase();
    if model.is_empty() {
        return None;
    }
    disks
        .iter()
        .enumerate()
        .position(|(n, d)| !filled.contains(&n) && d.model.to_lowercase().contains(&model))
}

/// "/dev/sdb" -> 1 (Windows disk number)
fn dev_index(name: &str) -> Option<i64> {
    let s = name.strip_prefix("/dev/sd")?;
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let mut n: i64 = 0;
    for c in s.chars() {
        n = n * 26 + (c as i64 - 'a' as i64 + 1);
    }
    Some(n - 1)
}

fn num(v: &Value, path: &[&str]) -> Option<i64> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_i64().or_else(|| cur.as_u64().map(|x| x as i64)).or_else(|| cur.as_f64().map(|x| x as i64))
}

fn text(v: &Value, path: &[&str]) -> String {
    let mut cur = v;
    for p in path {
        match cur.get(*p) {
            Some(x) => cur = x,
            None => return String::new(),
        }
    }
    cur.as_str().unwrap_or("").trim().to_string()
}

const LIFE_ATTRS: &[&str] = &["SSD_Life_Left", "Media_Wearout_Indicator", "Wear_Leveling_Count", "Percent_Lifetime_Remain", "Remaining_Lifetime_Perc", "Percent_Life_Remaining"];

/// Fill SMART details from smartctl's JSON.
fn apply_smart(d: &mut Disk, v: &Value) {
    let model = text(v, &["model_name"]);
    if !model.is_empty() {
        d.model = model;
    }
    let sn = text(v, &["serial_number"]);
    if !sn.is_empty() {
        d.serial = sn;
    }
    let fw = text(v, &["firmware_version"]);
    if !fw.is_empty() {
        d.firmware = fw;
    }
    if let Some(b) = num(v, &["user_capacity", "bytes"]).or_else(|| num(v, &["nvme_total_capacity"])) {
        if b > 0 {
            d.size = b as u64;
        }
    }
    let rot = num(v, &["rotation_rate"]);
    if rot == Some(0) {
        d.media = "SSD".into();
    } else if rot.unwrap_or(0) > 0 {
        d.media = "HDD".into();
    }
    d.temp = num(v, &["temperature", "current"]);
    d.power_on_hours = num(v, &["power_on_time", "hours"]);
    d.power_cycles = num(v, &["power_cycle_count"]);
    if let Some(false) = v.get("smart_status").and_then(|s| s.get("passed")).and_then(|p| p.as_bool()) {
        d.problems.push(tr!("硬盘自检结果：即将故障（SMART 状态未通过）。请立刻备份重要数据"));
    }
    if let Some(n) = v.get("nvme_smart_health_information_log") {
        d.media = "SSD".into();
        let used = num(n, &["percentage_used"]);
        if let Some(u) = used {
            d.life_left = Some((100 - u).max(0));
        }
        if d.temp.is_none() {
            d.temp = num(n, &["temperature"]);
        }
        d.power_on_hours = d.power_on_hours.or(num(n, &["power_on_hours"]));
        d.power_cycles = d.power_cycles.or(num(n, &["power_cycles"]));
        d.written = num(n, &["data_units_written"]).map(|x| x as u64 * 512_000);
        d.read = num(n, &["data_units_read"]).map(|x| x as u64 * 512_000);
        d.unsafe_shutdowns = num(n, &["unsafe_shutdowns"]);
        d.media_errors = num(n, &["media_errors"]);
        let cw = num(n, &["critical_warning"]).unwrap_or(0);
        if cw & 0x01 != 0 {
            d.problems.push(tr!("备用空间低于安全线（坏块太多）"));
        }
        if cw & 0x02 != 0 {
            d.problems.push(tr!("温度超出安全范围"));
        }
        if cw & 0x04 != 0 {
            d.problems.push(tr!("硬盘报告可靠性下降"));
        }
        if cw & 0x08 != 0 {
            d.problems.push(tr!("硬盘已进入只读保护模式"));
        }
        if cw & 0x10 != 0 {
            d.problems.push(tr!("掉电保护电容失效"));
        }
        if let (Some(sp), Some(th)) = (num(n, &["available_spare"]), num(n, &["available_spare_threshold"])) {
            if th > 0 && sp < th && cw & 0x01 == 0 {
                d.problems.push(tr!("备用空间只剩 {sp}%，低于安全线 {th}%", sp, th));
            }
            d.notes.push(tr!("备用空间 {sp}%", sp));
        }
        if let Some(me) = d.media_errors {
            if me > 0 {
                d.problems.push(tr!("发现 {n} 次无法纠正的数据错误（Media Errors），建议尽快备份", n = me));
            }
        }
        if let Some(t) = num(n, &["warning_temp_time"]) {
            if t > 0 {
                d.notes.push(tr!("累计过热 {n} 分钟", n = t));
            }
        }
    }
    if let Some(table) = v.get("ata_smart_attributes").and_then(|a| a.get("table")).and_then(|t| t.as_array()) {
        let lbs = num(v, &["logical_block_size"]).unwrap_or(512).max(512) as u64;
        for a in table {
            let id = num(a, &["id"]).unwrap_or(0);
            let name = text(a, &["name"]);
            let value = num(a, &["value"]).unwrap_or(0);
            let raw = num(a, &["raw", "value"]).unwrap_or(0);
            let failed = text(a, &["when_failed"]);
            let mut bad = failed == "now";
            match id {
                5 if raw > 0 => {
                    d.problems.push(tr!("已经有 {n} 个坏扇区被替换（重映射扇区）", n = raw));
                    bad = true;
                }
                197 if raw > 0 => {
                    d.problems.push(tr!("有 {n} 个扇区读不稳、等待处理（待映射扇区），建议尽快备份", n = raw));
                    bad = true;
                }
                198 if raw > 0 => {
                    d.problems.push(tr!("有 {n} 个扇区无法纠正", n = raw));
                    bad = true;
                }
                199 if raw > 0 => {
                    d.notes.push(tr!("接口传输出错过 {n} 次（多半是数据线/接口松动，不是盘本身坏）", n = raw));
                }
                241 => {
                    let w = if name.contains("32MiB") {
                        raw as u64 * 32 * 1024 * 1024
                    } else if name.contains("GiB") {
                        raw as u64 * 1024 * 1024 * 1024
                    } else {
                        raw as u64 * lbs
                    };
                    if w > 0 {
                        d.written = Some(w);
                    }
                }
                242 => {
                    let r = if name.contains("32MiB") { raw as u64 * 32 * 1024 * 1024 } else if name.contains("GiB") { raw as u64 * 1024 * 1024 * 1024 } else { raw as u64 * lbs };
                    if r > 0 {
                        d.read = Some(r);
                    }
                }
                192 | 174 if raw > 0 => d.unsafe_shutdowns = Some(raw),
                _ => {}
            }
            if failed == "now" {
                d.problems.push(tr!("{name} 低于厂商的安全阈值", name));
            }
            if d.life_left.is_none() && LIFE_ATTRS.iter().any(|l| name.eq_ignore_ascii_case(l)) && value > 0 && value <= 100 {
                d.life_left = Some(value);
            }
            d.attrs.push(Attr {
                id: id.to_string(),
                name,
                value: value.to_string(),
                worst: num(a, &["worst"]).unwrap_or(0).to_string(),
                thresh: num(a, &["thresh"]).unwrap_or(0).to_string(),
                raw: text(a, &["raw", "string"]),
                bad,
            });
        }
        // device statistics page: "Percentage Used Endurance Indicator"
        if let Some(pages) = v.get("ata_device_statistics").and_then(|s| s.get("pages")).and_then(|p| p.as_array()) {
            for p in pages {
                for e in p.get("table").and_then(|t| t.as_array()).into_iter().flatten() {
                    let n = text(e, &["name"]);
                    if n == "Percentage Used Endurance Indicator" {
                        if let Some(u) = num(e, &["value"]) {
                            d.life_left = Some((100 - u).max(0));
                        }
                    }
                    if n == "Logical Sectors Written" && d.written.is_none() {
                        d.written = num(e, &["value"]).map(|x| x as u64 * lbs);
                    }
                }
            }
        }
    }
    if let Some(l) = d.life_left {
        if l <= 5 {
            d.problems.push(tr!("写入寿命几乎用完（剩 {l}%），尽快换盘", l));
        }
    }
}

fn verdict(d: &mut Disk) {
    let ssd_like = d.bus.eq_ignore_ascii_case("nvme") || d.media == "SSD";
    let hot = d.temp.map(|t| if ssd_like { t >= 70 } else { t >= 55 }).unwrap_or(false);
    let low_life = d.life_left.map(|l| l <= 20).unwrap_or(false);
    let has_data = d.life_left.is_some() || d.temp.is_some() || !d.attrs.is_empty() || d.power_on_hours.is_some();
    if !d.problems.is_empty() {
        d.health = "bad".into();
        d.health_text = tr!("有风险");
    } else if hot || low_life || d.health == "warn" {
        d.health = "warn".into();
        d.health_text = tr!("注意");
        if hot {
            d.problems.push(tr!("温度偏高（{t}°C），检查散热或通风", t = d.temp.unwrap_or(0)));
        }
        if low_life {
            d.problems.push(tr!("写入寿命只剩 {l}%，可以开始准备换盘了", l = d.life_left.unwrap_or(0)));
        }
    } else if has_data || d.health == "good" {
        d.health = "good".into();
        d.health_text = tr!("健康");
    } else {
        d.health = "unknown".into();
        d.health_text = tr!("读不到");
    }
}

fn tool_for(model: &str) -> Option<Tool> {
    let m = model.to_lowercase();
    let tool = |label: &str, url: &str, note: String| Some(Tool { label: label.into(), url: url.into(), note });
    if m.starts_with("samsung mz") || m.starts_with("mz") {
        return tool("", "", tr!("这是三星 OEM 盘（整机原装，如 PM9A1/PM981），Samsung Magician 不支持。固件只能用整机厂商发布的版本，不要刷零售版（如 980 PRO）的固件"));
    }
    if m.contains("samsung") {
        return tool("Samsung Magician", "https://semiconductor.samsung.com/consumer-storage/support/tools/", tr!("三星零售 SSD 和移动固态硬盘的固件用 Samsung Magician 升级"));
    }
    if m.starts_with("wd") || m.contains("western digital") || m.contains("sandisk") {
        return tool("WD / SanDisk Dashboard", "https://www.westerndigital.com/support", tr!("西数/闪迪 SSD 的固件用官方 Dashboard 升级"));
    }
    // "micron" as a word: USB enclosures report their JMicron bridge ("JMicron Tech") as the model
    if m.contains("crucial") || m.starts_with("ct") && m.contains("ssd") || m.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "micron") {
        return tool("Crucial Storage Executive", "https://www.crucial.com/support/storage-executive", tr!("英睿达 SSD 的固件用 Storage Executive 升级"));
    }
    if m.contains("kingston") {
        return tool("Kingston SSD Manager", "https://www.kingston.com/en/support/technical/ssdmanager", tr!("金士顿 SSD 的固件用 SSD Manager 升级"));
    }
    if m.contains("solidigm") || m.contains("intel ssd") || m.starts_with("intel") {
        return tool("Solidigm Storage Tool", "https://www.solidigm.com/support-page/drivers-downloads.html", tr!("Intel/Solidigm SSD 的固件用 Solidigm Storage Tool 升级"));
    }
    if m.contains("sk hynix") || m.starts_with("hfs") || m.contains("platinum p41") {
        return tool("SK hynix Drive Manager", "https://ssd.skhynix.com/download/", tr!("SK 海力士零售 SSD 的固件用 Drive Manager 升级（OEM 盘请用整机厂商的固件）"));
    }
    if m.starts_with("st") && m.chars().nth(2).map(|c| c.is_ascii_digit()).unwrap_or(false) || m.contains("seagate") {
        return tool("Seagate SeaTools", "https://www.seagate.com/support/downloads/seatools/", tr!("希捷硬盘/SSD 的检测和固件工具"));
    }
    None
}

// ------------------------------------------------------------------ Windows inventory

fn windows_disks() -> Vec<Disk> {
    let script = r#"
$d=@(Get-PhysicalDisk | Select-Object DeviceId,FriendlyName,MediaType,BusType,HealthStatus,Size,FirmwareVersion,SerialNumber)
$p=@(Get-Partition -ErrorAction SilentlyContinue | Where-Object DriveLetter | Select-Object DiskNumber,DriveLetter)
$w=@(Get-CimInstance Win32_DiskDrive -ErrorAction SilentlyContinue | Select-Object Index,PNPDeviceID)
$r=@()
try { $r=@(Get-PhysicalDisk | ForEach-Object { $c=$_ | Get-StorageReliabilityCounter -ErrorAction Stop; [pscustomobject]@{DeviceId=$_.DeviceId;Temperature=$c.Temperature;Wear=$c.Wear;PowerOnHours=$c.PowerOnHours;ReadErrorsUncorrected=$c.ReadErrorsUncorrected} }) } catch {}
ConvertTo-Json -InputObject ([pscustomobject]@{disks=$d;parts=$p;rel=$r;pnp=$w}) -Depth 4 -Compress
"#;
    let Ok(o) = util::powershell(script, &[], Duration::from_secs(60)) else { return vec![] };
    let Ok(v) = serde_json::from_str::<Value>(o.stdout.trim()) else {
        log(&tr!("读取硬盘列表失败：{e}", e = o.stderr.trim()));
        return vec![];
    };
    let arr = |k: &str| v.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let parts = arr("parts");
    let rel = arr("rel");
    let pnp = arr("pnp");
    let mut out = Vec::new();
    for x in arr("disks") {
        let id = text(&x, &["DeviceId"]).parse::<i64>().unwrap_or(-1);
        let bus = text(&x, &["BusType"]);
        let media = text(&x, &["MediaType"]);
        let health = text(&x, &["HealthStatus"]);
        let mut d = Disk {
            index: id,
            model: text(&x, &["FriendlyName"]),
            serial: text(&x, &["SerialNumber"]).trim_end_matches('.').to_string(),
            firmware: text(&x, &["FirmwareVersion"]),
            size: num(&x, &["Size"]).unwrap_or(0).max(0) as u64,
            bus: match bus.as_str() {
                "SATA" | "NVMe" | "USB" | "SAS" | "RAID" | "SCSI" | "SD" | "MMC" => bus.clone(),
                "" => String::new(),
                other => other.to_string(),
            },
            media: if media == "SSD" || media == "HDD" { media } else { String::new() },
            usb: bus == "USB",
            source: "Windows".into(),
            ..Default::default()
        };
        match health.as_str() {
            "Warning" => {
                d.health = "warn".into();
                d.problems.push(tr!("Windows 报告这块盘状态“警告”"));
            }
            "Unhealthy" => d.problems.push(tr!("Windows 报告这块盘“不健康”，请尽快备份")),
            "Healthy" => d.health = "good".into(),
            _ => {}
        }
        for p in &parts {
            if num(p, &["DiskNumber"]) == Some(id) {
                let l = text(p, &["DriveLetter"]);
                if !l.is_empty() {
                    d.letters.push(format!("{l}:"));
                }
            }
        }
        if let Some(r) = rel.iter().find(|r| text(r, &["DeviceId"]).parse::<i64>().ok() == Some(id)) {
            d.temp = num(r, &["Temperature"]).filter(|t| *t > 0);
            d.power_on_hours = num(r, &["PowerOnHours"]).filter(|t| *t > 0);
            if let Some(w) = num(r, &["Wear"]) {
                if d.media == "SSD" || d.bus == "NVMe" {
                    d.life_left = Some((100 - w).clamp(0, 100));
                }
            }
            if let Some(e) = num(r, &["ReadErrorsUncorrected"]) {
                d.win_read_errors = e.max(0);
            }
        }
        if let Some(w) = pnp.iter().find(|w| num(w, &["Index"]) == Some(id)) {
            d.pnp = text(w, &["PNPDeviceID"]);
        }
        out.push(d);
    }
    out
}

// ------------------------------------------------------------------ PCIe link and known firmware defects

/// Explain an NVMe link below what the drive supports. Windows doesn't say what the slot supports,
/// so this names the usual causes instead of picking one.
fn link_note(l: &crate::pcie::Link) -> String {
    if !l.below_max() {
        return String::new();
    }
    let (now, max, gbs, max_gbs) = (&l.now, &l.max, l.gbs(), l.max_gbs());
    tr!("这块盘支持 {max}，现在只跑在 {now}：带宽上限约 {gbs:.1} GB/s（它能用到约 {max_gbs:.1} GB/s）。多半是插在了较慢或和别的设备共用通道的 M.2 插槽（芯片组那条常常更慢），也可能没插紧。看主板说明书，换到直连 CPU 的 M.2 插槽", max, now, gbs, max_gbs)
}

fn windows_build() -> u32 {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuild"))
        .ok()
        .and_then(|b| b.trim().parse().ok())
        .unwrap_or(0)
}

/// Firmware with a published defect. Returns (true, problem) for an affected drive, (false, note)
/// for one already on the fixed firmware, None otherwise. Only defects the maker confirmed:
/// Samsung 980 PRO 3B2QGXA7 and 990 PRO 0B2QJXD7 lose health fast and end read-only (fixed in
/// 5B2QGXA7 / 1B2QJXD7, Feb 2023); WD SN770 / SN580 / SN5000 2 TB crash on Windows 11 24H2 and later
/// (Host Memory Buffer; fixed in 731130WD / 281050WD / 291020WD, Oct 2024).
fn firmware_issue(model: &str, fw: &str, size: u64, build: u32) -> Option<(bool, String)> {
    let m = model.to_lowercase();
    let fw = fw.trim().to_uppercase();
    if fw.is_empty() {
        return None;
    }
    // Samsung: the first character counts up within one firmware line
    for (name, suffix, bad, fix) in [("980 pro", "B2QGXA7", "3B2QGXA7", "5B2QGXA7"), ("990 pro", "B2QJXD7", "0B2QJXD7", "1B2QJXD7")] {
        if !m.contains(name) || !fw.ends_with(suffix) || fw.len() != 8 {
            continue;
        }
        if fw == bad {
            return Some((true, tr!("固件 {fw} 有已知缺陷：健康度会异常快速下降，最后硬盘变成只读。{fix} 已修复：先备份，再用 Samsung Magician 升级固件", fw, fix)));
        }
        if fw.as_bytes()[0] >= fix.as_bytes()[0] {
            return Some((false, tr!("固件 {fw} 已修复早期固件 {bad} 的已知缺陷", fw, bad)));
        }
        return None;
    }
    // WD: only the 2 TB models; firmware "731100WD" counts up in its first six digits
    let two_tb = (1_900_000_000_000..2_100_000_000_000).contains(&size);
    for (name, fix) in [("sn770", 731130u32), ("sn580", 281050), ("sn5000", 291020)] {
        if !two_tb || !m.contains(name) || !fw.ends_with("WD") || fw.len() != 8 {
            continue;
        }
        let Ok(v) = fw[..6].parse::<u32>() else { return None };
        if v / 1000 != fix / 1000 || v >= fix {
            return None; // another firmware line, or already fixed
        }
        let fix = format!("{fix}WD");
        return Some(if build >= 26100 {
            (true, tr!("固件 {fw} 在 Windows 11 24H2 及更新版本上会随机蓝屏（主机内存缓冲 HMB 的问题）。{fix} 已修复：先备份，再用 WD Dashboard 升级固件", fw, fix))
        } else {
            (false, tr!("升级到 Windows 11 24H2 之前，先把固件升级到 {fix}：{fw} 在 24H2 上会随机蓝屏", fw, fix))
        });
    }
    None
}

// ------------------------------------------------------------------ scan

const USB_BRIDGES: &[&str] = &["sat", "sntjmicron", "sntasmedia", "sntrealtek", "usbjmicron"];

// ------------------------------------------------------------------ native NVMe (no smartctl, no admin)

fn open_drive(index: i64) -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    let path = windows::core::HSTRING::from(format!(r"\\.\PhysicalDrive{index}"));
    // access 0: enough for property queries, and allowed without admin
    unsafe { CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()
}

fn query(index: i64, input: &[u8], out_len: usize) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::IOCTL_STORAGE_QUERY_PROPERTY;
    let h = open_drive(index)?;
    let mut out = vec![0u8; out_len];
    let mut got = 0u32;
    let r = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(input.as_ptr() as *const _),
            input.len() as u32,
            Some(out.as_mut_ptr() as *mut _),
            out.len() as u32,
            Some(&mut got),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    r.ok()?;
    out.truncate(got as usize);
    Some(out)
}

/// NVMe data through Windows' own NVMe driver (IOCTL_STORAGE_QUERY_PROPERTY, protocol-specific
/// property; no admin rights): `kind` 1 = identify (`value` = CNS), 2 = log page (`value` = page).
fn nvme_data(index: i64, kind: u32, value: u32, len: usize) -> Option<Vec<u8>> {
    // STORAGE_PROPERTY_QUERY (PropertyId, QueryType) + STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes) + data
    let mut q = vec![0u8; 8 + 40 + len];
    let put = |q: &mut Vec<u8>, off: usize, v: u32| q[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut q, 0, 50); // StorageDeviceProtocolSpecificProperty
    put(&mut q, 4, 0); // PropertyStandardQuery
    put(&mut q, 8, 3); // ProtocolTypeNvme
    put(&mut q, 12, kind); // NVMeDataTypeIdentify / NVMeDataTypeLogPage
    put(&mut q, 16, value);
    put(&mut q, 20, 0);
    put(&mut q, 24, 40); // ProtocolDataOffset (from the start of the protocol data)
    put(&mut q, 28, len as u32); // ProtocolDataLength
    let out = query(index, &q, q.len())?;
    // STORAGE_PROTOCOL_DATA_DESCRIPTOR: Version, Size, then the protocol data header
    if out.len() < 8 + 40 {
        return None;
    }
    let off = u32::from_le_bytes(out[24..28].try_into().ok()?) as usize;
    let got = u32::from_le_bytes(out[28..32].try_into().ok()?) as usize;
    let start = 8 + off;
    if got < len || out.len() < start + len {
        return None;
    }
    Some(out[start..start + len].to_vec())
}

/// The 512-byte NVMe SMART / health log page (02h).
pub fn nvme_log(index: i64) -> Option<Vec<u8>> {
    nvme_data(index, 2, 2, 512)
}

/// Firmware revision and serial number as the drive reports them (identify controller, CNS 1).
/// Windows' storage module can leave FirmwareVersion empty and give the namespace's EUI-64
/// ("0000_0000_0000_0000_…") as SerialNumber: the 13900KS's Netac NVMe SSD 1TB did both
/// (2026-12-17), so without admin rights the firmware-defect check had nothing to compare.
pub fn nvme_identify(index: i64) -> Option<(String, String)> {
    nvme_data(index, 1, 1, 4096).map(|id| identify_fields(&id))
}

/// (firmware revision, serial number) from identify-controller data: SN bytes 4–23, FR 64–71,
/// ASCII padded with spaces.
fn identify_fields(id: &[u8]) -> (String, String) {
    let txt = |a: usize, b: usize| id.get(a..b).map(|x| String::from_utf8_lossy(x).trim_matches(|c: char| c == ' ' || c == '\0').to_string()).unwrap_or_default();
    (txt(64, 72), txt(4, 24))
}

fn le(b: &[u8], off: usize, n: usize) -> u128 {
    b[off..off + n].iter().rev().fold(0u128, |a, x| a << 8 | *x as u128)
}

/// The health log in the same shape smartctl reports it, so the same code reads both.
pub fn nvme_value(b: &[u8]) -> Value {
    let k = le(b, 1, 2) as i64;
    serde_json::json!({
        "nvme_smart_health_information_log": {
            "critical_warning": b[0],
            "temperature": if k > 0 { k - 273 } else { 0 },
            "available_spare": b[3],
            "available_spare_threshold": b[4],
            "percentage_used": b[5],
            "data_units_read": le(b, 32, 16) as u64,
            "data_units_written": le(b, 48, 16) as u64,
            "power_cycles": le(b, 112, 16) as u64,
            "power_on_hours": le(b, 128, 16) as u64,
            "unsafe_shutdowns": le(b, 144, 16) as u64,
            "media_errors": le(b, 160, 16) as u64,
            "num_err_log_entries": le(b, 176, 16) as u64,
            "warning_temp_time": le(b, 192, 4) as u64,
            "critical_comp_time": le(b, 196, 4) as u64,
        }
    })
}

/// Drive temperature in °C via the storage temperature property (NVMe and many SATA SSDs).
pub fn drive_temp(index: i64) -> Option<i64> {
    let mut q = vec![0u8; 12];
    q[0..4].copy_from_slice(&52u32.to_le_bytes()); // StorageDeviceTemperatureProperty
    let out = query(index, &q, 256)?;
    // STORAGE_TEMPERATURE_DATA_DESCRIPTOR: Version, Size, Critical(i16), Warning(i16), InfoCount(u16), 2+8 reserved,
    // then STORAGE_TEMPERATURE_INFO[] { Index u16, Temperature i16, ... } (16 bytes each)
    if out.len() < 24 + 4 {
        return None;
    }
    let count = u16::from_le_bytes([out[12], out[13]]);
    if count == 0 {
        return None;
    }
    let t = i16::from_le_bytes([out[26], out[27]]) as i64;
    (t > -40 && t < 150).then_some(t)
}

pub fn scan(rep: &Reporter) -> DiskScan {
    let mut out = DiskScan { admin: util::is_admin(), ..Default::default() };
    rep.send("disks", "run", &tr!("正在读取硬盘列表…"));
    let mut disks = windows_disks();
    // the drive's own firmware and serial: also what smartctl's output is matched by
    for d in disks.iter_mut().filter(|d| d.index >= 0 && !d.usb && d.bus.eq_ignore_ascii_case("NVMe")) {
        if let Some((fw, sn)) = nvme_identify(d.index) {
            if d.firmware.is_empty() && !fw.is_empty() {
                d.firmware = fw;
            }
            if !sn.is_empty() {
                d.serial = sn;
            }
        }
    }
    let exe = smartctl_path();
    if let Some(exe) = &exe {
        let exe_s = exe.to_string_lossy().to_string();
        if let Some(v) = smartctl_json(&exe_s, &["-j", "--version"], 20) {
            let ver = v.get("smartctl").and_then(|s| s.get("version")).and_then(|x| x.as_array()).map(|a| {
                a.iter().filter_map(|n| n.as_i64()).map(|n| n.to_string()).collect::<Vec<_>>().join(".")
            });
            out.smartctl = ver.unwrap_or_else(|| tr!("已安装"));
        }
        if out.admin {
            rep.send("disks", "run", &tr!("正在读取 SMART 健康数据（移动硬盘会多试几种接口模式）…"));
            let devs = smartctl_json(&exe_s, &["--scan-open", "-j"], 90)
                .and_then(|v| v.get("devices").and_then(|d| d.as_array()).cloned())
                .unwrap_or_default();
            // disks that already got smartctl data in this loop
            let mut filled: Vec<usize> = Vec::new();
            for dev in devs {
                let name = text(&dev, &["name"]);
                let ty = text(&dev, &["type"]);
                if name.is_empty() || name.starts_with("/dev/csmi") {
                    continue;
                }
                let idx = dev_index(&name);
                let usb_disk = idx.and_then(|i| disks.iter().find(|d| d.index == i)).map(|d| d.usb).unwrap_or(false);
                let mut tries: Vec<String> = vec![ty.clone()];
                if usb_disk || ty == "scsi" || ty == "sat" {
                    for b in USB_BRIDGES {
                        if !tries.iter().any(|t| t == b) {
                            tries.push(b.to_string());
                        }
                    }
                }
                let mut got: Option<(String, Value)> = None;
                for t in &tries {
                    let mut args = vec!["-j", "-x"];
                    if !t.is_empty() {
                        args.push("-d");
                        args.push(t.as_str());
                    }
                    args.push(name.as_str());
                    if let Some(v) = smartctl_json(&exe_s, &args, 45) {
                        if has_smart(&v) {
                            got = Some((t.clone(), v));
                            break;
                        }
                    }
                }
                let Some((t, v)) = got else { continue };
                let pos = match_disk(&disks, &filled, idx, &v);
                let p = match pos {
                    Some(p) => p,
                    None => {
                        disks.push(Disk { index: idx.unwrap_or(-1), source: String::new(), ..Default::default() });
                        disks.len() - 1
                    }
                };
                filled.push(p);
                let d = &mut disks[p];
                // smartctl's numbers replace Windows' rougher ones
                d.win_read_errors = 0;
                apply_smart(d, &v);
                d.source = if d.usb && t != "nvme" && t != "ata" {
                    tr!("smartctl（USB 桥接模式 {t}）", t)
                } else {
                    "smartctl".into()
                };
            }
        }
    }
    // NVMe drives smartctl didn't cover: ask Windows' own NVMe driver
    for d in disks.iter_mut() {
        if d.source == "Windows" && d.index >= 0 && d.bus.eq_ignore_ascii_case("NVMe") {
            if let Some(log) = nvme_log(d.index) {
                d.win_read_errors = 0;
                apply_smart(d, &nvme_value(&log));
                d.source = tr!("Windows NVMe 驱动（不需要 smartmontools）");
            }
        }
        if d.temp.is_none() && d.index >= 0 {
            d.temp = drive_temp(d.index);
        }
    }
    let build = windows_build();
    for d in disks.iter_mut() {
        d.size_text = if d.size > 0 { fmt_size(d.size) } else { String::new() };
        if d.bus.is_empty() && d.usb {
            d.bus = "USB".into();
        }
        if d.win_read_errors > 0 {
            d.problems.push(tr!("Windows 记录到 {n} 次无法纠正的读取错误", n = d.win_read_errors));
        }
        match firmware_issue(&d.model, &d.firmware, d.size, build) {
            Some((true, p)) => d.problems.push(p),
            Some((false, n)) => d.notes.push(n),
            None => {}
        }
        if d.bus.eq_ignore_ascii_case("NVMe") && !d.pnp.is_empty() {
            d.link = crate::pcie::of_nvme_disk(&d.pnp);
            d.link_note = d.link.as_ref().map(link_note).unwrap_or_default();
        }
        verdict(d);
        if d.source == "Windows" && d.health == "good" && d.life_left.is_none() {
            d.notes.push(tr!("这是 Windows 的基本判断；寿命、写入量、错误记录需要管理员权限 + smartmontools 才能读到"));
        }
        if d.health == "unknown" {
            d.notes.push(if d.usb {
                tr!("U盘和部分移动硬盘盒不支持 SMART，读不到寿命信息")
            } else if !out.admin {
                tr!("以管理员身份运行才能读到详细的健康数据")
            } else {
                tr!("这块盘没有提供 SMART 数据")
            });
        }
        d.tool = tool_for(&d.model);
    }
    disks.sort_by_key(|d| (d.index < 0, d.index));
    out.note = if exe.is_none() {
        tr!("安装 smartmontools（开源的硬盘检测工具）后能看到寿命、写入量、错误记录，还能读移动硬盘盒里的 SSD")
    } else if !out.admin {
        tr!("以管理员身份运行才能读取详细的 SMART 数据")
    } else {
        String::new()
    };
    log(&tr!("硬盘扫描：{n} 块，smartctl={ver} 管理员={admin}", n = disks.len(), ver = out.smartctl, admin = out.admin));
    out.disks = disks;
    rep.send("disks", "done", &tr!("硬盘检查完成"));
    out
}

/// Install smartmontools from its official winget package.
pub fn install_smartctl(rep: &Reporter) -> Result<String, String> {
    rep.send("smartctl", "install", &tr!("正在通过 winget 安装 smartmontools（官方开源包）…"));
    let o = util::run(
        "winget",
        &["install", "--id", "smartmontools.smartmontools", "-e", "--silent", "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"],
        Duration::from_secs(15 * 60),
    )?;
    if smartctl_path().is_some() {
        let msg = tr!("smartmontools 已安装");
        rep.send("smartctl", "done", &msg);
        Ok(msg)
    } else {
        let msg = tr!("安装没成功（winget 返回 {code}）", code = format!("0x{:08X}", o.code_u32().unwrap_or(0)));
        rep.send("smartctl", "error", &msg);
        Err(msg)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_firmware_defects() {
        use super::firmware_issue as f;
        const TB2: u64 = 2_000_398_934_016;
        // this PC's 980 PRO is on the fixed firmware
        assert!(matches!(f("Samsung SSD 980 PRO 2TB", "5B2QGXA7", TB2, 26300), Some((false, _))));
        assert!(matches!(f("Samsung SSD 980 PRO 1TB", "3B2QGXA7", TB2 / 2, 19045), Some((true, _))));
        assert!(matches!(f("Samsung SSD 990 PRO 2TB", "0B2QJXD7", TB2, 26100), Some((true, _))));
        assert!(matches!(f("Samsung SSD 990 PRO with Heatsink 2TB", "4B2QJXD7", TB2, 26100), Some((false, _))));
        // another firmware line (990 PRO 4 TB) and older 980 PRO builds aren't judged
        assert_eq!(f("Samsung SSD 990 PRO 4TB", "0B8QJXD7", 2 * TB2, 26100), None);
        assert_eq!(f("Samsung SSD 980 PRO 1TB", "2B2QGXA7", TB2 / 2, 26100), None);
        // WD 2 TB: a crash on 24H2 and later, a warning before it; other sizes and fixed firmware fine
        assert!(matches!(f("WD_BLACK SN770 2TB", "731100WD", TB2, 26100), Some((true, _))));
        assert!(matches!(f("WD_BLACK SN770 2TB", "731100WD", TB2, 22631), Some((false, _))));
        assert!(matches!(f("WD Blue SN580 2TB", "281040WD", TB2, 26300), Some((true, _))));
        assert!(matches!(f("WD Blue SN5000 2TB", "291010WD", TB2, 26300), Some((true, _))));
        assert_eq!(f("WD_BLACK SN770 2TB", "731130WD", TB2, 26100), None);
        assert_eq!(f("WD_BLACK SN770 1TB", "731100WD", TB2 / 2, 26100), None);
        assert_eq!(f("WD_BLACK SN850X 2000GB", "620311WD", TB2, 26100), None);
        assert_eq!(f("Fanxiang S880 4TB", "SN15299", 2 * TB2, 26300), None);
        assert_eq!(f("Samsung SSD 980 PRO 2TB", "", TB2, 26300), None);
    }

    #[test]
    fn link_note_only_when_slower() {
        assert_eq!(super::link_note(&crate::pcie::Link::new(4, 4, 4, 4).unwrap()), "");
        let n = super::link_note(&crate::pcie::Link::new(3, 4, 4, 4).unwrap());
        assert!(n.contains("PCIe 3.0 x4") && n.contains("PCIe 4.0 x4") && n.contains("3.9") && n.contains("7.9"), "{n}");
    }

    #[test]
    fn identify_controller_fields() {
        let mut id = vec![0u8; 4096];
        id[4..24].copy_from_slice(b"AB1234567890XYZ     ");
        id[24..64].copy_from_slice(&[b' '; 40]);
        id[64..72].copy_from_slice(b"3.S.J.CU");
        assert_eq!(super::identify_fields(&id), ("3.S.J.CU".to_string(), "AB1234567890XYZ".to_string()));
        id[64..72].copy_from_slice(b"5B2Q    ");
        assert_eq!(super::identify_fields(&id).0, "5B2Q");
        assert_eq!(super::identify_fields(&[]), (String::new(), String::new()));
    }

    #[test]
    #[ignore]
    fn live_nvme_native() {
        for i in 0..4 {
            println!("disk {i}: temp={:?} identify={:?} log={:?}", super::drive_temp(i), super::nvme_identify(i).map(|x| x.0), super::nvme_log(i).map(|l| super::nvme_value(&l)));
        }
    }

    use super::*;
    #[test]
    fn identical_drives_by_serial() {
        let disk = |i: i64, sn: &str| Disk { index: i, model: "Samsung SSD 990 PRO 2TB".into(), serial: sn.into(), ..Default::default() };
        let disks = vec![disk(0, "S6Z2NJ0W111111A"), disk(1, "S6Z2NJ0W222222B")];
        let smart = |sn: &str| -> Value { serde_json::json!({"model_name": "Samsung SSD 990 PRO 2TB", "serial_number": sn}) };
        // /dev/nvme1 has no disk number: the serial decides, not the first model match
        assert_eq!(match_disk(&disks, &[], None, &smart("S6Z2NJ0W222222B")), Some(1));
        assert_eq!(match_disk(&disks, &[1], None, &smart("s6z2-nj0w 111111a")), Some(0));
        // unknown serial: model, but only a disk not filled yet
        assert_eq!(match_disk(&disks, &[0], None, &smart("OTHER")), Some(1));
        assert_eq!(match_disk(&disks, &[0, 1], None, &smart("OTHER")), None);
        // a disk number always wins
        assert_eq!(match_disk(&disks, &[], Some(1), &smart("S6Z2NJ0W111111A")), Some(1));
    }

    #[test]
    fn dev_names() {
        assert_eq!(dev_index("/dev/sda"), Some(0));
        assert_eq!(dev_index("/dev/sdc"), Some(2));
        assert_eq!(dev_index("/dev/sdaa"), Some(26));
        assert_eq!(dev_index("/dev/nvme0"), None);
    }
    #[test]
    fn nvme_health() {
        let v: Value = serde_json::from_str(
            r#"{"model_name":"WD_BLACK SN850X 2000GB","serial_number":"X","firmware_version":"620361WD",
            "smart_status":{"passed":true},"temperature":{"current":41},"power_on_time":{"hours":3000},
            "nvme_smart_health_information_log":{"critical_warning":0,"temperature":41,"available_spare":100,
            "available_spare_threshold":10,"percentage_used":3,"data_units_read":20000000,"data_units_written":40000000,
            "power_cycles":500,"power_on_hours":3000,"unsafe_shutdowns":37,"media_errors":0,"num_err_log_entries":12}}"#,
        )
        .unwrap();
        let mut d = Disk { bus: "NVMe".into(), ..Default::default() };
        apply_smart(&mut d, &v);
        verdict(&mut d);
        assert_eq!(d.health, "good");
        assert_eq!(d.life_left, Some(97));
        assert_eq!(d.written, Some(40_000_000 * 512_000));
        assert_eq!(d.firmware, "620361WD");
        assert_eq!(tool_for(&d.model).unwrap().label, "WD / SanDisk Dashboard");
        assert!(tool_for("SAMSUNG MZVL2512HCJQ-00B00").unwrap().url.is_empty());
        // a USB enclosure reports its JMicron bridge, not the disk inside (an HGST HDD on the 9700X workstation)
        assert!(tool_for("JMicron Tech").is_none());
        assert_eq!(tool_for("Micron 2400 MTFDKBA512QFM").unwrap().label, "Crucial Storage Executive");
        assert_eq!(tool_for("CT1000P3PSSD8").unwrap().label, "Crucial Storage Executive");
    }
    #[test]
    fn sata_problems() {
        let v: Value = serde_json::from_str(
            r#"{"model_name":"ST2000DM008","rotation_rate":7200,"smart_status":{"passed":true},"temperature":{"current":38},
            "ata_smart_attributes":{"table":[
              {"id":5,"name":"Reallocated_Sector_Ct","value":100,"worst":100,"thresh":10,"when_failed":"","raw":{"value":8,"string":"8"}},
              {"id":197,"name":"Current_Pending_Sector","value":100,"worst":100,"thresh":0,"when_failed":"","raw":{"value":0,"string":"0"}},
              {"id":199,"name":"UDMA_CRC_Error_Count","value":200,"worst":200,"thresh":0,"when_failed":"","raw":{"value":3,"string":"3"}}]}}"#,
        )
        .unwrap();
        let mut d = Disk::default();
        apply_smart(&mut d, &v);
        verdict(&mut d);
        assert_eq!(d.health, "bad");
        assert_eq!(d.media, "HDD");
        assert!(d.notes.iter().any(|n| n.contains("接口传输出错过 3 次")));
    }
}
