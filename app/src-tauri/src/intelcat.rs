//! Intel's own driver catalog: the file Intel Driver & Support Assistant (DSA) downloads to know
//! which drivers it offers (https://dsadata.intel.com/data/en, a ~150 KB zip, no sign-in; the
//! `X-DSA-Hash` header is the zip's SHA-1). RigWise reads two files from it:
//! software-configurations.json (every package DSA offers: the hardware IDs each driver is for,
//! the driver version it installs, the Windows versions, Intel's download page) and os.json
//! (DSA's Windows version ids by build). It compares them with this PC's devices, so the newest
//! Intel drivers show without DSA. The zip also holds DSA's rule DLLs: never written to disk,
//! never loaded, so DSA's extra rules (OEM blocks, choosing between graphics driver lines) are
//! not applied. The maintainer asked for this on 2026-12-17; before, RigWise only opened DSA.
//!
//! Installing (`install`, asked for the same day): only packages whose installer RigWise knows how
//! to run without a window (`silent_args`; for now Intel's graphics installer, `gfx_win_*.exe -s`).
//! The file comes from downloadmirror.intel.com only and must have the catalog's size and SHA-1
//! (the catalog itself is checked against Intel's `X-DSA-Hash`), a valid Authenticode signature
//! by Intel Corporation and pass Defender; afterwards every device it was for must report the new
//! version. Other packages keep the button to Intel's download page.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::apps::ItemResult;
use crate::drivers::{download_checked, https_host_in, url_host};
use crate::progress::Reporter;
use crate::guide::RawDevice;
use crate::settings::Settings;
use crate::system::{self, var_list, var_str, wmi, wmi_rows};
use crate::util::{self, log};
use crate::verify::{self, ScanState, SigState};

const DATA_URL: &str = "https://dsadata.intel.com/data/en";
const CACHE_FILE: &str = "intel-catalog.json";
/// A fresh catalog is fetched when the saved one is older than this (Intel rebuilds it every few
/// days); when Intel can't be reached, a saved one up to `STALE_DAYS` old is used.
const CACHE_HOURS: i64 = 6;
const STALE_DAYS: i64 = 14;
const MAX_ZIP: usize = 8 << 20;
const MAX_ENTRY: usize = 32 << 20;

/// A newer Intel driver for one of this PC's devices.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Offer {
    /// PnP instance id, upper case
    pub instance: String,
    pub device: String,
    /// running driver version ("" = no driver)
    pub current: String,
    pub version: String,
    pub package: String,
    /// "2026-12-04"
    pub date: String,
    /// Intel's download page for the package
    pub url: String,
    /// "intel-<package id>" when RigWise can install the package itself, "" when it can't
    pub install_id: String,
    /// installer size in bytes (0 = unknown)
    pub size: u64,
    #[serde(skip)]
    file_url: String,
    /// SHA-1 of the installer, lower-case hex
    #[serde(skip)]
    file_sha1: String,
}

#[derive(Debug, Default, Clone)]
pub struct Check {
    /// when Intel built the catalog ("2026-12-14"), "" if unknown
    pub data_date: String,
    pub offers: Vec<Offer>,
    /// why the catalog could not be read ("" = it was)
    pub error: String,
}

/// null → default, so a field Intel leaves null doesn't drop the whole package
fn nd<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "PascalCase", default)]
struct Package {
    #[serde(deserialize_with = "nd")]
    id: u64,
    #[serde(deserialize_with = "nd")]
    version: String,
    #[serde(deserialize_with = "nd")]
    name: String,
    #[serde(deserialize_with = "nd")]
    url: String,
    #[serde(deserialize_with = "nd")]
    display_release_date: String,
    #[serde(deserialize_with = "nd")]
    is_beta: bool,
    #[serde(deserialize_with = "nd")]
    intel_system_only: bool,
    #[serde(deserialize_with = "nd")]
    board_numbers: Vec<serde_json::Value>,
    #[serde(deserialize_with = "nd")]
    model_numbers: Vec<serde_json::Value>,
    #[serde(deserialize_with = "nd")]
    components: Vec<Component>,
    #[serde(deserialize_with = "nd")]
    files: Vec<PkgFile>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "PascalCase", default)]
struct Component {
    #[serde(deserialize_with = "nd")]
    version: String,
    #[serde(deserialize_with = "nd")]
    version_comparison_mask: String,
    #[serde(deserialize_with = "nd")]
    detection_type: String,
    #[serde(deserialize_with = "nd")]
    detection_values: Vec<String>,
    #[serde(deserialize_with = "nd")]
    operating_system_overrides: Vec<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "PascalCase", default)]
struct PkgFile {
    #[serde(deserialize_with = "nd")]
    operating_systems: Vec<String>,
    #[serde(deserialize_with = "nd")]
    url: String,
    /// SHA-1, hex
    #[serde(deserialize_with = "nd")]
    hash: String,
    #[serde(deserialize_with = "nd")]
    size: u64,
}

