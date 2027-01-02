//! Disk health (SMART) for internal NVMe/SATA drives, portable SSDs, SSD enclosures and USB drives.
//!
//! Windows itself gives the list of disks, drive letters and a basic health flag. Detailed SMART
//! data (life left, data written, temperature, errors) comes from smartctl (smartmontools, the
//! open-source standard tool) when it is installed and we run as administrator. For USB
//! enclosures the right "bridge" mode is found by trying the known ones (ASMedia, JMicron,
//! Realtek NVMe bridges and SATA bridges). Without smartctl, internal NVMe drives are read through
//! Windows' own driver, and NVMe drives behind ASMedia's USB bridges by `usbnvme`.

use chrono::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::guide::BrandApp;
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
    /// the tool's installed version and how to install or update it (guide.rs, as on the
    /// peripheral cards); None for a drive whose maker has no tool for it
    pub app: Option<crate::guide::GuideApp>,
}

/// One of the temperature sensors inside a drive: the drive's own number for it, and °C.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct TempSensor {
    pub n: u8,
    pub c: i64,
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
    /// an external drive that holds a partition for files, and none of its partitions has a letter
    pub no_letter: bool,
    pub usb: bool,
    /// a USB stick, or a card in a reader (Win32_DiskDrive.Capabilities 7: supports removable media)
    #[serde(skip)]
    pub removable: bool,
    /// an NVMe drive or RAID volume on Intel's storage driver, which isn't asked for health data (`left_alone`)
    #[serde(skip)]
    pub alone: bool,
    /// good / warn / bad / unknown / none (a stick or a card, which has no health data to read)
    pub health: String,
    pub health_text: String,
    pub life_left: Option<i64>,
    pub temp: Option<i64>,
    /// NVMe: the sensors behind `temp`, those the drive reports
    pub temps: Vec<TempSensor>,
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
    /// the maker's firmware tools this drive still needs, in order (ssdfw.rs: TEAMGROUP)
    pub fw: Option<crate::ssdfw::Guide>,
    /// NVMe: the PCIe link of its controller (pcie.rs); `link_note` explains a link below the drive's maximum
    pub link: Option<crate::pcie::Link>,
    pub link_note: String,
    /// uncorrected read errors Windows counted; reported only when no SMART data replaces them
    #[serde(skip)]
    pub win_read_errors: i64,
    /// PnP instance id of the disk (Win32_DiskDrive.PNPDeviceID)
    #[serde(skip)]
    pub pnp: String,
    /// bad sectors and read errors as counted; `settle` turns them into problems
    #[serde(skip)]
    pub counts: Vec<ErrCount>,
}

/// A count of bad sectors or read errors (SMART 5 / 197 / 198, NVMe media errors, Windows'
/// ReadErrorsUncorrected). Drives never lower these, so `settle` compares them with earlier scans.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ErrCount {
    key: &'static str,
    value: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskScan {
    pub disks: Vec<Disk>,
    pub smartctl: String,
    pub admin: bool,
    pub note: String,
    /// why Windows' list of disks couldn't be read ("" = it was): every PC has a disk, so an empty
    /// list is a failed scan, never "no problems"
    pub error: String,
}

// ------------------------------------------------------------------ smartctl

/// smartctl from Program Files, else from PATH. The user's part of PATH (`HKCU\Environment`) can name
/// any folder, so the elevated app takes a smartctl from there only when nobody but administrators
/// can change it, the folders above it included.
pub fn smartctl_path() -> Option<PathBuf> {
    let admin = util::is_admin();
    find_smartctl(&util::env("PATH"), &|p: &Path| {
        !admin || (util::admin_only(p) == Some(true) && p.parent().is_some_and(|d| crate::leftovers::admin_folder(&d.to_string_lossy())))
    })
}

fn find_smartctl(path: &str, trusted: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut c = vec![
        PathBuf::from(format!("{}\\smartmontools\\bin\\smartctl.exe", util::env("ProgramFiles"))),
        PathBuf::from(format!("{}\\smartmontools\\bin\\smartctl.exe", util::env("ProgramFiles(x86)"))),
    ];
    let own = c.len();
    // absolute folders only: "." or a bare name depends on the folder RigWise was started in
    c.extend(path.split(';').map(|d| PathBuf::from(d.trim().trim_matches('"'))).filter(|d| d.is_absolute()).map(|d| d.join("smartctl.exe")));
    c.into_iter().enumerate().find(|(i, p)| p.is_file() && (*i < own || trusted(p))).map(|(_, p)| p)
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

/// smartctl gave the drive's error counters (an NVMe health log or an ATA attribute table), not
/// just the overall SMART verdict: only then do its numbers replace Windows' read-error count.
fn has_counters(v: &Value) -> bool {
    // an empty log object holds no counters: it must not clear what Windows counted
    v.get("nvme_smart_health_information_log").and_then(|n| n.as_object()).is_some_and(|n| !n.is_empty())
        || v.get("ata_smart_attributes").and_then(|a| a.get("table")).and_then(|t| t.as_array()).is_some_and(|t| !t.is_empty())
}

/// smartctl's answer says nothing about the card: a card reader gives "passed" and 0 °C whatever is
/// in it (Norelsys NS1081 with two microSD cards, 2026-12-24).
fn only_the_reader(d: &Disk, v: &Value) -> bool {
    d.removable && !has_counters(v) && v.pointer("/smart_status/passed").and_then(|p| p.as_bool()) != Some(false)
}

/// A card reader or a plain stick, which smartctl could reach only as a SCSI drive: that way it gets
/// no more than `only_the_reader`'s "passed". Asking isn't free either: the slot of a Norelsys NS1081
/// with a defective 2 TB card sometimes didn't answer for 60 s, and until then neither of the reader's
/// two cards did (13900KS, 2026-12-24). A stick with an SSD inside is listed as "sat".
fn nothing_to_ask(d: &Disk, smartctl_type: &str) -> bool {
    d.alone || d.removable && smartctl_type == "scsi"
}

/// What `smartctl --scan-open` would list, without the disks that must be left alone and without a
/// type: smartctl then finds the type of the one disk it is given.
fn named_to_smartctl(disks: &[Disk]) -> Vec<Value> {
    disks.iter().filter(|d| d.index >= 0 && !d.alone && !d.removable).map(|d| serde_json::json!({ "name": format!("/dev/pd{}", d.index), "type": "" })).collect()
}

/// The firmware revision to show and to check against known defects: the drive's own (NVMe
/// identify data) when it gave one, else what Windows reports. Windows' copy can be empty or
/// garbled (the 13900KS's Netac NVMe drive: empty). Shared with `known.rs`, so the disk page and
/// the known-defect list judge the same version.
pub(crate) fn pick_firmware(windows: &str, controller: Option<&str>) -> String {
    match controller.map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => f.to_string(),
        None => windows.trim().to_string(),
    }
}

