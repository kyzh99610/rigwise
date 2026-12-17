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
//! Installing (`install`, on the user's click, under the one-click vendor driver rule): the
//! package's file for this Windows, only an .exe on an https intel.com address, downloaded into
//! the admin-only downloads folder, its size and SHA-1 equal to the catalog's (the catalog came
//! over HTTPS with its own hash), signed by Intel Corporation, scanned by Defender, after a
//! restore point. Intel marks nearly every package "AllowSilentInstallation": false (DSA, too,
//! shows Intel's installer window), so the installer runs with its own window and the catalog's
//! `InstallOptions`, and RigWise waits for it and every process it starts (a job object: the
//! graphics package unpacks and starts its real installer), then reads the device's driver
//! version. Zip packages (Intel LAN, old graphics) stay with the download page.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize};

use crate::apps::ItemResult;
use crate::guide::RawDevice;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::system::{self, var_list, var_str, wmi, wmi_rows};
use crate::util::{self, fmt_size, log, sub_dir};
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
#[derive(Serialize, Clone, Debug, PartialEq, Default)]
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
    /// Intel's id for the package; offers of one package are installed together
    pub package_id: u64,
    /// RigWise can download and run it (`installable`); otherwise only the page
    pub can_install: bool,
    /// download size in bytes (0 = unknown)
    pub size: u64,
    #[serde(skip)]
    pub file_url: String,
    /// SHA-1 of the file, lower case
    #[serde(skip)]
    pub sha1: String,
    /// the catalog's installer arguments ("--nouninstall")
    #[serde(skip)]
    pub options: Vec<String>,
}

#[derive(Debug, Default)]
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
    install_options: String,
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
            let version = pretend(&name).unwrap_or_else(|| d.map(|d| d.version.clone()).unwrap_or_default());
            Some(PcDev { instance, name, ids, version })
        })
        .collect()
}

/// Debug builds only, for trying the install button on a PC whose drivers are current:
/// RIGWISE_INTEL_PRETEND="AX201=24.80.0.4" makes a device whose name contains "AX201" look as if
/// it ran 24.80.0.4. Release builds never read it.
fn pretend(name: &str) -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let v = std::env::var("RIGWISE_INTEL_PRETEND").ok()?;
    let (part, version) = v.split_once('=')?;
    (!part.is_empty() && name.contains(part)).then(|| version.to_string())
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
        let for_os: Vec<&PkgFile> = p.files.iter().filter(|f| f.operating_systems.iter().any(|o| os.contains(o))).collect();
        if for_os.is_empty() {
            continue;
        }
        let file = for_os.iter().find(|f| installable(f)).copied();
        let options = install_options(&p.install_options);
        let can_install = file.is_some() && options.is_some();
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
                    package_id: p.id,
                    can_install,
                    size: file.map(|f| f.size).unwrap_or_default(),
                    file_url: file.map(|f| f.url.clone()).unwrap_or_default(),
                    sha1: file.map(|f| f.hash.to_ascii_lowercase()).unwrap_or_default(),
                    options: options.clone().unwrap_or_default(),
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