#[derive(Deserialize, Default, Debug)]
#[serde(rename_all = "PascalCase", default)]
struct OsEntry {
    #[serde(deserialize_with = "nd")]
    dsa_id: String,
    #[serde(deserialize_with = "nd")]
    can_match: bool,
    build_min: Option<u32>,
    build_max: Option<u32>,
    #[serde(rename = "Is64Bit")]
    is_64bit: Option<bool>,
    #[serde(deserialize_with = "nd")]
    is_server: bool,
    #[serde(deserialize_with = "nd")]
    expands_to: Vec<String>,
}

/// A device as the catalog sees it.
struct PcDev {
    instance: String,
    name: String,
    /// hardware and compatible IDs, upper case
    ids: Vec<String>,
    version: String,
}

/// Newer Intel drivers for this PC. `raw` = the signed-driver rows of the device inventory (for
/// the running driver versions), `build` = the Windows build.
pub fn check(raw: &[RawDevice], build: u32) -> Check {
    let cat = match load() {
        Ok(c) => c,
        Err(error) => {
            log(&format!("Intel catalog: {error}"));
            return Check { error, ..Default::default() };
        }
    };
    let pkgs = parse_packages(&cat.software);
    let oses = parse_os(&cat.os);
    let devs = pc_devices(raw);
    let offers = offers(&pkgs, &oses, build, &devs);
    log(&format!(
        "Intel catalog ({}, {} packages): {} device(s) checked, {} newer: {}",
        cat.created,
        pkgs.len(),
        devs.len(),
        offers.len(),
        offers.iter().map(|o| format!("{} {} -> {}", o.device, o.current, o.version)).collect::<Vec<_>>().join("; ")
    ));
    Check { data_date: cat.created, offers, error: String::new() }
}

fn parse_packages(json: &str) -> Vec<Package> {
    // one package Intel writes differently must not drop the others
    let all: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
}

fn parse_os(json: &str) -> Vec<OsEntry> {
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "PascalCase", default)]
    struct Root {
        operating_systems: Vec<serde_json::Value>,
    }
    let root: Root = serde_json::from_str(json).unwrap_or_default();
    root.operating_systems.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
}

fn pc_devices(raw: &[RawDevice]) -> Vec<PcDev> {
    let Ok(w) = wmi() else { return Vec::new() };
    wmi_rows(&w, "SELECT DeviceID, Name, HardwareID, CompatibleID FROM Win32_PnPEntity")
        .into_iter()
        .filter_map(|r| {
            let instance = var_str(r.get("DeviceID")).to_uppercase();
            let mut ids: Vec<String> = var_list(r.get("HardwareID")).iter().map(|s| s.to_uppercase()).collect();
            ids.extend(var_list(r.get("CompatibleID")).iter().map(|s| s.to_uppercase()));
            if instance.is_empty() || ids.is_empty() {
                return None;
            }
            let d = raw.iter().find(|d| d.dev_id == instance);
            let name = d.map(|d| d.name.clone()).unwrap_or_else(|| var_str(r.get("Name")));
            Some(PcDev { instance, name, ids, version: d.map(|d| d.version.clone()).unwrap_or_default() })
        })
        .collect()
}

/// DSA's ids for this Windows ("windows-11-26h2-64") plus the general ones that stand for it
/// ("windows-11-64", "windows-11", "windows-11-family").
fn os_ids(oses: &[OsEntry], build: u32) -> HashSet<String> {
    let mut ids: HashSet<String> = oses
        .iter()
        .filter(|o| o.can_match && o.is_64bit == Some(true) && !o.is_server)
        .filter(|o| o.build_min.is_some_and(|m| m <= build) && o.build_max.is_none_or(|m| build <= m))
        .map(|o| o.dsa_id.clone())
        .collect();
    loop {
        let more: Vec<String> = oses.iter().filter(|o| !ids.contains(&o.dsa_id) && o.expands_to.iter().any(|x| ids.contains(x))).map(|o| o.dsa_id.clone()).collect();
        if more.is_empty() {
            return ids;
        }
        ids.extend(more);
    }
}

/// The newest catalog driver per device that is newer than the one it runs. A package counts when
/// it isn't a beta, isn't only for Intel's own boards or for listed board / model numbers, has a
/// file for this Windows, and one of its components lists one of the device's IDs, is for this
/// Windows and is newer under its version mask.
fn offers(pkgs: &[Package], oses: &[OsEntry], build: u32, devs: &[PcDev]) -> Vec<Offer> {
    let os = os_ids(oses, build);
    let mut best: Vec<Offer> = Vec::new();
    for p in pkgs {
        if p.is_beta || p.intel_system_only || !p.board_numbers.is_empty() || !p.model_numbers.is_empty() || p.name.starts_with("Historical") {
            continue;
        }
        let Some(file) = p.files.iter().find(|f| f.operating_systems.iter().any(|o| os.contains(o))) else {
            continue;
        };
        let installable = p.id > 0 && silent_args(&file.url).is_some() && is_intel_download(&file.url) && is_sha1(&file.hash) && file.size > 0;
        for c in &p.components {
            if c.detection_type != "Default" {
                continue;
            }
            if !c.operating_system_overrides.is_empty() && !c.operating_system_overrides.iter().any(|o| os.contains(o)) {
                continue;
            }
            let version = if c.version.trim().is_empty() { leading_version(&p.version) } else { c.version.trim().to_string() };
            if version.is_empty() {
                continue;
            }
            for d in devs {
                if !c.detection_values.iter().any(|v| d.ids.iter().any(|id| id_matches(&v.to_uppercase(), id))) {
                    continue;
                }
                if !newer(&version, &d.version, &c.version_comparison_mask) {
                    continue;
                }
                let o = Offer {
                    instance: d.instance.clone(),
                    device: d.name.clone(),
                    current: d.version.clone(),
                    version: version.clone(),
                    package: p.name.clone(),
                    date: p.display_release_date.chars().take(10).collect(),
                    url: p.url.clone(),
                    install_id: if installable { format!("intel-{}", p.id) } else { String::new() },
                    size: file.size,
                    file_url: file.url.clone(),
                    file_sha1: file.hash.to_ascii_lowercase(),
                };
                match best.iter_mut().find(|b| b.instance == o.instance) {
                    Some(b) if newer(&o.version, &b.version, "") => *b = o,
                    Some(_) => {}
                    None => best.push(o),
                }
            }
        }
    }
    best
}