/// NVMe critical warning bits (health log byte 0) as problems, each once.
fn critical_warnings(d: &mut Disk, cw: i64) {
    let mut add = |p: String| {
        if !d.problems.contains(&p) {
            d.problems.push(p);
        }
    };
    if cw & 0x01 != 0 {
        add(tr!("备用空间低于安全线（坏块太多）"));
    }
    if cw & 0x02 != 0 {
        add(tr!("温度超出安全范围"));
    }
    if cw & 0x04 != 0 {
        add(tr!("硬盘报告可靠性下降"));
    }
    if cw & 0x08 != 0 {
        add(tr!("硬盘已进入只读保护模式"));
    }
    if cw & 0x10 != 0 {
        add(tr!("掉电保护电容失效"));
    }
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
    // as `named_to_smartctl` names them
    if let Some(n) = name.strip_prefix("/dev/pd") {
        return n.parse().ok();
    }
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

/// The count a sector attribute (5, 197, 198) gives, 0 for one that is known to be made up. Its
/// name says so: Crucial's MX500 shows attribute 197 as 1 for a moment during its own writes, and
/// smartctl calls it "Bogus_Current_Pend_Sect" (or "Current_Pending_ECC_Cnt" on firmware where it
/// counts something else). Old drives pack more words into the raw value, "0 (2000 0)" as text and
/// 8589934592000 as a number: the count is the first one of the text.
fn sector_count(a: &Value, name: &str) -> i64 {
    let n = name.to_ascii_lowercase();
    if n.contains("bogus") || n == "current_pending_ecc_cnt" {
        return 0;
    }
    let whole = num(a, &["raw", "value"]).unwrap_or(0);
    let shown = text(a, &["raw", "string"]);
    match shown.split_once(' ') {
        Some((first, rest)) if rest.starts_with('(') => first.parse().unwrap_or(whole),
        _ => whole,
    }
}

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
    // 0 °C is what USB bridges write when they have no reading
    d.temp = num(v, &["temperature", "current"]).filter(|t| *t > 0);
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
        d.temps = temp_sensors(n);
        d.power_on_hours = d.power_on_hours.or(num(n, &["power_on_hours"]));
        d.power_cycles = d.power_cycles.or(num(n, &["power_cycles"]));
        d.written = num(n, &["data_units_written"]).map(|x| x as u64 * 512_000);
        d.read = num(n, &["data_units_read"]).map(|x| x as u64 * 512_000);
        d.unsafe_shutdowns = num(n, &["unsafe_shutdowns"]);
        d.media_errors = num(n, &["media_errors"]);
        let cw = num(n, &["critical_warning"]).unwrap_or(0);
        critical_warnings(d, cw);
        if let (Some(sp), Some(th)) = (num(n, &["available_spare"]), num(n, &["available_spare_threshold"])) {
            if th > 0 && sp < th && cw & 0x01 == 0 {
                d.problems.push(tr!("备用空间只剩 {sp}%，低于安全线 {th}%", sp, th));
            }
            d.notes.push(tr!("备用空间 {sp}%", sp));
        }
        if let Some(me) = d.media_errors {
            if me > 0 {
                d.counts.retain(|c| c.key != "nvme_media");
                d.counts.push(ErrCount { key: "nvme_media", value: me });
            }
        }
        if let Some(t) = num(n, &["warning_temp_time"]) {
            if t > 0 {
                d.notes.push(tr!("累计过热 {n} 分钟", n = t));
            }
        }
        thermal_notes(d, n);
    }
    if let Some(table) = v.get("ata_smart_attributes").and_then(|a| a.get("table")).and_then(|t| t.as_array()) {
        let lbs = num(v, &["logical_block_size"]).unwrap_or(512).max(512) as u64;
        // the drive's own wear value replaces Windows' (0 there may only mean "not read")
        let mut life = None;
        for a in table {
            let id = num(a, &["id"]).unwrap_or(0);
            let name = text(a, &["name"]);
            let value = num(a, &["value"]).unwrap_or(0);
            let raw = num(a, &["raw", "value"]).unwrap_or(0);
            let failed = text(a, &["when_failed"]);
            let mut bad = failed == "now";
            match id {
                5 | 197 | 198 if sector_count(a, &name) > 0 => {
                    let key = match id {
                        5 => "ata5",
                        197 => "ata197",
                        _ => "ata198",
                    };
                    d.counts.retain(|c| c.key != key);
                    d.counts.push(ErrCount { key, value: sector_count(a, &name) });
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
            if life.is_none() && LIFE_ATTRS.iter().any(|l| name.eq_ignore_ascii_case(l)) && value > 0 && value <= 100 {
                life = Some(value);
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
        d.life_left = life.or(d.life_left);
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

// ------------------------------------------------------------------ error counts over time

/// A bad-sector or read-error count that hasn't changed for this many days since RigWise first
/// saw it is an old record: 注意 instead of 有风险. Drives never lower these counts, so one old
/// event kept a disk "at risk" for good: the 9700X workstation's TEAM T253E2001T kept Windows'
/// 1 uncorrectable read and SMART's 1 reallocated / 1 pending sector after a read of the whole
/// disk found every sector readable (2026-12-17). A week is a round number, not a measured one.
const SETTLED_DAYS: i64 = 7;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// counts of a drive not seen for this long are forgotten
const HISTORY_KEEP_DAYS: i64 = 365;
const HISTORY_FILE: &str = "disk-errors.json";
static HISTORY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One count of one drive: its value, since when it has had that value, when it was last seen
/// (Unix ms). Kept in `util::private_dir()` (admin-only when elevated).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
struct Seen {
    value: i64,
    since: i64,
    last: i64,
}
/// "model|serial" → count key → Seen
type History = std::collections::BTreeMap<String, std::collections::BTreeMap<String, Seen>>;

fn disk_key(d: &Disk) -> Option<String> {
    let sn = d.serial.trim();
    (!sn.is_empty()).then(|| format!("{}|{}", d.model.trim(), sn))
}

fn count_text(c: &ErrCount) -> String {
    let n = c.value;
    match c.key {
        "ata5" => tr!("已经有 {n} 个坏扇区被替换（重映射扇区）", n),
        "ata197" => tr!("有 {n} 个扇区读不稳、等待处理（待映射扇区），建议尽快备份", n),
        "ata198" => tr!("有 {n} 个扇区无法纠正", n),
        "nvme_media" => tr!("发现 {n} 次无法纠正的数据错误（Media Errors），建议尽快备份", n),
        _ => tr!("Windows 记录到 {n} 次无法纠正的读取错误", n),
    }
}

fn settled_text(c: &ErrCount, date: &str) -> String {
    let n = c.value;
    match c.key {
        "ata5" => tr!("有 {n} 个坏扇区已被替换（重映射扇区），{date} 以来没有增加", n, date),
        "ata197" => tr!("有 {n} 个扇区等待处理（待映射扇区），{date} 以来没有增加", n, date),
        "ata198" => tr!("有 {n} 个扇区无法纠正，{date} 以来没有增加", n, date),
        "nvme_media" => tr!("发现过 {n} 次无法纠正的数据错误（Media Errors），{date} 以来没有增加", n, date),
        _ => tr!("Windows 记录过 {n} 次无法纠正的读取错误，{date} 以来没有增加", n, date),
    }
}

/// Moves `d.counts` into `d.problems`, except when every count has had its value for
/// SETTLED_DAYS or more: then they come back as texts for a 注意 card. `seen` is this drive's
/// history (None: no serial to tell it apart, so every count counts as new) and is updated.
fn settle(d: &mut Disk, mut seen: Option<&mut std::collections::BTreeMap<String, Seen>>, now: i64) -> Vec<String> {
    let counts = std::mem::take(&mut d.counts);
    // a count read as 0 now is over: the next one is a new fault, not "unchanged since" the old one.
    // Windows' own counter (win_read) can't tell 0 from not read, so its entry stays
    if let Some(m) = seen.as_deref_mut() {
        m.retain(|k, _| {
            let read = match k.as_str() {
                "nvme_media" => d.media_errors.is_some(),
                k => k.strip_prefix("ata").is_some_and(|id| d.attrs.iter().any(|a| a.id == id)),
            };
            !read || counts.iter().any(|c| c.key == k)
        });
    }
    let mut since = Vec::with_capacity(counts.len());
    for c in &counts {
        let t = match seen.as_deref_mut() {
            Some(m) => {
                let e = m.entry(c.key.to_string()).or_insert(Seen { value: c.value, since: now, last: now });
                if e.value != c.value {
                    *e = Seen { value: c.value, since: now, last: now };
                }
                e.last = now;
                e.since
            }
            None => now,
        };
        since.push(t);
    }
    if !counts.is_empty() && since.iter().all(|t| now - t >= SETTLED_DAYS * DAY_MS) {
        return counts
            .iter()
            .zip(&since)
            .map(|(c, t)| {
                let date = chrono::Local.timestamp_millis_opt(*t).single().map(|x| x.format("%Y-%m-%d").to_string()).unwrap_or_default();
                settled_text(c, &date)
            })
            .collect();
    }
    d.problems.extend(counts.iter().map(count_text));
    vec![]
}

fn verdict(d: &mut Disk) {
    let ssd_like = d.bus.eq_ignore_ascii_case("nvme") || d.media == "SSD";
    let hot = d.temp.map(|t| if ssd_like { t >= 70 } else { t >= 55 }).unwrap_or(false);
    let low_life = d.life_left.map(|l| l <= 20).unwrap_or(false);
    let has_data = d.life_left.is_some() || d.temp.is_some() || !d.attrs.is_empty() || d.power_on_hours.is_some();
    // through USB Windows sees no health data and says "Healthy" all the same
    let only_windows = d.usb && d.source == "Windows";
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
    } else if d.removable && !has_data {
        // Windows calls every stick and card "Healthy": it has nothing to judge them by
        d.health = "none".into();
        d.health_text = tr!("没有健康数据");
    } else if has_data || d.health == "good" && !only_windows {
        d.health = "good".into();
        d.health_text = tr!("健康");
    } else {
        d.health = "unknown".into();
        d.health_text = tr!("读不到");
    }
}

/// The size on the card and in the report. A removable drive without one is a reader's empty slot, or
/// a stick whose memory chips no longer answer.
fn show_size(d: &mut Disk) {
    if d.size > 0 {
        d.size_text = fmt_size(d.size);
        return;
    }
    d.size_text = tr!("读不到容量");
    if d.removable {
        d.notes.push(tr!("如果是读卡器，多半是没有插卡；如果是 U 盘，多半是坏了"));
    }
}

/// The SSD makers' own tools, for firmware updates (disk cards), with what a first install from
/// RigWise needs (guide.rs `install`). Packages checked 2026-12-17 (`winget search`, both
/// sources): Samsung Magician is only in the Microsoft Store (XPDDT99J9GKB5C); the others only in
/// winget-pkgs; SanDisk's Dashboard (which also serves WD's SSDs since the 2025 split) in neither.
/// Samsung's own download page (semiconductor.samsung.com/consumer-storage/support/tools/) offered
/// Magician 7.1.1.820 that day while the Store had 9.0.1.950 and the app updated itself to
/// 9.1.0.230, so its link is the Store's page. Signers read from the installers winget downloaded
/// (Get-AuthenticodeSignature, 2026-12-17): Samsung's Store installer, Kingston SSD Manager
/// 1.5.6.5, SK hynix Drive Manager 3.2.0, SeaTools 5.3.1. No 安装 button for two: Micron's server
/// answers programs with a "Request Rejected" page instead of Storage Executive (so winget's hash
/// never matches), and winget's address for the Solidigm Storage Tool answered 404.
pub(crate) const SSD_APPS: &[BrandApp] = &[
    BrandApp {
        name: "Samsung Magician",
        words: &["samsung magician"],
        url: "https://apps.microsoft.com/detail/XPDDT99J9GKB5C",
        winget: &["XPDDT99J9GKB5C"],
        signer: "Samsung Electronics Co., Ltd.",
    },
    BrandApp {
        name: "WD / SanDisk Dashboard",
        // SanDisk's 5.x entry is named just "Dashboard", under the key "Sandisk Dashboard"
        words: &["sandisk dashboard", "ssd dashboard", "wd dashboard", "western digital dashboard"],
        url: "https://www.sandisk.com/support/software",
        winget: &[],
        signer: "",
    },
    BrandApp { name: "Crucial Storage Executive", words: &["storage executive"], url: "https://www.crucial.com/support/storage-executive", winget: &["Crucial.StorageExecutive"], signer: "" },
    BrandApp { name: "Kingston SSD Manager", words: &["kingston ssd manager"], url: "https://www.kingston.com/en/support/technical/ssdmanager", winget: &["Kingston.SSDManager"], signer: "Kingston Technology Company, Inc" },
    BrandApp { name: "Solidigm Storage Tool", words: &["solidigm", "storage tool"], url: "https://www.solidigm.com/support-page/drivers-downloads.html", winget: &["Solidigm.StorageTool"], signer: "" },
    BrandApp { name: "SK hynix Drive Manager", words: &["drive manager"], url: "https://ssd.skhynix.com/download/", winget: &["SKHynix.DriverManager"], signer: "SK hynix Inc." },
    BrandApp { name: "Seagate SeaTools", words: &["seatools"], url: "https://www.seagate.com/support/downloads/seatools/", winget: &["Seagate.SeaTools"], signer: "SEAGATE TECHNOLOGY LLC" },
];

fn tool_for(model: &str) -> Option<Tool> {
    let m = model.to_lowercase();
    let tool = |app: &str, note: String| {
        let a = SSD_APPS.iter().find(|a| a.name == app);
        Some(Tool { label: app.into(), url: a.map(|a| a.url).unwrap_or_default().into(), note, app: None })
    };
    if m.starts_with("samsung mz") || m.starts_with("mz") {
        return tool("", tr!("这是三星 OEM 盘（整机原装，如 PM9A1/PM981），Samsung Magician 不支持。固件只能用整机厂商发布的版本，不要刷零售版（如 980 PRO）的固件"));
    }
    if crate::ssdfw::is_teamgroup(model) {
        let note = tr!("十铨（TEAMGROUP）SSD 的固件工具都在官网下载页，要按型号和现在的固件版本选");
        return Some(Tool { label: tr!("TEAMGROUP 下载页"), url: crate::ssdfw::PAGE.into(), note, app: None });
    }
    if m.contains("samsung") {
        return tool("Samsung Magician", tr!("三星零售 SSD 和移动固态硬盘的固件用 Samsung Magician 升级。新版 Magician 在微软商店发布，三星官网工具页上的下载可能是旧版"));
    }
    if m.starts_with("wd") || m.contains("western digital") || m.contains("sandisk") {
        return tool("WD / SanDisk Dashboard", tr!("西数/闪迪 SSD 的固件用官方 Dashboard 升级，西数和闪迪拆分后由闪迪（Sandisk）发布"));
    }
    // "micron" as a word: USB enclosures report their JMicron bridge ("JMicron Tech") as the model
    if m.contains("crucial") || m.starts_with("ct") && m.contains("ssd") || m.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "micron") {
        return tool("Crucial Storage Executive", tr!("英睿达 SSD 的固件用 Storage Executive 升级"));
    }
    if m.contains("kingston") {
        return tool("Kingston SSD Manager", tr!("金士顿 SSD 的固件用 SSD Manager 升级"));
    }
    if m.contains("solidigm") || m.contains("intel ssd") || m.starts_with("intel") {
        return tool("Solidigm Storage Tool", tr!("Intel/Solidigm SSD 的固件用 Solidigm Storage Tool 升级"));
    }
    if m.contains("sk hynix") || m.starts_with("hfs") || m.contains("platinum p41") {
        return tool("SK hynix Drive Manager", tr!("SK 海力士零售 SSD 的固件用 Drive Manager 升级（OEM 盘请用整机厂商的固件）"));
    }
    if m.starts_with("st") && m.chars().nth(2).map(|c| c.is_ascii_digit()).unwrap_or(false) || m.contains("seagate") {
        return tool("Seagate SeaTools", tr!("希捷硬盘/SSD 的检测和固件工具"));
    }
    None
}

/// The tool's installed version and its 安装 / update line, from the uninstall entries.
fn fill_tool_app(t: &mut Tool, installed: &[crate::apps::InstalledApp]) {
    if let Some(a) = SSD_APPS.iter().find(|a| a.name == t.label) {
        t.app = Some(crate::guide::guide_app(a, crate::guide::find_app(installed, a.words)));
    }
}

// ------------------------------------------------------------------ Windows inventory

/// The partitions (letter, GPT type) hold one for files, and none has a letter: Explorer doesn't show the drive.
/// EFI, reserved and recovery partitions never have one.
fn letterless(parts: &[(String, String)]) -> bool {
    const SYSTEM: [&str; 3] = ["c12a7328-f81f-11d2-ba4b-00a0c93ec93b", "e3c9e316-0b5c-4db8-817d-f92df00215ae", "de94bba4-06d1-4d40-a16a-bfd50179d6ac"];
    parts.iter().all(|(l, _)| l.is_empty()) && parts.iter().any(|(_, t)| !SYSTEM.contains(&t.trim_matches(['{', '}']).to_lowercase().as_str()))
}

fn windows_disks() -> Result<Vec<Disk>, String> {
    // no counters from removable drives: they give none, and asking a card reader for them took 30 s
    // twice in 16 times (`nothing_to_ask`); and none from a drive on Intel's storage driver
    let alone = disks_left_alone();
    let alone_text = alone.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let script = r#"
$d=@(Get-PhysicalDisk | Select-Object DeviceId,FriendlyName,MediaType,BusType,HealthStatus,Size,FirmwareVersion,SerialNumber)
$p=@(Get-Partition -ErrorAction SilentlyContinue | Select-Object DiskNumber,GptType,@{n='DriveLetter';e={if($_.DriveLetter){"$($_.DriveLetter)"}else{''}}})
$w=@(Get-CimInstance Win32_DiskDrive -ErrorAction SilentlyContinue | Select-Object Index,PNPDeviceID,Capabilities)
$c7=@($w | Where-Object { $_.Capabilities -contains 7 } | ForEach-Object { "$($_.Index)" }) + @("$env:KU_ARG0" -split ',')
$r=@()
try { $r=@(Get-PhysicalDisk | Where-Object { $c7 -notcontains $_.DeviceId } | ForEach-Object { $c=$_ | Get-StorageReliabilityCounter -ErrorAction Stop; [pscustomobject]@{DeviceId=$_.DeviceId;Temperature=$c.Temperature;Wear=$c.Wear;PowerOnHours=$c.PowerOnHours;ReadErrorsUncorrected=$c.ReadErrorsUncorrected} }) } catch {}
ConvertTo-Json -InputObject ([pscustomobject]@{disks=$d;parts=$p;rel=$r;pnp=$w}) -Depth 4 -Compress
"#;
    let o = util::powershell(script, &[&alone_text], Duration::from_secs(60))?;
    let Ok(v) = serde_json::from_str::<Value>(o.stdout.trim()) else {
        log(&tr!("读取硬盘列表失败：{e}", e = o.stderr.trim()));
        return Err(if o.timed_out { tr!("Windows 一分钟内没有给出硬盘列表") } else { o.stderr.trim().chars().take(300).collect() });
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
            // of a USB disk it is the enclosure's own: "0" from an ROG Strix Arion (X870E bench, 2027-01-02)
            firmware: if bus == "USB" { String::new() } else { text(&x, &["FirmwareVersion"]) },
            size: num(&x, &["Size"]).unwrap_or(0).max(0) as u64,
            bus: match bus.as_str() {
                "SATA" | "NVMe" | "USB" | "SAS" | "RAID" | "SCSI" | "SD" | "MMC" => bus.clone(),
                "" => String::new(),
                other => other.to_string(),
            },
            media: if media == "SSD" || media == "HDD" { media } else { String::new() },
            usb: bus == "USB",
            alone: alone.contains(&id),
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
        let own: Vec<(String, String)> = parts.iter().filter(|p| num(p, &["DiskNumber"]) == Some(id)).map(|p| (text(p, &["DriveLetter"]), text(p, &["GptType"]))).collect();
        d.letters = own.iter().filter(|(l, _)| !l.is_empty()).map(|(l, _)| format!("{l}:")).collect();
        d.no_letter = d.usb && letterless(&own);
        if let Some(r) = rel.iter().find(|r| text(r, &["DeviceId"]).parse::<i64>().ok() == Some(id)) {
            d.temp = num(r, &["Temperature"]).filter(|t| *t > 0);
            d.power_on_hours = num(r, &["PowerOnHours"]).filter(|t| *t > 0);
            // 0 is a real value only from an NVMe drive: for SATA SSDs Windows also writes it when
            // it has none, which read as "100 % life left"
            if let Some(w) = num(r, &["Wear"]) {
                if d.bus == "NVMe" || (d.media == "SSD" && w > 0) {
                    d.life_left = Some((100 - w).clamp(0, 100));
                }
            }
            if let Some(e) = num(r, &["ReadErrorsUncorrected"]) {
                d.win_read_errors = e.max(0);
            }
        }
        if let Some(w) = pnp.iter().find(|w| num(w, &["Index"]) == Some(id)) {
            d.pnp = text(w, &["PNPDeviceID"]);
            d.removable = w.get("Capabilities").and_then(|c| c.as_array()).is_some_and(|c| c.iter().any(|x| x.as_i64() == Some(7)));
        }
        if d.removable {
            // Get-PhysicalDisk keeps the size of the first card a reader held: 500 GB for a slot that
            // had a 2 TB card in it (Norelsys NS1081, 13900KS, 2026-12-24)
            d.size = media_size(id).unwrap_or(0);
        }
        out.push(d);
    }
    Ok(out)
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

pub(crate) fn windows_build() -> u32 {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuild"))
        .ok()
        .and_then(|b| b.trim().parse().ok())
        .unwrap_or(0)
}

/// Firmware with a published defect (the list is in `known::ssd_firmware`). Returns (true,
/// problem) for an affected drive, (false, note) for one already on fixed firmware or a WD 2 TB
/// drive still on an older Windows, None otherwise.
pub(crate) fn firmware_issue(model: &str, fw: &str, size: u64, build: u32) -> Option<(bool, String)> {
    let hits = crate::known::ssd_firmware(model, fw, size, build);
    let problems: Vec<String> = hits.iter().filter(|h| h.problem).map(|h| h.text.clone()).collect();
    if !problems.is_empty() {
        return Some((true, problems.join(" ")));
    }
    hits.into_iter().find(|h| !h.text.is_empty()).map(|h| (false, h.text))
}

// ------------------------------------------------------------------ scan

const USB_BRIDGES: &[&str] = &["sat", "sntjmicron", "sntasmedia", "sntrealtek", "usbjmicron"];
/// how long smartctl may take for one drive in one mode
const ASK_SECS: u64 = 45;

/// The model of the drive inside a USB enclosure, which Windows knows only by the enclosure's name. Needs
/// administrator rights, and smartctl for every enclosure `usbnvme` can't ask; "" = not known. Not for
/// sticks and card readers (`nothing_to_ask`).
pub(crate) fn inside_enclosure(index: u32) -> String {
    if !util::is_admin() {
        return String::new();
    }
    if let Some(model) = crate::usbnvme::model(index as i64) {
        return model;
    }
    let Some(exe) = smartctl_path() else { return String::new() };
    for bridge in USB_BRIDGES {
        let asked = std::time::Instant::now();
        let model = smartctl_json(&exe.to_string_lossy(), &["-j", "-i", "-d", bridge, &format!("/dev/pd{index}")], 10).map(|v| text(&v, &["model_name"])).unwrap_or_default();
        if !model.is_empty() || asked.elapsed() >= Duration::from_secs(10) {
            return model;
        }
    }
    String::new()
}

// ------------------------------------------------------------------ native NVMe (no smartctl, no admin)

fn open_path(path: &str) -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    let path = windows::core::HSTRING::from(path);
    // access 0: enough for property queries, and allowed without admin
    unsafe { CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()
}

fn query(index: i64, input: &[u8], out_len: usize) -> Option<Vec<u8>> {
    control(index, windows::Win32::System::Ioctl::IOCTL_STORAGE_QUERY_PROPERTY, input, out_len)
}

fn control(index: i64, code: u32, input: &[u8], out_len: usize) -> Option<Vec<u8>> {
    control_at(&format!(r"\\.\PhysicalDrive{index}"), code, input, out_len)
}

fn control_at(path: &str, code: u32, input: &[u8], out_len: usize) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    let h = open_path(path)?;
    let mut out = vec![0u8; out_len];
    let mut got = 0u32;
    let r = unsafe {
        DeviceIoControl(
            h,
            code,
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

/// A drive whose medium can be taken out, a stick or a card reader (STORAGE_DEVICE_DESCRIPTOR.RemovableMedia).
pub(crate) fn removable_media(index: i64) -> bool {
    // STORAGE_PROPERTY_QUERY: StorageDeviceProperty, PropertyStandardQuery
    query(index, &[0u8; 12], 1024).and_then(|b| b.get(10).copied()).is_some_and(|x| x != 0)
}

/// The size of the card or stick that is in a drive now, from the drive itself (no admin rights).
/// None: nothing in it, or no answer.
fn media_size(index: i64) -> Option<u64> {
    geometry_size(&control(index, windows::Win32::System::Ioctl::IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], 256)?)
}

/// DiskSize in a DISK_GEOMETRY_EX, behind the 24 bytes of its DISK_GEOMETRY.
fn geometry_size(b: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(24..32)?.try_into().ok()?)).filter(|n| *n > 0)
}

// ------------------------------------------------------------------ which driver a disk is on
//
// Intel's RST / VMD storage driver (iaStorVD) writes past the end of Windows' buffer when it is asked
// for NVMe data the way `nvme_data` asks (IOCTL_STORAGE_QUERY_PROPERTY, property 50). Kernel memory is
// damaged, and Windows stops a moment later with 0x139, first parameter 0x1D, in whatever driver
// frees memory next. Up to 0.9.8 RigWise asked every disk, half a second after its window came up. So
// it asks a disk only when the controller's driver is one that is known to answer: see docs/notes/care.md.

/// What RigWise itself may ask a disk beyond what Windows asks every disk.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Asks {
    /// the drive's NVMe data and its temperature
    Nvme,
    /// only its temperature
    Temperature,
    Nothing,
}

/// By the driver of the device the disk hangs on. A list of what is known to work: an unknown driver,
/// or one that couldn't be read, is asked nothing.
fn may_ask(driver: Option<&str>) -> Asks {
    match driver.map(str::to_ascii_lowercase).as_deref() {
        Some("stornvme") => Asks::Nvme,
        Some("storahci" | "atapi" | "uaspstor" | "usbstor") => Asks::Temperature,
        _ => Asks::Nothing,
    }
}

/// Intel's RST, VMD and VROC storage drivers: iaStorVD, iaStorAC, iaStorAVC, iaStorB, iaVROC …
fn intels(driver: &str) -> bool {
    let d = driver.to_ascii_lowercase();
    d.starts_with("iastor") || d.starts_with("iavroc")
}

/// (disk number, PnP instance id) of every disk that is there. The numbers are asked for again only
/// when a disk came or went: the monitor needs them every five seconds.
fn disk_instances() -> Vec<(i64, String)> {
    static LAST: std::sync::Mutex<(Vec<String>, Vec<(i64, String)>)> = std::sync::Mutex::new((Vec::new(), Vec::new()));
    let paths = crate::pcie::disk_interfaces();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.0 != paths || last.1.len() != paths.len() {
        let number = |p: &str| {
            // STORAGE_DEVICE_NUMBER: DeviceType, DeviceNumber, PartitionNumber
            let b = control_at(p, windows::Win32::System::Ioctl::IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], 12)?;
            Some(u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as i64)
        };
        last.1 = paths.iter().filter_map(|p| Some((number(p)?, crate::pcie::interface_instance(p)?))).collect();
        last.0 = paths;
    }
    last.1.clone()
}

/// The PnP instance id of a disk by its number.
pub(crate) fn instance_of(index: i64) -> Option<String> {
    disk_instances().into_iter().find(|d| d.0 == index).map(|d| d.1)
}

/// The driver of the controller a disk hangs on, as its Windows service: "stornvme", "iaStorVD".
fn driver_of(index: i64) -> Option<String> {
    crate::pcie::disk_driver(&instance_of(index)?)
}

fn asks(index: i64) -> Asks {
    if index < 0 { Asks::Nothing } else { may_ask(driver_of(index).as_deref()) }
}

/// Whether other programs that ask NVMe drives for their data must leave this disk out as well:
/// smartctl, and Windows' own reliability counters. A SATA drive on the same driver is asked with ATA
/// commands instead. `bus`: STORAGE_BUS_TYPE, None = not told.
fn left_alone(driver: Option<&str>, bus: Option<u32>) -> bool {
    const ATA: u32 = 3;
    const SATA: u32 = 11;
    driver.is_some_and(intels) && !matches!(bus, Some(ATA | SATA))
}

/// The numbers of the disks `left_alone` names.
pub(crate) fn disks_left_alone() -> Vec<i64> {
    // STORAGE_DEVICE_DESCRIPTOR.BusType, which Windows itself asks every disk for
    let bus = |i: i64| Some(u32::from_le_bytes(query(i, &[0u8; 12], 1024)?.get(28..32)?.try_into().ok()?));
    disk_instances().into_iter().filter(|(i, id)| left_alone(crate::pcie::disk_driver(id).as_deref(), bus(*i))).map(|d| d.0).collect()
}

/// NVMe data through Windows' own NVMe driver (IOCTL_STORAGE_QUERY_PROPERTY, protocol-specific
/// property; no admin rights): `kind` 1 = identify (`value` = CNS), 2 = log page (`value` = page).
/// None without asking when the disk is on any other driver (`may_ask`).
pub(crate) fn nvme_data(index: i64, kind: u32, value: u32, len: usize) -> Option<Vec<u8>> {
    if asks(index) != Asks::Nvme {
        return None;
    }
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

/// The drive's own thermal throttling (NVMe health log bytes 216–231: "Thermal Management Temperature 1/2
/// Transition Count" and "Total Time" in seconds; 1 = light, 2 = heavy throttling). smartctl prints them
/// only as text, never in its JSON, so they come from Windows' NVMe driver (`nvme_value`), with or without
/// admin rights. The 13900KS's Netac NVMe SSD 1TB: once, 40 s (2026-12-17).
fn thermal_notes(d: &mut Disk, n: &Value) {
    // 0xFFFFFFFF = a drive that fills unused fields with ones
    let get = |k: &str| num(n, &[k]).filter(|&x| x > 0 && x < u32::MAX as i64).unwrap_or(0);
    let (light, heavy) = (get("thermal_temp_1_transition_count"), get("thermal_temp_2_transition_count"));
    let secs = get("thermal_temp_1_total_time") + get("thermal_temp_2_total_time");
    if light + heavy == 0 {
        return;
    }
    let n = light + heavy;
    d.notes.push(if secs == 0 {
        tr!("硬盘因为温度高自己降过 {n} 次速", n)
    } else if secs < 120 {
        tr!("硬盘因为温度高自己降过 {n} 次速，一共 {s} 秒", n, s = secs)
    } else {
        tr!("硬盘因为温度高自己降过 {n} 次速，一共 {m} 分钟", n, m = (secs + 30) / 60)
    });
    if heavy > 0 {
        d.notes.push(tr!("其中 {n} 次是重度降速（速度降得更多）：可以给硬盘加散热片，或让机箱风道吹到它", n = heavy));
    }
}

/// The sensors a drive reports beside its (composite) temperature, NVMe health log bytes 200–215. Where
/// each one sits is up to the maker, and most drives have none, one or two of the eight.
fn temp_sensors(n: &Value) -> Vec<TempSensor> {
    let list = n.get("temperature_sensors").and_then(|t| t.as_array());
    // null = a gap; 0 °C and what unused fields filled with ones come to are no readings either
    list.into_iter().flatten().zip(1..=8).filter_map(|(t, n)| t.as_i64().filter(|c| (1..150).contains(c)).map(|c| TempSensor { n, c })).collect()
}

/// The health log in the same shape smartctl reports it, so the same code reads both. The thermal
/// throttling fields are named here only: smartctl's JSON has none.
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
            // Kelvin, 0 = no such sensor
            "temperature_sensors": (0..8).map(|i| le(b, 200 + 2 * i, 2) as i64).map(|k| (k > 0).then_some(k - 273)).collect::<Vec<_>>(),
            "thermal_temp_1_transition_count": le(b, 216, 4) as u64,
            "thermal_temp_2_transition_count": le(b, 220, 4) as u64,
            "thermal_temp_1_total_time": le(b, 224, 4) as u64,
            "thermal_temp_2_total_time": le(b, 228, 4) as u64,
        }
    })
}