/// A file RigWise downloads and runs: an .exe on an https intel.com address with a SHA-1 and a
/// plain file name. Zips (Intel LAN, old graphics) and MSIs are left to the download page.
fn installable(f: &PkgFile) -> bool {
    let name = f.url.rsplit('/').next().unwrap_or_default();
    is_intel_url(&f.url)
        && name.len() > 4
        && name.to_ascii_lowercase().ends_with(".exe")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && f.hash.len() == 40
        && f.hash.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_intel_url(url: &str) -> bool {
    crate::drivers::https_host_in(url, &["intel.com"])
}

/// The catalog's installer arguments ("--nouninstall", "/quiet /norestart"), each a plain switch;
/// None when any is something else (a path, a quote, a value), so nothing odd reaches a command line.
fn install_options(s: &str) -> Option<Vec<String>> {
    let ok = |t: &str| {
        let body = t.strip_prefix("--").or_else(|| t.strip_prefix('-')).or_else(|| t.strip_prefix('/')).unwrap_or_default();
        body.starts_with(|c: char| c.is_ascii_alphabetic()) && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let v: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    v.iter().all(|t| ok(t)).then_some(v)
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

/// The certificate name Intel signs its driver installers with, compared exactly (the Wi-Fi,
/// Bluetooth and graphics packages of 2026-12, read from their signature blocks; DSA's too).
const INTEL_SIGNER: &str = "Intel Corporation";
/// How long to wait for Intel's installer once the devices run the new driver (its last page,
/// extras such as Intel Graphics Software), and for the installer at all.
const LINGER: Duration = Duration::from_secs(10 * 60);
const MAX_WAIT: Duration = Duration::from_secs(2 * 3600);

/// The item id of a package in the install progress and results.
pub fn item_id(package_id: u64) -> String {
    format!("intel:{package_id}")
}

fn result_for(o: &Offer) -> ItemResult {
    ItemResult {
        id: item_id(o.package_id),
        name: format!("{} {}", o.package, o.version),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        action: None,
    }
}

fn running(o: &Offer) -> String {
    crate::catdrv::running_version(&o.instance).unwrap_or_default()
}

/// Every device of the group runs the offered version or a newer one.
fn all_in(group: &[Offer]) -> bool {
    !group.is_empty()
        && group.iter().all(|o| {
            let v = running(o);
            !v.is_empty() && !newer(&o.version, &v, "")
        })
}

/// Already done (another tool, or an earlier click): nothing to download.
pub fn already_installed(group: &[Offer]) -> Option<ItemResult> {
    all_in(group).then(|| {
        let mut r = result_for(&group[0]);
        r.ok = true;
        r.verified = true;
        r.message = tr!("已经装好了，设备已经在用这个版本");
        r
    })
}

/// Download, check and run one Intel package; `group` = the offers of that package (one per device).
pub fn install(group: &[Offer], s: &Settings, rep: &Reporter) -> ItemResult {
    let Some(o) = group.first() else { return result_for(&Offer::default()) };
    let mut r = result_for(o);
    let item = r.id.clone();
    let fail = |mut r: ItemResult, msg: String, dir: Option<&Path>| -> ItemResult {
        if let Some(d) = dir {
            let _ = std::fs::remove_dir_all(d);
        }
        r.message = tr!("{msg}。可以改用 Intel 驱动与支持助理，或者点“官方页面”从 Intel 下载", msg);
        rep.send(&item, "error", &r.message);
        r
    };
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    if !o.can_install || !is_intel_url(&o.file_url) || o.sha1.len() != 40 || name.is_empty() || group.iter().any(|g| g.package_id != o.package_id) {
        return fail(r, tr!("这个安装包机灵不能直接安装"), None);
    }
    let dir = sub_dir("downloads").join(format!("intel_{}", o.package_id));
    let _ = std::fs::create_dir_all(&dir);
    let file = match prepare(o, &dir, s.defender_scan, &item, rep, &mut r.checks) {
        Ok(f) => f,
        Err(e) => return fail(r, e, Some(&dir)),
    };

    rep.send(&item, "install", &tr!("Intel 的安装程序已经打开：请在它的窗口里按提示点完。机灵会等它结束，再确认设备用上了新驱动"));
    log(&format!("Intel install: {} {} ({}) {:?}", o.package, o.version, name, o.options));
    let waited = match run_installer(&file, &o.options, || all_in(group), || rep.send(&item, "install", &tr!("新驱动已经装上，正在等 Intel 的安装程序关闭…"))) {
        Ok(w) => w,
        Err(e) => return fail(r, e, Some(&dir)),
    };
    // Windows may switch the device over a few seconds after the installer ends
    if waited.ended && !all_in(group) {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(2));
            if all_in(group) {
                break;
            }
        }
    }
    let code = waited.code;
    log(&format!("Intel install: exit {code:?}, ended {}, timed out {}", waited.ended, waited.timed_out));
    r.reboot = matches!(code, Some(3010) | Some(1641));
    let now: Vec<String> = group.iter().map(running).collect();
    if all_in(group) {
        r.ok = true;
        r.verified = true;
        for (g, v) in group.iter().zip(&now) {
            r.checks.push(tr!("✔ 已确认：{device} 现在用的是 {v}", device = g.device, v));
        }
        r.message = tr!("已更新到 {v}", v = o.version);
    } else if waited.timed_out {
        r.message = tr!("Intel 的安装程序 2 小时还没结束，机灵不再等它；装完后重新扫描就能看到结果");
    } else if matches!(code, Some(0) | Some(3010) | Some(1641)) {
        r.ok = true;
        r.reboot = true;
        r.checks.push(tr!("ℹ 现在读到的版本是 {now}，重启后再确认", now = now.join(", ")));
        r.message = tr!("安装程序已完成，重启电脑后生效");
    } else if matches!(code, Some(1602) | Some(1223)) {
        r.message = tr!("安装被取消了");
    } else {
        let msg = match code {
            Some(c) => tr!("安装没有完成（Intel 安装程序返回 {c}）", c),
            None => tr!("Intel 安装程序异常退出"),
        };
        return fail(r, msg, waited.ended.then_some(dir.as_path()));
    }
    // the installer still open (its last page, an app it started) keeps its folder
    if s.delete_installers && waited.ended {
        let _ = std::fs::remove_dir_all(&dir);
        r.checks.push(tr!("✔ 安装包已删除"));
    }
    if r.ok && r.reboot {
        system::mark_reboot_needed(&tr!("Intel 驱动更新"));
    }
    rep.send(&item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

/// Download the package into `dir` and check it: the catalog's size and SHA-1, Intel's
/// signature, Defender (`defender`). Err = refused, with the reason.
fn prepare(o: &Offer, dir: &Path, defender: bool, item: &str, rep: &Reporter, checks: &mut Vec<String>) -> Result<std::path::PathBuf, String> {
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    let file = dir.join(util::safe_name(name));
    let size = if o.size > 0 { fmt_size(o.size) } else { "?".into() };
    rep.send(item, "download", &tr!("正在从 Intel 官网下载 {name}（{size}）…", name = o.package, size));
    let got = crate::drivers::download_checked(&o.file_url, &file, item, rep, is_intel_url)?;
    checks.push(tr!("✔ 从 Intel 官方服务器下载：{host}", host = crate::drivers::url_host(&o.file_url)));
    if o.size > 0 && got != o.size {
        return Err(tr!("下载的文件大小和 Intel 驱动目录里写的不一样，已拒绝安装"));
    }
    rep.send(item, "verify", &tr!("正在核对校验值、数字签名和病毒扫描…"));
    if sha1_file(&file)? != o.sha1 {
        return Err(tr!("下载的文件和 Intel 驱动目录里的校验值不符，已拒绝安装"));
    }
    checks.push(tr!("✔ 和 Intel 驱动目录里的校验值一致（SHA-1）"));
    let sig = verify::authenticode(&file);
    if sig.state != SigState::Valid || sig.signer != INTEL_SIGNER {
        return Err(tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail));
    }
    checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if defender {
        rep.send(item, "verify", &tr!("正在用 Microsoft Defender 扫描…"));
        let scan = verify::defender_scan(&file);
        match scan.state {
            ScanState::Clean => checks.push(format!("✔ {}", scan.detail)),
            ScanState::Threat => return Err(tr!("{detail}，已拒绝安装", detail = scan.detail)),
            ScanState::Unavailable => checks.push(format!("⚠ {}", scan.detail)),
        }
    }
    Ok(file)
}

fn sha1_file(p: &Path) -> Result<String, String> {
    use sha1::{Digest, Sha1};
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(hex::encode(h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

struct Waited {
    /// the installer and every process it started have ended
    ended: bool,
    /// the first process's exit code
    code: Option<i32>,
    timed_out: bool,
}

/// Run the installer and wait for it and everything it starts (a job object: Intel's graphics
/// package unpacks itself and starts its real installer, then exits). Once `done` says the
/// devices run the new driver, wait at most `LINGER` more (`lingering` is called once); never
/// longer than `MAX_WAIT`. Nothing is killed: the user may still be looking at its window.
fn run_installer(file: &Path, args: &[String], done: impl Fn() -> bool, lingering: impl Fn()) -> Result<Waited, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION};

    let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let mut cmd = Command::new(file);
    cmd.args(args).current_dir(file.parent().unwrap_or(Path::new("."))).env_remove("WEBVIEW2_USER_DATA_FOLDER");
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(job);
            }
            return Err(tr!("无法启动安装程序：{e}", e));
        }
    };
    let in_job = unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }.is_ok();
    let active = || {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe { QueryInformationJobObject(Some(job), JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, std::mem::size_of_val(&info) as u32, None) }.is_ok();
        ok && info.ActiveProcesses > 0
    };
    let start = Instant::now();
    let (mut code, mut exited, mut in_since) = (None, false, None::<Instant>);
    let w = loop {
        if !exited {
            if let Ok(Some(s)) = child.try_wait() {
                exited = true;
                code = s.code();
            }
        }
        if !(if in_job { active() } else { !exited }) {
            if !exited {
                code = child.wait().ok().and_then(|s| s.code());
            }
            break Waited { ended: true, code, timed_out: false };
        }
        if in_since.is_none() && done() {
            in_since = Some(Instant::now());
            lingering();
        }
        if in_since.is_some_and(|t| t.elapsed() > LINGER) {
            break Waited { ended: false, code, timed_out: false };
        }
        if start.elapsed() > MAX_WAIT {
            break Waited { ended: false, code, timed_out: true };
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    unsafe {
        let _ = CloseHandle(job);
    }
    Ok(w)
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
       "InstallOptions":"--nouninstall","AllowSilentInstallation":false,
       "Files":[{"OperatingSystems":["windows-10-22h2-32"],"Size":1,"Url":"https://downloadmirror.intel.com/934571/gfx_win32.exe","Hash":"0000000000000000000000000000000000000000"},
                {"OperatingSystems":["windows-10-22h2-64","windows-11-24h2-64","windows-11-25h2-64","windows-11-26h2-64"],"Size":775606216,"Url":"https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe","Hash":"8A8774930EE56965D365DF6F9734B00B46578EA7"}]},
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
        // the graphics package: its 64-bit file, Intel's options; the Wi-Fi one has no file address
        assert!(o[0].can_install && o[0].package_id == 934571 && o[0].size == 775606216);
        assert_eq!(o[0].file_url, "https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe");
        assert_eq!(o[0].sha1, "8a8774930ee56965d365df6f9734b00b46578ea7");
        assert_eq!(o[0].options, vec!["--nouninstall".to_string()]);
        assert!(!o[1].can_install && !o[2].can_install);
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
    fn install_checks() {
        let f = |url: &str, hash: &str| PkgFile { operating_systems: vec![], url: url.into(), hash: hash.into(), size: 1 };
        let h = "3f009f14d11a183253b28c8d0c6d7d9807acb8c7";
        assert!(installable(&f("https://downloadmirror.intel.com/932829/BT-24.90.0-64UWD-Win10-Win11.exe", h)));
        assert!(installable(&f("https://downloadmirror.intel.com/932829/BT.EXE", &h.to_uppercase())));
        assert!(!installable(&f("http://downloadmirror.intel.com/932829/BT.exe", h)), "plain HTTP");
        assert!(!installable(&f("https://downloadmirror.intel.com.example.net/BT.exe", h)));
        assert!(!installable(&f("https://example.net/intel.com/BT.exe", h)));
        assert!(!installable(&f("https://downloadmirror.intel.com/931390/Wired_driver_31.3_x64.zip", h)), "zip");
        assert!(!installable(&f("https://downloadmirror.intel.com/739868/IntelArcControlFull.msi", h)), "msi");
        assert!(!installable(&f("https://downloadmirror.intel.com/1/a%20b.exe", h)));
        assert!(!installable(&f("https://downloadmirror.intel.com/1/BT.exe", "")), "no hash");
        assert!(!installable(&f("https://downloadmirror.intel.com/1/BT.exe", &h[1..])));
        assert_eq!(install_options(""), Some(vec![]));
        assert_eq!(install_options("--nouninstall"), Some(vec!["--nouninstall".into()]));
        assert_eq!(install_options(" /quiet  /norestart "), Some(vec!["/quiet".into(), "/norestart".into()]));
        assert_eq!(install_options("-s -overwrite"), Some(vec!["-s".into(), "-overwrite".into()]));
        for bad in [r"-s C:\x", "--log=a.txt", "-o\"&calc", "--", "-", "/9", "-s;del"] {
            assert_eq!(install_options(bad), None, "{bad}");
        }
        assert_eq!(item_id(934571), "intel:934571");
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

    /// The installer's own process ends at once and leaves a child running (as Intel's graphics
    /// package does): `run_installer` must wait for the child too, and report the first exit code.
    #[test]
    #[ignore]
    fn live_intel_job_wait() {
        let cmd = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        // no "" title for start: Rust quotes it as \"\" and start then looks for a program named \"
        let args: Vec<String> = ["/d", "/c", "start", "/min", "ping", "-n", "4", "127.0.0.1"].iter().map(|s| s.to_string()).collect();
        let t = Instant::now();
        let w = run_installer(&cmd, &args, || false, || {}).unwrap();
        let secs = t.elapsed().as_secs_f64();
        println!("ended {} code {:?} after {secs:.1} s", w.ended, w.code);
        assert!(w.ended && w.code == Some(0) && !w.timed_out);
        assert!(secs > 2.5, "waited for ping (3 s), not just for cmd");
        // `done` true at once: told once, still waits for the job to end (LINGER is far away)
        let told = std::cell::Cell::new(0);
        let w = run_installer(&cmd, &args, || true, || told.set(told.get() + 1)).unwrap();
        assert!(w.ended && told.get() == 1);
    }

    /// Downloads one package of Intel's catalog (RIGWISE_INTEL_PKG, default 932855 = the Wi-Fi
    /// package, ~66 MB) into a temp folder and runs every check `install` runs before it starts
    /// the installer: size, SHA-1, Intel's signature, Defender. Nothing is installed.
    #[test]
    #[ignore]
    fn live_intel_prepare() {
        let id: u64 = std::env::var("RIGWISE_INTEL_PKG").ok().and_then(|v| v.parse().ok()).unwrap_or(932855);
        let c = fetch().expect("fetch");
        let (pkgs, oses) = (parse_packages(&c.software), parse_os(&c.os));
        let os = os_ids(&oses, crate::system::os_build().parse().unwrap_or(0));
        let p = pkgs.iter().find(|p| p.id == id).expect("package");
        let f = p.files.iter().find(|f| f.operating_systems.iter().any(|o| os.contains(o)) && installable(f)).expect("an installable file for this Windows");
        let o = Offer {
            package: p.name.clone(),
            version: p.version.clone(),
            package_id: p.id,
            can_install: true,
            size: f.size,
            file_url: f.url.clone(),
            sha1: f.hash.to_ascii_lowercase(),
            options: install_options(&p.install_options).expect("options"),
            ..Default::default()
        };
        let dir = std::env::temp_dir().join(format!("rigwise-intel-{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut checks = vec![];
        let t = Instant::now();
        let r = prepare(&o, &dir, true, "test", &Reporter::silent("intel"), &mut checks);
        println!("{} ({}) · {} · options {:?} · {:.1} s", p.name, f.url, fmt_size(f.size), o.options, t.elapsed().as_secs_f64());
        for c in &checks {
            println!("  {c}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        r.expect("prepare");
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
            println!("OFFER {} {} -> {} ({}, {}) {}", o.device, o.current, o.version, o.package, o.date, o.url);
        }
    }
}