/// A detection value ("VEN_8086&DEV_2723&SUBSYS_*8086", "VID_8087&PID_0026") against one of the
/// device's IDs ("PCI\VEN_8086&DEV_2723&SUBSYS_00848086"): whole ID, with or without the bus.
fn id_matches(value: &str, id: &str) -> bool {
    glob(value, id) || id.split_once('\\').is_some_and(|(_, rest)| glob(value, rest))
}

/// `*` = any run of characters; everything else literal.
fn glob(p: &str, s: &str) -> bool {
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == s;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if s.len() < first.len() + last.len() || !s.starts_with(first) || !s.ends_with(last) {
        return false;
    }
    let (mut pos, end) = (first.len(), s.len() - last.len());
    for mid in &parts[1..parts.len() - 1] {
        match s[pos..end].find(mid) {
            Some(i) => pos += i + mid.len(),
            None => return false,
        }
    }
    true
}

/// `offer` is newer than `current` in the parts DSA compares: a mask "X.X.O.O" compares only the
/// first two. No driver at all ("") is older than any.
fn newer(offer: &str, current: &str, mask: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (a, b) = (p(offer), p(current));
    let m: Vec<&str> = mask.split('.').collect();
    for i in 0..a.len().max(b.len()) {
        if m.get(i).is_some_and(|x| x.eq_ignore_ascii_case("O")) {
            continue;
        }
        match a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

/// "32.0.101.9261 WHQL Certified" → "32.0.101.9261"; no dotted number → "".
fn leading_version(s: &str) -> String {
    let v: String = s.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let v = v.trim_end_matches('.');
    if v.contains('.') { v.to_string() } else { String::new() }
}

// ------------------------------------------------------------------ install

/// The certificate name Intel signs its installers with (compared exactly).
const INTEL_SIGNER: &str = "Intel Corporation";

/// How to run an installer without a window, by its file name; None = RigWise doesn't run it.
/// Intel's graphics installer (gfx_win_<version>.exe, a self-extractor that starts Installer.exe)
/// takes `-s` (Intel support article 000006773; its log calls it the "silent" argument) and
/// doesn't restart by itself. Not here yet, because they are unchecked: the Wi-Fi driver package
/// (`-q` per Intel article 000055825) and Bluetooth (`/quiet` per 000006742, which restarts the
/// PC by itself).
fn silent_args(url: &str) -> Option<&'static [&'static str]> {
    let name = url.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    (name.starts_with("gfx_win_") && name.ends_with(".exe") && name.len() > 12 && name[8..name.len() - 4].bytes().all(|c| c.is_ascii_digit() || c == b'.')).then_some(&["-s"])
}

fn is_intel_download(url: &str) -> bool {
    https_host_in(url, &["downloadmirror.intel.com"])
}

fn is_sha1(h: &str) -> bool {
    h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Download, check and run one Intel package; `offers` = this PC's devices it is for (one
/// `install_id`).
pub fn install(offers: &[Offer], s: &Settings, rep: &Reporter) -> ItemResult {
    let first = &offers[0];
    let item = first.install_id.clone();
    let mut r = ItemResult {
        id: item.clone(),
        name: format!("{} {}", first.package, first.version),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        action: None,
    };
    let fail = |r: &mut ItemResult, msg: String| {
        rep.send(&r.id, "error", &msg);
        r.message = msg;
    };
    let Some(args) = silent_args(&first.file_url).filter(|_| is_intel_download(&first.file_url) && is_sha1(&first.file_sha1)) else {
        fail(&mut r, tr!("机灵不能自动安装这个驱动，请点“官方页面”从 Intel 下载安装"));
        return r;
    };
    if offers.iter().all(|o| crate::catdrv::driver_version(&o.instance).is_some_and(|v| !newer(&o.version, &v, ""))) {
        r.ok = true;
        r.verified = true;
        r.message = tr!("已经装好了，设备已经在用这个版本");
        rep.send(&item, "done", &r.message);
        return r;
    }
    // install_id is "intel-" + the numeric package id, so the folder name is plain
    let dir = util::sub_dir("downloads").join(util::safe_name(&item));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::create_dir_all(&dir);
    let file = dir.join(util::safe_name(first.file_url.rsplit('/').next().unwrap_or("intel-driver.exe")));
    let cleanup = |dir: &std::path::Path| {
        if s.delete_installers {
            let _ = fs::remove_dir_all(dir);
        }
    };
    rep.send(&item, "download", &tr!("正在从 Intel 官网下载（约 {size}）…", size = util::fmt_size(first.size)));
    match download_checked(&first.file_url, &file, &item, rep, is_intel_download) {
        Ok(n) if n == first.size => {}
        Ok(_) => {
            fail(&mut r, tr!("下载的文件大小和 Intel 驱动目录里写的不一样，已拒绝安装"));
            let _ = fs::remove_dir_all(&dir);
            return r;
        }
        Err(e) => {
            fail(&mut r, e);
            let _ = fs::remove_dir_all(&dir);
            return r;
        }
    }
    r.checks.push(tr!("✔ 从 Intel 官方服务器下载：{host}", host = url_host(&first.file_url)));
    rep.send(&item, "verify", &tr!("正在检查哈希、数字签名和病毒扫描…"));
    if verify::sha1_file(&file).ok().as_deref() != Some(first.file_sha1.as_str()) {
        fail(&mut r, tr!("下载的文件和 Intel 驱动目录里的哈希不一致，已拒绝安装"));
        let _ = fs::remove_dir_all(&dir);
        return r;
    }
    r.checks.push(tr!("✔ 哈希和 Intel 驱动目录一致"));
    let sig = verify::authenticode(&file);
    if sig.state != SigState::Valid || sig.signer != INTEL_SIGNER {
        fail(&mut r, tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail));
        let _ = fs::remove_dir_all(&dir);
        return r;
    }
    r.checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if s.defender_scan {
        rep.send(&item, "verify", &tr!("正在用 Microsoft Defender 扫描…"));
        let scan = verify::defender_scan(&file);
        match scan.state {
            ScanState::Clean => r.checks.push(format!("✔ {}", scan.detail)),
            ScanState::Threat => {
                fail(&mut r, tr!("{detail}，已拒绝安装", detail = scan.detail));
                let _ = fs::remove_dir_all(&dir);
                return r;
            }
            ScanState::Unavailable => r.checks.push(format!("⚠ {}", scan.detail)),
        }
    }

    rep.send(&item, "install", &tr!("正在安装 Intel 驱动（显卡驱动安装时屏幕会黑几下，属于正常现象，通常 5–10 分钟）…"));
    let mut cmd = Command::new(&file);
    cmd.args(args);
    // our elevated window's WebView2 folder setting must not leak into the installer
    cmd.env_remove("WEBVIEW2_USER_DATA_FOLDER");
    let out = util::run_cmd(cmd, Duration::from_secs(45 * 60));
    let code = match &out {
        Ok(o) if o.timed_out => None,
        Ok(o) => o.code,
        Err(_) => None,
    };
    log(&format!("Intel installer {} {:?} -> {:?}", first.file_url, args, out.as_ref().map(|o| (o.code, o.timed_out))));
    std::thread::sleep(Duration::from_secs(3));
    // which devices run the new driver now?
    let mut switched = 0;
    for o in offers {
        match crate::catdrv::driver_version(&o.instance) {
            Some(v) if !newer(&o.version, &v, "") => {
                switched += 1;
                r.checks.push(tr!("✔ {device} 现在用的是 {version}", device = o.device, version = v));
            }
            v => r.checks.push(tr!("ℹ {device} 现在读到的版本是 {version}", device = o.device, version = v.unwrap_or_default())),
        }
    }
    if switched == offers.len() {
        r.ok = true;
        r.verified = true;
        r.reboot = matches!(code, Some(3010) | Some(1641));
        r.message = tr!("已更新到 {version}", version = first.version);
    } else if matches!(code, Some(0) | Some(3010) | Some(1641)) && system::reboot_pending() {
        r.ok = true;
        r.reboot = true;
        r.message = tr!("安装程序已完成，重启电脑后生效");
    } else {
        let why = match &out {
            Ok(o) if o.timed_out => tr!("安装 45 分钟没结束，已停止"),
            Err(e) => e.clone(),
            _ => match code {
                Some(0) => tr!("安装程序说完成了，但设备还在用原来的驱动"),
                Some(c) => tr!("Intel 安装程序返回错误代码 {c}", c),
                None => tr!("安装程序异常退出"),
            },
        };
        fail(&mut r, tr!("安装失败：{why}", why));
    }
    if r.ok {
        if r.reboot {
            system::mark_reboot_needed(&r.name);
        }
        rep.send(&item, "done", &r.message);
        if s.delete_installers {
            r.checks.push(tr!("✔ 下载的安装包已删除"));
        }
    }
    cleanup(&dir);
    r
}

// ------------------------------------------------------------------ download and cache

#[derive(Serialize, Deserialize)]
struct Cache {
    /// Unix seconds
    fetched: i64,
    created: String,
    software: String,
    os: String,
}

fn cache_path() -> Option<std::path::PathBuf> {
    util::private_dir().map(|d| d.join(CACHE_FILE))
}

fn load() -> Result<Cache, String> {
    let now = chrono::Utc::now().timestamp();
    let saved: Option<Cache> = cache_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok());
    if let Some(c) = saved.as_ref().filter(|c| c.fetched <= now && now - c.fetched < CACHE_HOURS * 3600) {
        return Ok(Cache { fetched: c.fetched, created: c.created.clone(), software: c.software.clone(), os: c.os.clone() });
    }
    match fetch() {
        Ok(c) => {
            if let (Some(p), Ok(s)) = (cache_path(), serde_json::to_string(&c)) {
                let _ = std::fs::write(p, s);
            }
            Ok(c)
        }
        Err(e) => match saved {
            Some(c) if c.fetched <= now && now - c.fetched < STALE_DAYS * 86400 => {
                log(&format!("Intel catalog: {e}; using the copy from {}", c.created));
                Ok(c)
            }
            _ => Err(e),
        },
    }
}