/// Drive temperature in °C via the storage temperature property (NVMe and many SATA SSDs), else
/// an NVMe drive's composite temperature from its health log: the 9800X3D's ZHITAI TiPro9000
/// (firmware ZTA31001, Windows' NVMe driver) answers the property without a reading while its
/// health log has one (43 °C, as smartctl and Get-StorageReliabilityCounter said, 2026-12-21),
/// so the live monitor showed no temperature for that boot drive.
/// With it the NVMe drive's own sensors, from the same log.
pub fn drive_temps(index: i64) -> (Option<i64>, Vec<TempSensor>) {
    let log = nvme_log(index);
    let temp = property_temp(index).or_else(|| {
        let k = le(log.as_ref()?, 1, 2) as i64;
        (k > 233 && k < 423).then_some(k - 273)
    });
    let sensors = log.map(|b| nvme_value(&b)).and_then(|v| v.get("nvme_smart_health_information_log").map(temp_sensors)).unwrap_or_default();
    (temp, sensors)
}

fn property_temp(index: i64) -> Option<i64> {
    if asks(index) == Asks::Nothing {
        return None;
    }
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

/// What the SSD in a USB enclosure said of itself (`usbnvme::smart`). Its names count in any case; Windows'
/// own count of read errors and the named source give way only to a health log.
fn from_enclosure(d: &mut Disk, v: &Value) {
    let health = has_counters(v);
    if health {
        d.win_read_errors = 0;
        d.counts.clear();
    }
    apply_smart(d, v);
    if health {
        d.source = tr!("硬盘盒里的 SSD 自己（不需要 smartmontools）");
    }
}

/// It runs the newest firmware the maker's list has: nothing to pick on the tool page.
fn newest(fw: &Option<crate::ssdfw::Guide>) -> bool {
    fw.as_ref().is_some_and(|g| g.steps.is_empty())
}

// ------------------------------------------------------------------ without WMI and smartctl

/// What Windows itself asks a SATA drive about every hour (IOCTL_STORAGE_PREDICT_FAILURE): whether the drive
/// expects to fail, and its SMART values, twelve bytes each behind a version of two.
fn ata_smart(b: &[u8], model: &str) -> Option<Value> {
    let bogus = model.to_ascii_uppercase().contains("MX500");
    let failing = b.get(..4)?.iter().any(|x| *x != 0);
    let raw = |a: &[u8]| le(a, 5, 6) as u64;
    let table: Vec<&[u8]> = b.get(4 + 2..4 + 362).unwrap_or_default().chunks_exact(12).filter(|a| a[0] != 0).collect();
    let one = |id: u8| table.iter().find(|a| a[0] == id).map(|a| raw(a));
    let rows: Vec<Value> = table
        .iter()
        .filter_map(|a| {
            // only counts that mean the same on every drive; Crucial's MX500 shows 197 for a moment during its own writes
            let (name, count) = match a[0] {
                5 => ("Reallocated_Sector_Ct", raw(a) & 0xFFFF),
                197 if !bogus => ("Current_Pending_Sector", raw(a) & 0xFFFF_FFFF),
                198 => ("Offline_Uncorrectable", raw(a) & 0xFFFF_FFFF),
                199 => ("UDMA_CRC_Error_Count", raw(a) & 0xFFFF_FFFF),
                _ => return None,
            };
            Some(serde_json::json!({ "id": a[0], "name": name, "value": a[3], "worst": a[4], "raw": { "value": count, "string": count.to_string() } }))
        })
        .collect();
    if table.is_empty() && !failing {
        return None;
    }
    Some(serde_json::json!({
        "smart_status": { "passed": !failing },
        "ata_smart_attributes": { "table": rows },
        "temperature": { "current": one(194).or(one(190)).map(|t| t & 0xFF).filter(|t| (1..100).contains(t)) },
        "power_on_time": { "hours": one(9).map(|h| h & 0xFF_FFFF) },
        "power_cycle_count": one(12).map(|n| n & 0xFFFF_FFFF),
    }))
}

/// A disk as far as it can be judged with nothing but its own answers: for the rescue mode, which can count on
/// neither WMI nor smartctl. The same disks are left alone as everywhere else.
pub(crate) fn by_itself(index: i64, model: &str, size: u64, removable: bool, letters: &[String]) -> Disk {
    const BUS: [(u32, &str); 5] = [(3, "ATA"), (7, "USB"), (8, "RAID"), (11, "SATA"), (17, "NVMe")];
    let bus = query(index, &[0u8; 12], 1024).and_then(|b| Some(u32::from_le_bytes(b.get(28..32)?.try_into().ok()?)));
    let name = BUS.iter().find(|b| Some(b.0) == bus).map(|b| b.1).unwrap_or_default();
    let mut d = Disk { index, model: model.into(), size, removable, letters: letters.to_vec(), bus: name.into(), usb: name == "USB", alone: disks_left_alone().contains(&index), ..Default::default() };
    if !removable && !d.alone {
        match asks(index) {
            Asks::Nvme => {
                if let Some(b) = nvme_log(index) {
                    apply_smart(&mut d, &nvme_value(&b));
                }
            }
            Asks::Temperature => {
                if let Some(v) = control(index, windows::Win32::System::Ioctl::IOCTL_STORAGE_PREDICT_FAILURE, &[], 4 + 512).as_deref().and_then(|b| ata_smart(b, model)) {
                    apply_smart(&mut d, &v);
                }
            }
            Asks::Nothing => {}
        }
    }
    show_size(&mut d);
    settle(&mut d, None, 0);
    verdict(&mut d);
    d
}

pub fn scan(rep: &Reporter) -> DiskScan {
    let mut out = DiskScan { admin: util::is_admin(), ..Default::default() };
    rep.send("disks", "run", &tr!("正在读取硬盘列表…"));
    let mut disks = windows_disks().unwrap_or_else(|e| {
        out.error = e;
        Vec::new()
    });
    // the drive's own firmware and serial: also what smartctl's output is matched by
    for d in disks.iter_mut().filter(|d| d.index >= 0 && !d.usb && d.bus.eq_ignore_ascii_case("NVMe")) {
        if let Some((fw, sn)) = nvme_identify(d.index) {
            d.firmware = pick_firmware(&d.firmware, Some(&fw));
            if !sn.is_empty() {
                d.serial = sn;
            }
        }
    }
    // disks whose smartctl reading held the error counters, not just the overall verdict
    let mut counted: Vec<usize> = Vec::new();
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
            // its own search opens every disk and asks NVMe drives who they are, so with one that must be
            // left alone the others are named to it one by one
            let devs = if !disks_left_alone().is_empty() {
                named_to_smartctl(&disks)
            } else {
                smartctl_json(&exe_s, &["--scan-open", "-j"], 90)
                    .and_then(|v| v.get("devices").and_then(|d| d.as_array()).cloned())
                    .unwrap_or_default()
            };
            // disks that already got smartctl data in this loop
            let mut filled: Vec<usize> = Vec::new();
            for dev in devs {
                let name = text(&dev, &["name"]);
                let ty = text(&dev, &["type"]);
                if name.is_empty() || name.starts_with("/dev/csmi") {
                    continue;
                }
                let idx = dev_index(&name);
                let known = idx.and_then(|i| disks.iter().find(|d| d.index == i));
                if known.is_some_and(|d| nothing_to_ask(d, &ty)) {
                    continue;
                }
                let usb_disk = known.is_some_and(|d| d.usb);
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
                    let asked = std::time::Instant::now();
                    match smartctl_json(&exe_s, &args, ASK_SECS) {
                        Some(v) if has_smart(&v) => {
                            got = Some((t.clone(), v));
                            break;
                        }
                        // no answer at all: the other modes would only wait as long again
                        None if asked.elapsed() >= Duration::from_secs(ASK_SECS) => {
                            log(&format!("smartctl {name}: no answer in {ASK_SECS} s"));
                            break;
                        }
                        _ => {}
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
                if only_the_reader(d, &v) {
                    continue;
                }
                // smartctl's counters replace Windows' rougher ones; a verdict alone (some USB
                // bridges pass only that) keeps what Windows counted
                if has_counters(&v) {
                    d.win_read_errors = 0;
                    d.counts.clear();
                    counted.push(p);
                }
                apply_smart(d, &v);
                d.source = if d.usb && !t.is_empty() && t != "nvme" && t != "ata" {
                    tr!("smartctl（USB 桥接模式 {t}）", t)
                } else {
                    "smartctl".into()
                };
            }
        }
    }
    // NVMe drives smartctl didn't cover: ask Windows' own NVMe driver
    for (i, d) in disks.iter_mut().enumerate() {
        if d.source == "Windows" && d.index >= 0 && d.bus.eq_ignore_ascii_case("NVMe") {
            if let Some(log) = nvme_log(d.index) {
                d.win_read_errors = 0;
                d.counts.clear();
                apply_smart(d, &nvme_value(&log));
                d.source = tr!("Windows NVMe 驱动（不需要 smartmontools）");
            }
        } else if d.source == "smartctl" && d.index >= 0 && d.bus.eq_ignore_ascii_case("NVMe") {
            let native = nvme_log(d.index).map(|l| nvme_value(&l));
            if let (Some(v), false) = (&native, counted.contains(&i)) {
                // smartctl gave only its verdict (a bridge, an old smartctl): the drive's own health
                // log fills in what it lacks, media errors and wear among them (0.8.18 review)
                let (temp, hours, cycles) = (d.temp, d.power_on_hours, d.power_cycles);
                d.win_read_errors = 0;
                d.counts.clear();
                apply_smart(d, v);
                d.temp = d.temp.or(temp);
                d.power_on_hours = d.power_on_hours.or(hours);
                d.power_cycles = d.power_cycles.or(cycles);
                d.source = tr!("smartctl + Windows NVMe 驱动");
            } else if let Some(v) = native {
                // smartctl's JSON has no thermal throttling counters; and the drive's critical
                // warning counts whichever way it was read
                if let Some(n) = v.get("nvme_smart_health_information_log") {
                    thermal_notes(d, n);
                    // an older smartctl leaves the sensors out as well
                    if d.temps.is_empty() {
                        d.temps = temp_sensors(n);
                    }
                    critical_warnings(d, num(n, &["critical_warning"]).unwrap_or(0));
                }
            }
        } else if d.source == "Windows" && d.usb && !d.removable && !d.alone && out.admin {
            if let Some(v) = crate::usbnvme::smart(d.index) {
                from_enclosure(d, &v);
            }
        }
        if d.temp.is_none() && d.index >= 0 {
            d.temp = drive_temps(d.index).0;
        }
    }
    let build = windows_build();
    let _g = HISTORY_LOCK.lock();
    let hist_file = util::private_dir().map(|p| p.join(HISTORY_FILE));
    let mut hist: History = hist_file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let before = serde_json::to_vec(&hist).unwrap_or_default();
    let now = chrono::Utc::now().timestamp_millis();
    // read once, only when a disk has a maker tool
    let mut installed: Option<Vec<crate::apps::InstalledApp>> = None;
    for d in disks.iter_mut() {
        show_size(d);
        if d.bus.is_empty() && d.usb {
            d.bus = "USB".into();
        }
        if d.win_read_errors > 0 {
            d.counts.push(ErrCount { key: "win_read", value: d.win_read_errors });
        }
        let seen = disk_key(d).map(|k| hist.entry(k).or_default());
        let old = settle(d, seen, now);
        match firmware_issue(&d.model, &d.firmware, d.size, build) {
            Some((true, p)) => d.problems.push(p),
            Some((false, n)) => d.notes.push(n),
            None => {}
        }
        if d.bus.eq_ignore_ascii_case("NVMe") && !d.pnp.is_empty() {
            d.link = crate::pcie::of_nvme_disk(&d.pnp);
            d.link_note = d.link.as_ref().map(link_note).unwrap_or_default();
        }
        if !old.is_empty() && d.problems.is_empty() {
            d.health = "warn".into();
        }
        verdict(d);
        if !old.is_empty() {
            d.problems.splice(0..0, old);
            d.notes.push(tr!("这些是硬盘自己的累计记录，不会清零。只要数字不再变大，就不用急着换盘；重要数据记得备份，数字一变大就该换了"));
        }
        if d.alone {
            d.notes.push(tr!("这块盘由 Intel 的存储驱动（RST / VMD）管理。这个驱动收到读取温度和健康数据的请求后，可能让 Windows 蓝屏，所以机灵不读它的这些数据，上面只是 Windows 的基本判断"));
        } else if d.source == "Windows" && d.health == "good" && d.life_left.is_none() {
            d.notes.push(tr!("这是 Windows 的基本判断；寿命、写入量、错误记录需要管理员权限 + smartmontools 才能读到"));
        }
        if d.no_letter && d.size > 0 {
            d.notes.push(tr!("它没有盘符，所以在“此电脑”里看不到。可以在 Windows 的“磁盘管理”里给它添加一个；上面的东西都不要的话，也可以用这一页下面的“清空整块硬盘”重新格式化"));
        }
        if d.health == "none" && d.size > 0 {
            d.notes.push(tr!("U 盘和存储卡不提供健康数据，看不出好坏；重要的文件请另外存一份"));
        }
        if d.health == "unknown" && !d.alone {
            d.notes.push(if d.usb && !out.admin && crate::usbnvme::can_ask(d.index) {
                tr!("这块盘隔着 USB，Windows 看不到它的健康数据。以管理员身份运行机灵，就能直接读到")
            } else if d.usb && (!out.admin || exe.is_none()) {
                tr!("这块盘隔着 USB，Windows 看不到它的健康数据。要读到寿命、写入量和错误记录，需要管理员权限和 smartmontools")
            } else if d.usb {
                tr!("U 盘和部分移动硬盘盒不支持 SMART，读不到寿命信息")
            } else if !out.admin {
                tr!("以管理员身份运行才能读到详细的健康数据")
            } else {
                tr!("这块盘没有提供 SMART 数据")
            });
        }
        // a USB stick or an enclosure takes no firmware tool, whatever name it gives
        d.fw = if d.usb { None } else { crate::ssdfw::guide(&d.model, &d.firmware) };
        d.tool = tool_for(&d.model).filter(|_| !(d.usb && crate::ssdfw::is_teamgroup(&d.model)) && !newest(&d.fw));
        if let Some(t) = d.tool.as_mut() {
            fill_tool_app(t, installed.get_or_insert_with(crate::apps::installed_apps));
        }
    }
    hist.retain(|_, m| {
        m.retain(|_, s| now - s.last < HISTORY_KEEP_DAYS * DAY_MS);
        !m.is_empty()
    });
    if let Some(f) = &hist_file {
        if serde_json::to_vec(&hist).unwrap_or_default() != before {
            if let Err(e) = util::write_atomic(f, &serde_json::to_vec_pretty(&hist).unwrap_or_default()) {
                log(&tr!("没能保存硬盘错误记录：{e}", e));
            }
        }
    }
    drop(_g);
    disks.sort_by_key(|d| (d.index < 0, d.index));
    // NVMe drives come complete from Windows' own driver: with only those (13900KS: one Netac NVMe
    // drive), neither smartmontools nor admin rights would add anything to the page
    let unread: Vec<&Disk> = disks.iter().filter(|d| d.source == "Windows" && d.health != "none" && !d.alone).collect();
    // what administrator rights alone would read: smartmontools isn't needed for these
    let rights_do = !out.admin && unread.iter().all(|d| crate::usbnvme::can_ask(d.index));
    out.note = if !disks.is_empty() && unread.is_empty() {
        String::new()
    } else if exe.is_none() && !rights_do {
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
    let exe = crate::winget_exe::program()?;
    let o = crate::apps::winget_retry(|| {
        util::run(
            &exe.to_string_lossy(),
            &["install", "--id", "smartmontools.smartmontools", "-e", "--silent", "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"],
            Duration::from_secs(15 * 60),
        )
    })?;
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
    fn no_tool_page_for_the_newest_firmware() {
        let g = |fw: &str| crate::ssdfw::guide("T-FORCE TM8FFS002T", fw);
        assert!(super::newest(&g("050g05E7")));
        assert!(g("050g020U").is_some() && !super::newest(&g("050g020U")));
        // a drive the list doesn't know keeps the link
        assert!(!super::newest(&g("made up")) && !super::newest(&crate::ssdfw::guide("Samsung SSD 980 PRO 2TB", "5B2QGXA7")));
    }

    /// A stick or a card has no health data: neither the reader's "passed" at 0 °C nor Windows'
    /// "Healthy" makes it healthy. What does say something still counts.
    #[test]
    fn a_drive_without_a_letter_is_told() {
        let p = |l: &str, t: &str| (l.to_string(), t.to_string());
        let (basic, reserved) = ("{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}", "{E3C9E316-0B5C-4DB8-817D-F92DF00215AE}");
        // a card in a slot that Windows gives no letter: an MBR partition has no GPT type
        assert!(letterless(&[p("", "")]) && letterless(&[p("", reserved), p("", basic)]));
        assert!(!letterless(&[p("G", "")]) && !letterless(&[p("", reserved), p("D", basic)]));
        // empty, or set up and never partitioned: nothing to look at
        assert!(!letterless(&[]) && !letterless(&[p("", reserved)]));
    }

    #[test]
    fn a_card_reader_knows_nothing_of_its_card() {
        // smartctl 7.5 -x -d scsi, Anker USB-C hub (Norelsys NS1081) with a 512 GB microSD card
        let ns1081: Value = serde_json::from_str(
            r#"{"scsi_vendor":"NORELSYS","scsi_product":"1081CS0","user_capacity":{"blocks":977240064,"bytes":500346912768},
                "smart_support":{"available":true,"enabled":true},"smart_status":{"passed":true},"temperature":{"current":0,"drive_trip":0}}"#,
        )
        .unwrap();
        let card = || Disk { index: 1, usb: true, removable: true, bus: "USB".into(), health: "good".into(), source: "Windows".into(), ..Default::default() };
        assert!(has_smart(&ns1081) && only_the_reader(&card(), &ns1081));
        // so it isn't even asked; an enclosure and a stick with an SSD inside are
        assert!(nothing_to_ask(&card(), "scsi"));
        assert!(!nothing_to_ask(&Disk { removable: false, ..card() }, "scsi") && !nothing_to_ask(&card(), "sat"));
        let mut d = card();
        verdict(&mut d);
        assert_eq!(d.health, "none");
        // the same answer from an enclosure with a fixed drive: the verdict counts, 0 °C isn't a reading
        let mut d = Disk { removable: false, ..card() };
        assert!(!only_the_reader(&d, &ns1081));
        apply_smart(&mut d, &ns1081);
        d.source = "smartctl".into();
        verdict(&mut d);
        assert_eq!((d.health.as_str(), d.temp), ("good", None));
        // a stick with an SSD inside that gives its counters, a verdict of "failing", and Windows' warning
        let full: Value = serde_json::json!({ "smart_status": { "passed": true }, "temperature": { "current": 34 }, "ata_smart_attributes": { "table": [{ "id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "raw": { "value": 0 } }] } });
        let failing: Value = serde_json::json!({ "smart_status": { "passed": false } });
        for (v, health) in [(&full, "good"), (&failing, "bad")] {
            let mut d = card();
            assert!(!only_the_reader(&d, v));
            apply_smart(&mut d, v);
            verdict(&mut d);
            assert_eq!(d.health, health);
        }
        let mut d = Disk { health: "warn".into(), ..card() };
        verdict(&mut d);
        assert_eq!(d.health, "warn");
    }

    /// Windows calls every drive behind USB "Healthy": that alone isn't shown as such. What the SSD in the
    /// enclosure says of itself replaces it, and its names count even without a health log.
    #[test]
    fn an_enclosure_isn_t_healthy_unread() {
        let drive = || Disk { index: 1, model: "ROG ESD-S1C".into(), serial: "BOX".into(), usb: true, bus: "USB".into(), media: "SSD".into(), health: "good".into(), source: "Windows".into(), win_read_errors: 2, ..Default::default() };
        let mut d = drive();
        verdict(&mut d);
        assert_eq!(d.health, "unknown");
        // an internal drive keeps Windows' verdict, and so does a warning
        let mut d = Disk { usb: false, bus: "SATA".into(), ..drive() };
        verdict(&mut d);
        assert_eq!(d.health, "good");
        let mut d = Disk { health: "warn".into(), ..drive() };
        verdict(&mut d);
        assert_eq!(d.health, "warn");

        let mut log = vec![0u8; 512];
        log[1..3].copy_from_slice(&313u16.to_le_bytes());
        (log[3], log[4], log[128]) = (100, 10, 130);
        let mut v = nvme_value(&log);
        v["model_name"] = "SAMSUNG MZVL22T0HBLB-00B00".into();
        v["serial_number"] = "INSIDE".into();
        let mut d = drive();
        from_enclosure(&mut d, &v);
        verdict(&mut d);
        assert_eq!((d.model.as_str(), d.serial.as_str(), d.health.as_str()), ("SAMSUNG MZVL22T0HBLB-00B00", "INSIDE", "good"));
        assert_eq!((d.life_left, d.temp, d.power_on_hours, d.win_read_errors), (Some(100), Some(40), Some(130), 0));
        assert_ne!(d.source, "Windows");

        // it named itself, but gave no health log
        let mut d = drive();
        from_enclosure(&mut d, &serde_json::json!({ "model_name": "SAMPLE SSD" }));
        verdict(&mut d);
        assert_eq!((d.model.as_str(), d.health.as_str(), d.source.as_str(), d.win_read_errors), ("SAMPLE SSD", "unknown", "Windows", 2));
    }

    /// The size of a card is what its drive says: DISK_GEOMETRY_EX of the 2 TB card in the NS1081.
    #[test]
    fn a_card_s_size_comes_from_its_drive() {
        let mut b = vec![0u8; 24]; // cylinders, media type, tracks, sectors, bytes per sector
        b.extend(1_891_293_462_528u64.to_le_bytes());
        b.extend([0; 8]);
        assert_eq!(geometry_size(&b), Some(1_891_293_462_528));
        // nothing in the slot, and an answer that is too short: no size, not "0 B"
        assert_eq!(geometry_size(&[0; 40]), None);
        assert_eq!(geometry_size(&b[..30]), None);
        let shown = |removable, size| {
            let mut d = Disk { removable, size, ..Default::default() };
            show_size(&mut d);
            (d.size_text, d.notes.len())
        };
        assert_eq!(shown(true, 1_891_293_462_528), ("1.72 TB".to_string(), 0));
        assert_eq!(shown(true, 0), ("读不到容量".to_string(), 1));
        assert_eq!(shown(false, 0), ("读不到容量".to_string(), 0));
    }

    /// A smartctl verdict without counters keeps Windows' read errors; counters replace them; the
    /// drive's own firmware wins over Windows' copy, and a critical warning is listed once.
    /// Only a smartctl that passes the check is taken from PATH, and never one in a relative folder.
    #[test]
    fn smartctl_from_path() {
        let t = std::env::temp_dir().join(format!("rwsmart{}", std::process::id()));
        let (bad, good) = (t.join("bad"), t.join("good"));
        for d in [&bad, &good] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("smartctl.exe"), "x").unwrap();
        }
        let path = format!(r#".;bad;{};"{}""#, bad.display(), good.display());
        let any = super::find_smartctl(&path, &|_| true);
        let checked = super::find_smartctl(&path, &|p| p.starts_with(&good));
        let none = super::find_smartctl(&path, &|_| false);
        let _ = std::fs::remove_dir_all(&t);
        // a PC with smartmontools in Program Files uses that one in every case
        if none.is_none() {
            assert_eq!(any, Some(bad.join("smartctl.exe")));
            assert_eq!(checked, Some(good.join("smartctl.exe")));
        }
    }

    #[test]
    fn smartctl_replaces_only_what_it_has() {
        use super::*;
        let verdict: Value = serde_json::json!({ "smart_status": { "passed": true } });
        let full: Value = serde_json::json!({ "smart_status": { "passed": true }, "ata_smart_attributes": { "table": [{ "id": 5, "name": "Reallocated_Sector_Ct", "value": 100, "raw": { "value": 0 } }] } });
        assert!(has_smart(&verdict) && !has_counters(&verdict));
        assert!(has_counters(&full));
        // an empty NVMe log holds no counters and keeps what Windows counted
        assert!(!has_counters(&serde_json::json!({ "nvme_smart_health_information_log": {} })));
        assert!(has_counters(&serde_json::json!({ "nvme_smart_health_information_log": { "media_errors": 0 } })));
        assert_eq!(pick_firmware("", Some("EIFM31.6")), "EIFM31.6");
        assert_eq!(pick_firmware(" 3B2QGXA7 ", Some("")), "3B2QGXA7");
        assert_eq!(pick_firmware("garbled", Some("4B2QJXD7")), "4B2QJXD7");
        let mut d = Disk::default();
        critical_warnings(&mut d, 0x05);
        critical_warnings(&mut d, 0x01);
        assert_eq!(d.problems.len(), 2, "{:?}", d.problems);
    }

    #[test]
    fn known_firmware_defects() {
        use super::firmware_issue as f;
        const TB2: u64 = 2_000_398_934_016;
        // this PC's 980 PRO is on the fixed firmware
        assert!(matches!(f("Samsung SSD 980 PRO 2TB", "5B2QGXA7", TB2, 26300), Some((false, _))));
        assert!(matches!(f("Samsung SSD 980 PRO 1TB", "3B2QGXA7", TB2 / 2, 19045), Some((true, _))));
        assert!(matches!(f("Samsung SSD 990 PRO 2TB", "0B2QJXD7", TB2, 26100), Some((true, _))));
        // 4B fixed the health drop but not the "not recognised / blue screen" problem fixed in 7B
        assert!(matches!(f("Samsung SSD 990 PRO with Heatsink 2TB", "4B2QJXD7", TB2, 26100), Some((true, _))));
        assert!(matches!(f("Samsung SSD 990 PRO with Heatsink 2TB", "8B2QJXD7", TB2, 26100), Some((false, _))));
        // another firmware line (990 PRO 4 TB) and older 980 PRO builds aren't judged
        assert_eq!(f("Samsung SSD 990 PRO 4TB", "0B8QJXD7", 2 * TB2, 26100), None);
        assert_eq!(f("Samsung SSD 980 PRO 1TB", "2B2QGXA7", TB2 / 2, 26100), None);
        // WD 2 TB: a crash on 24H2 and later, a warning before it, a note on fixed firmware; other sizes fine
        assert!(matches!(f("WD_BLACK SN770 2TB", "731100WD", TB2, 26100), Some((true, _))));
        assert!(matches!(f("WD_BLACK SN770 2TB", "731100WD", TB2, 22631), Some((false, _))));
        assert!(matches!(f("WD Blue SN580 2TB", "281040WD", TB2, 26300), Some((true, _))));
        assert!(matches!(f("WD Blue SN5000 2TB", "291010WD", TB2, 26300), Some((true, _))));
        assert!(matches!(f("WD_BLACK SN770 2TB", "731130WD", TB2, 26100), Some((false, _))));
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

    /// The whole disk scan as the disk page gets it: model, source, health, problems and notes per disk
    #[test]
    #[ignore]
    fn live_disk_scan() {
        let s = super::scan(&crate::progress::Reporter::silent("disks"));
        println!("smartctl: {} · admin {}", s.smartctl, s.admin);
        for d in &s.disks {
            println!("{} [{}] {} · removable {} · {} {} · {:?} °C · source {}\n  problems {:?}\n  notes {:?}\n  tool {:?}", d.model, d.bus, d.size_text, d.removable, d.health, d.health_text, d.temp, d.source, d.problems, d.notes, d.tool.as_ref().map(|t| (&t.label, &t.url, &t.app)));
        }
    }

    /// Which drivers are asked what. iaStorVD must never get another answer here: it damages Windows'
    /// memory when it is asked for NVMe data.
    #[test]
    fn only_known_drivers_are_asked() {
        use super::{Asks, left_alone, may_ask, named_to_smartctl};
        assert_eq!(may_ask(Some("stornvme")), Asks::Nvme);
        assert_eq!(may_ask(Some("StorNVMe")), Asks::Nvme);
        for d in ["storahci", "atapi", "UASPStor", "USBSTOR"] {
            assert_eq!(may_ask(Some(d)), Asks::Temperature, "{d}");
        }
        for d in ["iaStorVD", "iaStorAC", "iaStorAVC", "iaVROC", "rcraid", "secnvme", "", "something new"] {
            assert_eq!(may_ask(Some(d)), Asks::Nothing, "{d}");
        }
        assert_eq!(may_ask(None), Asks::Nothing);
        // STORAGE_BUS_TYPE: 17 NVMe, 8 RAID, 11 SATA, 3 ATA
        for (driver, bus, alone) in [
            (Some("iaStorVD"), Some(17), true),
            (Some("iaStorVD"), Some(8), true),
            (Some("iaStorAC"), None, true),
            (Some("IASTORAC"), Some(11), false),
            (Some("iaStorA"), Some(3), false),
            (Some("stornvme"), Some(17), false),
            (Some("rcraid"), Some(8), false),
            (None, Some(17), false),
        ] {
            assert_eq!(left_alone(driver, bus), alone, "{driver:?} {bus:?}");
        }
        // no such disk: nothing is opened
        assert!(super::nvme_log(-1).is_none() && super::nvme_identify(4711).is_none() && super::property_temp(4711).is_none());
        // smartctl never hears of a disk that must be left alone
        let d = |index, alone, removable| Disk { index, alone, removable, ..Default::default() };
        let names: Vec<_> = named_to_smartctl(&[d(0, true, false), d(1, false, false), d(2, false, true), d(-1, false, false)]).iter().map(|v| v["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["/dev/pd1"]);
        assert!(nothing_to_ask(&d(0, true, false), "nvme") && nothing_to_ask(&d(0, true, false), "sat"));
    }

    /// Every disk's controller driver, what it may be asked, and how long the look takes.
    #[test]
    #[ignore]
    fn live_disk_drivers() {
        for round in 0..3 {
            let t = std::time::Instant::now();
            let all = super::disk_instances();
            println!("round {round}: {} disks in {:.2} ms", all.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
        for (i, _) in super::disk_instances() {
            let t = std::time::Instant::now();
            let driver = super::driver_of(i);
            let looked = t.elapsed();
            let t = std::time::Instant::now();
            let temp = super::property_temp(i);
            println!("disk {i}: {driver:?} {:?} (in {:.2} ms), temperature property {temp:?} in {:.2} ms", super::may_ask(driver.as_deref()), looked.as_secs_f64() * 1000.0, t.elapsed().as_secs_f64() * 1000.0);
        }
        println!("left alone: {:?}", super::disks_left_alone());
    }

    #[test]
    #[ignore]
    fn live_nvme_native() {
        for i in 0..4 {
            println!("disk {i}: temp={:?} identify={:?} log={:?}", super::drive_temps(i), super::nvme_identify(i).map(|x| x.0), super::nvme_log(i).map(|l| super::nvme_value(&l)));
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
        assert_eq!(dev_index("/dev/pd11"), Some(11));
        assert_eq!(dev_index("/dev/pd"), None);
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
        assert_eq!(tool_for("T-FORCE TM8FFS002T").unwrap().url, crate::ssdfw::PAGE);
        assert_eq!(tool_for("Micron 2400 MTFDKBA512QFM").unwrap().label, "Crucial Storage Executive");
        assert_eq!(tool_for("CT1000P3PSSD8").unwrap().label, "Crucial Storage Executive");
    }

    /// The 13900KS's Netac NVMe SSD 1TB health log, bytes 192–231 as Windows' NVMe driver returned them
    /// (2026-12-17): no time above the warning temperature, sensors 327 / 316 K, one light thermal
    /// throttle, 40 s in total
    #[test]
    fn nvme_thermal_throttle() {
        let mut b = vec![0u8; 512];
        b[1..3].copy_from_slice(&327u16.to_le_bytes());
        b[192..232].copy_from_slice(&[
            0, 0, 0, 0, 0, 0, 0, 0, 0x47, 1, 0x3c, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0x28, 0, 0, 0, 0,
            0, 0, 0,
        ]);
        let mut d = Disk { bus: "NVMe".into(), ..Default::default() };
        apply_smart(&mut d, &nvme_value(&b));
        assert_eq!(d.temp, Some(54));
        assert_eq!(d.temps, [TempSensor { n: 1, c: 54 }, TempSensor { n: 2, c: 43 }]);
        assert_eq!(d.notes.iter().filter(|n| n.contains("降过")).count(), 1, "{:?}", d.notes);
        assert!(d.notes.iter().any(|n| n.contains("1 次") && n.contains("40 秒")), "{:?}", d.notes);
        // heavy throttling adds the advice; ones in unused fields count as nothing
        b[220..224].copy_from_slice(&3u32.to_le_bytes());
        b[228..232].copy_from_slice(&200u32.to_le_bytes());
        let mut d = Disk::default();
        apply_smart(&mut d, &nvme_value(&b));
        assert!(d.notes.iter().any(|n| n.contains("4 次") && n.contains("4 分钟")), "{:?}", d.notes);
        assert!(d.notes.iter().any(|n| n.contains("3 次是重度")), "{:?}", d.notes);
        b[216..232].fill(0xFF);
        let mut d = Disk::default();
        apply_smart(&mut d, &nvme_value(&b));
        assert!(!d.notes.iter().any(|n| n.contains("降过")), "{:?}", d.notes);
    }
    /// A drive keeps its own numbers for its sensors, and what is no reading isn't shown as one.
    #[test]
    fn nvme_temp_sensors() {
        let read = |k: [u16; 8]| {
            let mut b = vec![0u8; 512];
            for (i, k) in k.iter().enumerate() {
                b[200 + 2 * i..202 + 2 * i].copy_from_slice(&k.to_le_bytes());
            }
            let mut d = Disk::default();
            apply_smart(&mut d, &nvme_value(&b));
            d.temps.iter().map(|t| (t.n, t.c)).collect::<Vec<_>>()
        };
        assert_eq!(read([0; 8]), []);
        assert_eq!(read([0, 348, 319, 0, 0, 0, 0, 330]), [(2, 75), (3, 46), (8, 57)]);
        // 0 °C and fields filled with ones
        assert_eq!(read([330, 273, 0xFFFF, 0, 0, 0, 0, 0]), [(1, 57)]);
        // smartctl's JSON: the same name, null for a gap, and nothing at all from an old version
        let smartctl = |t: Value| {
            let mut d = Disk::default();
            apply_smart(&mut d, &serde_json::json!({ "nvme_smart_health_information_log": { "temperature": 41, "temperature_sensors": t } }));
            d.temps.iter().map(|t| (t.n, t.c)).collect::<Vec<_>>()
        };
        assert_eq!(smartctl(serde_json::json!([41, null, 63])), [(1, 41), (3, 63)]);
        assert_eq!(smartctl(Value::Null), []);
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
        assert!(settle(&mut d, None, 0).is_empty());
        verdict(&mut d);
        assert_eq!(d.health, "bad");
        assert_eq!(d.media, "HDD");
        assert!(d.problems.iter().any(|p| p.contains("8 个坏扇区")), "{:?}", d.problems);
        assert!(d.notes.iter().any(|n| n.contains("接口传输出错过 3 次")));
    }
    fn ssd(table: &str) -> Value {
        serde_json::from_str(&format!(r#"{{"model_name":"SSD","rotation_rate":0,"smart_status":{{"passed":true}},"ata_smart_attributes":{{"table":[{table}]}}}}"#)).unwrap()
    }
    #[test]
    fn a_worn_sata_ssd_isnt_new() {
        let wlc = ssd(r#"{"id":177,"name":"Wear_Leveling_Count","value":3,"worst":3,"thresh":0,"when_failed":"","raw":{"value":2900,"string":"2900"}}"#);
        // Windows had said "0 % used"
        let mut d = Disk { life_left: Some(100), ..Default::default() };
        apply_smart(&mut d, &wlc);
        assert_eq!(d.life_left, Some(3));
        assert!(d.problems.iter().any(|p| p.contains("3%")), "{:?}", d.problems);
        // a drive without such an attribute keeps what Windows said
        let mut d = Disk { life_left: Some(90), ..Default::default() };
        apply_smart(&mut d, &ssd(""));
        assert_eq!(d.life_left, Some(90));
    }
    #[test]
    fn made_up_sector_counts() {
        let attr = |id: i64, name: &str, value: i64, string: &str| ssd(&format!(r#"{{"id":{id},"name":"{name}","value":100,"worst":100,"thresh":0,"when_failed":"","raw":{{"value":{value},"string":"{string}"}}}}"#));
        let counts = |v: Value| {
            let mut d = Disk::default();
            apply_smart(&mut d, &v);
            (d.counts.iter().map(|c| c.value).collect::<Vec<_>>(), d.attrs[0].bad)
        };
        // Crucial MX500
        assert_eq!(counts(attr(197, "Bogus_Current_Pend_Sect", 1, "1")), (vec![], false));
        assert_eq!(counts(attr(197, "Current_Pending_ECC_Cnt", 1, "1")), (vec![], false));
        assert_eq!(counts(attr(197, "Current_Pending_Sector", 1, "1")), (vec![1], true));
        // more words packed into the raw value
        assert_eq!(counts(attr(5, "Reallocated_Sector_Ct", 8589934592000, "0 (2000 0)")), (vec![], false));
        assert_eq!(counts(attr(5, "Reallocated_Sector_Ct", 8589934592012, "12 (2000 0)")), (vec![12], true));
        assert_eq!(counts(attr(5, "Reallocated_Sector_Ct", 7, "0x000000000007")), (vec![7], true));
    }
    #[test]
    fn old_error_counts_settle() {
        let day = DAY_MS;
        let disk = |counts: &[(&'static str, i64)]| Disk { counts: counts.iter().map(|&(key, value)| ErrCount { key, value }).collect(), ..Default::default() };
        let mut hist = std::collections::BTreeMap::new();
        // first seen: at risk, whatever its age
        let mut d = disk(&[("win_read", 1), ("ata5", 1)]);
        assert!(settle(&mut d, Some(&mut hist), 0).is_empty());
        assert_eq!(d.problems.len(), 2);
        // the same a day later: still new
        let mut d = disk(&[("win_read", 1), ("ata5", 1)]);
        assert!(settle(&mut d, Some(&mut hist), day).is_empty());
        // unchanged for a week: an old record, every count named with the date it was first seen
        let mut d = disk(&[("win_read", 1), ("ata5", 1)]);
        let old = settle(&mut d, Some(&mut hist), 7 * day);
        assert_eq!(old.len(), 2, "{old:?}");
        assert!(d.problems.is_empty());
        assert!(old[0].contains("以来没有增加"), "{old:?}");
        // one count grows: at risk again, and that count starts over
        let mut d = disk(&[("win_read", 1), ("ata5", 2)]);
        assert!(settle(&mut d, Some(&mut hist), 8 * day).is_empty());
        assert_eq!(d.problems.len(), 2);
        assert_eq!(hist["ata5"].since, 8 * day);
        assert_eq!(hist["win_read"].since, 0);
        let mut d = disk(&[("win_read", 1), ("ata5", 2)]);
        assert_eq!(settle(&mut d, Some(&mut hist), 15 * day).len(), 2);
        // a drive without a serial has no history
        let mut d = disk(&[("win_read", 1)]);
        assert!(settle(&mut d, None, 100 * day).is_empty());
        // no counts, nothing to say
        let mut d = Disk::default();
        assert!(settle(&mut d, Some(&mut hist), 100 * day).is_empty());
        assert!(d.problems.is_empty());
        // a pending sector that went to 0 and came back 120 days later is a new fault
        let pending = |n: i64| Disk { attrs: vec![Attr { id: "197".into(), ..Default::default() }], ..disk(if n > 0 { &[("ata197", 1)] } else { &[] }) };
        let mut h3 = std::collections::BTreeMap::new();
        settle(&mut pending(1), Some(&mut h3), 0);
        settle(&mut disk(&[]), Some(&mut h3), day); // its counters couldn't be read: kept
        assert!(h3.contains_key("ata197"));
        settle(&mut pending(0), Some(&mut h3), 2 * day);
        assert!(h3.is_empty());
        let mut d = pending(1);
        assert!(settle(&mut d, Some(&mut h3), 120 * day).is_empty() && d.problems.len() == 1);
        // the card: 注意 with the old records first
        let mut d = disk(&[("win_read", 1)]);
        let mut h2 = std::collections::BTreeMap::new();
        settle(&mut d, Some(&mut h2), 0);
        let mut d = disk(&[("win_read", 1)]);
        d.media = "SSD".into();
        d.temp = Some(30);
        let old = settle(&mut d, Some(&mut h2), 30 * day);
        if !old.is_empty() && d.problems.is_empty() {
            d.health = "warn".into();
        }
        verdict(&mut d);
        assert_eq!(d.health, "warn");
    }
}