fn fetch() -> Result<Cache, String> {
    let client = crate::drivers::http()?;
    let r = client.get(DATA_URL).timeout(Duration::from_secs(60)).send().map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let host = r.url().host_str().unwrap_or_default().to_ascii_lowercase();
    if host != "intel.com" && !host.ends_with(".intel.com") {
        return Err(tr!("下载地址被转到了 Intel 以外的网站：{host}", host));
    }
    let hash = r.headers().get("X-DSA-Hash").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_ascii_lowercase());
    let mut body = Vec::new();
    r.take(MAX_ZIP as u64 + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() > MAX_ZIP {
        return Err(tr!("Intel 的驱动目录文件格式变了，读不了"));
    }
    if let Some(h) = hash {
        use sha1::{Digest, Sha1};
        if hex::encode(Sha1::digest(&body)) != h {
            return Err(tr!("下载的驱动目录和 Intel 给的校验值不符"));
        }
    }
    let software = zip_text(&body, "software-configurations.json")?;
    let os = zip_text(&body, "os.json")?;
    let created = zip_text(&body, "meta.json")
        .ok()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok())
        .and_then(|v| v["Created"].as_str().map(|s| s.chars().take(10).collect()))
        .unwrap_or_default();
    Ok(Cache { fetched: chrono::Utc::now().timestamp(), created, software, os })
}

/// One file of a zip, as text. Only stored and deflated entries; the CRC must match.
fn zip_text(zip: &[u8], name: &str) -> Result<String, String> {
    let bad = || tr!("Intel 的驱动目录文件格式变了，读不了");
    let u16_at = |o: usize| zip.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad);
    let u32_at = |o: usize| zip.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(bad);
    let eocd = (0..=zip.len().saturating_sub(22)).rev().take(65_557).find(|&i| zip[i..].starts_with(b"PK\x05\x06")).ok_or_else(bad)?;
    let (count, mut p) = (u16_at(eocd + 10)?, u32_at(eocd + 16)?);
    for _ in 0..count {
        if !zip.get(p..).is_some_and(|z| z.starts_with(b"PK\x01\x02")) {
            return Err(bad());
        }
        let (method, crc, csize, size) = (u16_at(p + 10)?, u32_at(p + 16)?, u32_at(p + 20)?, u32_at(p + 24)?);
        let (n, e, c, local) = (u16_at(p + 28)?, u16_at(p + 30)?, u16_at(p + 32)?, u32_at(p + 42)?);
        if zip.get(p + 46..p + 46 + n) == Some(name.as_bytes()) {
            if size > MAX_ENTRY || !zip.get(local..).is_some_and(|z| z.starts_with(b"PK\x03\x04")) {
                return Err(bad());
            }
            let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let data = zip.get(start..start + csize).ok_or_else(bad)?;
            let out = match method {
                0 => data.to_vec(),
                8 => {
                    let mut v = Vec::with_capacity(size);
                    flate2::read::DeflateDecoder::new(data).take(MAX_ENTRY as u64 + 1).read_to_end(&mut v).map_err(|_| bad())?;
                    v
                }
                _ => return Err(bad()),
            };
            let mut h = flate2::Crc::new();
            h.update(&out);
            if out.len() != size || h.sum() as usize != crc {
                return Err(bad());
            }
            return String::from_utf8(out).map(|s| s.trim_start_matches('\u{feff}').to_string()).map_err(|_| bad());
        }
        p += 46 + n + e + c;
    }
    Err(bad())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OS: &str = r#"{"OperatingSystems":[
      {"Name":"Windows 11 (25H2), 64-bit","DsaId":"windows-11-25h2-64","CanMatch":true,"Version":"10.0","BuildMin":26200,"BuildMax":26299,"Is64Bit":true,"IsServer":false},
      {"Name":"Windows 11 (26H2), 64-bit","DsaId":"windows-11-26h2-64","CanMatch":true,"Version":"10.0","BuildMin":26300,"Is64Bit":true,"IsServer":false},
      {"Name":"Windows 11 (26H2)","DsaId":"windows-11-26h2","ExcludedBy":["windows-11-26h2-64"],"ExpandsTo":["windows-11-26h2-64"]},
      {"Name":"Windows 11, 64-bit","DsaId":"windows-11-64","ExpandsTo":["windows-11-25h2-64","windows-11-26h2-64"]},
      {"Name":"Windows 11","DsaId":"windows-11","ExpandsTo":["windows-11-64"]},
      {"Name":"Windows 10 (22H2), 64-bit","DsaId":"windows-10-22h2-64","CanMatch":true,"BuildMin":19045,"BuildMax":19045,"Is64Bit":true,"IsServer":false}]}"#;

    /// Cut down from Intel's software-configurations.json of 2026-12-14.
    const PKGS: &str = r#"[
      {"Id":934571,"Version":"32.0.101.7095","DisplayReleaseDate":"2026-12-04T00:00:00Z","Name":"Intel® 11th – 14th Gen Processor Graphics - Windows*","Url":"https://www.intel.com/content/www/us/en/download/864990/934571/intel-11th-14th-gen-processor-graphics-windows.html","IsBeta":false,"IntelSystemOnly":false,"BoardNumbers":[],"ModelNumbers":[],
       "Components":[{"Category":"Graphics","Version":"32.0.101.7095","VersionComparisonMask":null,"DetectionType":"Default","DetectionValues":["VEN_8086&DEV_4626","VEN_8086&DEV_9A60"],"OperatingSystemOverrides":[]}],
       "Files":[{"OperatingSystems":["windows-10-22h2-64","windows-11-24h2-64","windows-11-25h2-64","windows-11-26h2-64"],"Size":775606216,"Url":"https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe","Hash":"8a8774930ee56965d365df6f9734b00b46578ea7"}]},
      {"Id":932855,"Version":"24.90.0","DisplayReleaseDate":"2026-12-08T00:00:00Z","Name":"Intel® Wireless Wi-Fi Drivers for Windows® 10 and Windows 11*","Url":"https://www.intel.com/wifi.html","IsBeta":false,"IntelSystemOnly":false,"BoardNumbers":null,"ModelNumbers":null,
       "Components":[{"Category":"Wireless","Version":"24.90.0.3","DetectionType":"Default","DetectionValues":["VEN_8086&DEV_2725&SUBSYS_*8086"],"OperatingSystemOverrides":["windows-11-25h2-64","windows-11-26h2-64"]}],
       "Files":[{"OperatingSystems":["windows-11-64"]}]},
      {"Id":931390,"Version":"31.3","DisplayReleaseDate":"2026-11-01T00:00:00Z","Name":"Intel® Network Adapter Driver for Microsoft Windows 11*","Url":"https://www.intel.com/lan.html",
       "Components":[{"Category":"LAN","Version":"2.1.5.12","DetectionType":"Default","DetectionValues":["VEN_8086&DEV_125C"],"OperatingSystemOverrides":["windows-11-24h2-64"]}],
       "Files":[{"OperatingSystems":["windows-11-26h2-64"]}]},
      {"Id":933079,"Version":"32.0.100.5600","DisplayReleaseDate":"2026-12-01T00:00:00Z","Name":"Intel® NPU Driver - Windows*","Url":"https://www.intel.com/npu.html",
       "Components":[{"Category":"OtherDrivers","Version":"","DetectionType":"Default","DetectionValues":["VEN_8086&DEV_7D1D"]}],
       "Files":[{"OperatingSystems":["windows-11-26h2"]}]},
      {"Id":1,"Version":"1.0","Name":"Beta thing","IsBeta":true,"Components":[{"Version":"99.0","DetectionType":"Default","DetectionValues":["VEN_8086&DEV_9A60"]}],"Files":[{"OperatingSystems":["windows-11"]}]},
      {"Id":2,"Name":"Broken","Components":"not a list"}]"#;

    fn dev(name: &str, version: &str, ids: &[&str]) -> PcDev {
        PcDev { instance: format!("{}\\1", ids[0]), name: name.into(), ids: ids.iter().map(|s| s.to_string()).collect(), version: version.into() }
    }

    #[test]
    fn windows_ids() {
        let oses = parse_os(OS);
        let ids = os_ids(&oses, 26300);
        for id in ["windows-11-26h2-64", "windows-11-26h2", "windows-11-64", "windows-11"] {
            assert!(ids.contains(id), "{id}");
        }
        assert!(!ids.contains("windows-11-25h2-64"));
        assert!(os_ids(&oses, 26200).contains("windows-11-25h2-64"));
        assert!(os_ids(&oses, 19045).contains("windows-10-22h2-64"));
        assert!(!os_ids(&oses, 19045).contains("windows-11"));
    }

    #[test]
    fn matching() {
        let pkgs = parse_packages(PKGS);
        assert_eq!(pkgs.len(), 5, "the broken package is skipped, the rest kept");
        let oses = parse_os(OS);
        let igpu = dev("Intel(R) UHD Graphics", "32.0.101.7092", &[r"PCI\VEN_8086&DEV_9A60&SUBSYS_75D01458&REV_01", r"PCI\VEN_8086&DEV_9A60&SUBSYS_75D01458", r"PCI\VEN_8086&DEV_9A60&REV_01", r"PCI\VEN_8086&DEV_9A60"]);
        let wifi = dev("Intel(R) Wi-Fi 6E AX210 160MHz", "24.80.0.4", &[r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086&REV_1A", r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086"]);
        let killer = dev("Killer Wi-Fi 6E AX1675x", "24.80.0.4", &[r"PCI\VEN_8086&DEV_2725&SUBSYS_16721A56"]);
        let lan = dev("Intel(R) Ethernet Controller I226-V", "2.1.5.7", &[r"PCI\VEN_8086&DEV_125C&SUBSYS_88671043"]);
        let npu = dev("Intel(R) AI Boost", "", &[r"PCI\VEN_8086&DEV_7D1D&SUBSYS_00000000", r"PCI\VEN_8086&DEV_7D1D"]);
        let o = offers(&pkgs, &oses, 26300, &[igpu, wifi, killer, lan, npu]);
        let got: Vec<(&str, &str, &str)> = o.iter().map(|o| (o.device.as_str(), o.current.as_str(), o.version.as_str())).collect();
        assert_eq!(
            got,
            vec![
                ("Intel(R) UHD Graphics", "32.0.101.7092", "32.0.101.7095"),
                // SUBSYS_*8086 = Intel's own card; the Killer card (SUBSYS …1A56) doesn't match
                ("Intel(R) Wi-Fi 6E AX210 160MHz", "24.80.0.4", "24.90.0.3"),
                // no component version: the package's; no driver yet: offered
                ("Intel(R) AI Boost", "", "32.0.100.5600"),
            ],
            "the LAN component is only for 24H2, the beta is skipped"
        );
        assert_eq!(o[0].date, "2026-12-04");
        // the graphics installer has a known silent switch, an Intel URL and a hash; the Wi-Fi one doesn't
        assert_eq!((o[0].install_id.as_str(), o[0].size), ("intel-934571", 775606216));
        assert_eq!(o[0].file_sha1, "8a8774930ee56965d365df6f9734b00b46578ea7");
        assert_eq!(o[1].install_id, "");
        // installed already, or newer: nothing
        let igpu = dev("Intel(R) UHD Graphics", "32.0.101.7095", &[r"PCI\VEN_8086&DEV_9A60"]);
        assert!(offers(&pkgs, &oses, 26300, &[igpu]).is_empty());
        // Windows 10 22H2: the graphics package has a file for it, the Wi-Fi one doesn't
        let igpu = dev("Intel(R) UHD Graphics", "32.0.101.7092", &[r"PCI\VEN_8086&DEV_9A60"]);
        let wifi = dev("Wi-Fi", "1.0", &[r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086"]);
        assert_eq!(offers(&pkgs, &oses, 19045, &[igpu, wifi]).len(), 1);
    }

    #[test]
    fn compare_and_match() {
        assert!(newer("32.0.101.7095", "32.0.101.7092", ""));
        assert!(!newer("32.0.101.7092", "32.0.101.7092", ""));
        assert!(!newer("31.0.101.2115", "31.0.101.2000", "X.X.O.O"));
        assert!(newer("31.1.0.0", "31.0.101.2000", "X.X.O.O"));
        assert!(newer("1.0", "", ""));
        assert_eq!(leading_version("32.0.101.9261 WHQL Certified"), "32.0.101.9261");
        assert_eq!(leading_version("32.0.101.8976 - Q3.26"), "32.0.101.8976");
        assert_eq!(leading_version("31.3"), "31.3");
        assert_eq!(leading_version("Q3"), "");
        assert!(id_matches("VEN_8086&DEV_2723&SUBSYS_*8086", r"PCI\VEN_8086&DEV_2723&SUBSYS_00848086"));
        assert!(!id_matches("VEN_8086&DEV_2723&SUBSYS_*8086", r"PCI\VEN_8086&DEV_2723&SUBSYS_00848086&REV_1A"));
        assert!(id_matches("VID_8087&PID_0026", r"USB\VID_8087&PID_0026"));
        assert!(!id_matches("VEN_8086&DEV_9A6", r"PCI\VEN_8086&DEV_9A60"));
        assert!(id_matches(r"{1392777D-8FD5-4F17-B1BD-A03F96DBFF19}\INTEL_ICPS", r"{1392777D-8FD5-4F17-B1BD-A03F96DBFF19}\INTEL_ICPS"));
        assert!(glob("A*B*C", "AxxBxxC") && !glob("A*B*C", "AxxCxxB") && !glob("AB*BA", "ABA"));
    }

    #[test]
    fn installers() {
        assert_eq!(silent_args("https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe"), Some(&["-s"][..]));
        assert_eq!(silent_args("https://downloadmirror.intel.com/934571/GFX_WIN_101.7095.EXE"), Some(&["-s"][..]));
        assert_eq!(silent_args("https://downloadmirror.intel.com/932855/WiFi-24.90.0-Driver64-Win10-Win11.exe"), None);
        assert_eq!(silent_args("https://downloadmirror.intel.com/932829/BT-24.90.0-64UWD-Win10-Win11.exe"), None);
        assert_eq!(silent_args("https://downloadmirror.intel.com/1/gfx_win_101.2115.zip"), None);
        assert_eq!(silent_args("https://downloadmirror.intel.com/1/gfx_win_.exe"), None);
        assert_eq!(silent_args("https://downloadmirror.intel.com/1/gfx_win_1 & calc.exe"), None);
        assert!(is_intel_download("https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe"));
        assert!(!is_intel_download("http://downloadmirror.intel.com/934571/gfx_win_101.7095.exe"));
        assert!(!is_intel_download("https://downloadmirror.intel.com.evil.example/gfx_win_101.7095.exe"));
        assert!(!is_intel_download("https://www.intel.com/gfx_win_101.7095.exe"));
        assert!(is_sha1("8a8774930ee56965d365df6f9734b00b46578ea7") && !is_sha1("8a87") && !is_sha1(&"g".repeat(40)));
    }

    #[test]
    fn zip_reading() {
        // a stored entry and a deflated one, built by hand
        use std::io::Write;
        let text = b"{\"Created\":\"2026-12-14T02:00:29Z\"}".repeat(20);
        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&text).unwrap();
        let deflated = z.finish().unwrap();
        let crc = |b: &[u8]| {
            let mut c = flate2::Crc::new();
            c.update(b);
            c.sum()
        };
        let mut zip = Vec::new();
        let mut central = Vec::new();
        for (name, method, data, raw) in [("a.txt", 0u16, b"hello".to_vec(), b"hello".to_vec()), ("meta.json", 8u16, deflated.clone(), text.clone())] {
            let off = zip.len() as u32;
            zip.extend(b"PK\x03\x04");
            zip.extend([20, 0, 0, 0]);
            zip.extend(method.to_le_bytes());
            zip.extend([0, 0, 0, 0]);
            zip.extend(crc(&raw).to_le_bytes());
            zip.extend((data.len() as u32).to_le_bytes());
            zip.extend((raw.len() as u32).to_le_bytes());
            zip.extend((name.len() as u16).to_le_bytes());
            zip.extend([0, 0]);
            zip.extend(name.as_bytes());
            zip.extend(&data);
            central.extend(b"PK\x01\x02");
            central.extend([20, 0, 20, 0, 0, 0]);
            central.extend(method.to_le_bytes());
            central.extend([0, 0, 0, 0]);
            central.extend(crc(&raw).to_le_bytes());
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((raw.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0; 12]);
            central.extend(off.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let cd_off = zip.len() as u32;
        zip.extend(&central);
        zip.extend(b"PK\x05\x06");
        zip.extend([0, 0, 0, 0, 2, 0, 2, 0]);
        zip.extend((central.len() as u32).to_le_bytes());
        zip.extend(cd_off.to_le_bytes());
        zip.extend([0, 0]);
        assert_eq!(zip_text(&zip, "a.txt").unwrap(), "hello");
        assert_eq!(zip_text(&zip, "meta.json").unwrap().as_bytes(), &text[..]);
        assert!(zip_text(&zip, "missing.json").is_err());
        let mut broken = zip.clone();
        broken[37] ^= 0xFF; // inside the stored "hello" (local header 30 + name 5)
        assert!(zip_text(&broken, "a.txt").is_err(), "CRC mismatch");
        assert!(zip_text(b"not a zip", "a.txt").is_err());
    }

    /// Fetches Intel's catalog (no cache) and lists what it offers this PC; compare with what DSA
    /// itself shows (its last results are in %ProgramData%\Intel\DSA\Data\session.xml, `<Updates>`).
    #[test]
    #[ignore]
    fn live_intel_catalog() {
        let c = fetch().expect("fetch");
        let pkgs = parse_packages(&c.software);
        let oses = parse_os(&c.os);
        let build: u32 = crate::system::os_build().parse().unwrap_or(0);
        println!("catalog {} · {} packages · build {build} → {:?}", c.created, pkgs.len(), os_ids(&oses, build));
        let raw: Vec<RawDevice> = {
            let w = wmi().unwrap();
            wmi_rows(&w, "SELECT DeviceName, DriverVersion, DeviceID FROM Win32_PnPSignedDriver")
                .into_iter()
                .map(|r| RawDevice {
                    name: var_str(r.get("DeviceName")),
                    class: String::new(),
                    dev_id: var_str(r.get("DeviceID")).to_uppercase(),
                    provider: String::new(),
                    version: var_str(r.get("DriverVersion")),
                    date: String::new(),
                    inbox: false,
                })
                .collect()
        };
        let devs = pc_devices(&raw);
        // every device the catalog knows, newer or not
        for d in &devs {
            for p in &pkgs {
                for comp in &p.components {
                    if comp.detection_type == "Default" && comp.detection_values.iter().any(|v| d.ids.iter().any(|id| id_matches(&v.to_uppercase(), id))) {
                        println!("  {} [{}] — {} {} (OS overrides {})", d.name, d.version, p.name, comp.version, comp.operating_system_overrides.len());
                    }
                }
            }
        }
        for o in offers(&pkgs, &oses, build, &devs) {
            println!("OFFER {} {} -> {} ({}, {}) {} install_id={:?} {} {}", o.device, o.current, o.version, o.package, o.date, o.url, o.install_id, o.file_url, o.file_sha1);
        }
    }
}
