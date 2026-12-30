//! Intel's own driver catalog: the file Intel Driver & Support Assistant (DSA) downloads to know
//! which drivers it offers (https://dsadata.intel.com/data/en, a ~150 KB zip, no sign-in; the
//! `X-DSA-Hash` header is the zip's SHA-1). RigWise reads two files from it:
//! software-configurations.json (every package DSA offers: the hardware IDs each driver is for,
//! the driver version it installs, the Windows versions, Intel's download page) and os.json
//! (DSA's Windows version ids by build). It compares them with this PC's devices, so the newest
//! Intel drivers show without DSA. Intel software already on the PC is matched the same way: a
//! component with `DetectionType` "Guid" names the MSI UpgradeCode of the installed product (DSA's
//! own result for the Killer Performance Suite names {a523549e-…}, the UpgradeCode of "Killer
//! Performance Driver Suite UWD"; `installed_by_guid`). The zip also holds DSA's rule DLLs: never written to disk,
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
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::apps::ItemResult;
use crate::guide::RawDevice;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::system::{self, var_list, var_str, wmi};
use crate::util::{self, fmt_size, log, sub_dir};
use crate::trust::Stop;
use crate::verify::{self, SigState};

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
    /// what RigWise passes to the installer (`silent_args`): "-s" for the graphics package, nothing
    /// for the others, which run with Intel's own window as in DSA
    #[serde(skip)]
    pub options: Vec<String>,
    /// runs without a window (`silent_args` knows its switch): the graphics package only
    pub silent: bool,
    /// Intel software found by its MSI UpgradeCode, not a device: `instance` is "MSI:{GUID}" and
    /// `device` the installed product's name
    pub software: bool,
    /// the parts of a version the scan compared (`newer`'s mask): the install check must compare
    /// the same way ("O.O.X.X" = Intel's graphics build only)
    #[serde(skip)]
    pub mask: String,
}

/// `Offer.instance` of Intel software: "MSI:" + the catalog's GUID in braces, upper case.
const SOFTWARE_PREFIX: &str = "MSI:";

/// An installed product that one of the catalog's "Guid" components names.
#[derive(Clone, Debug, Default, PartialEq)]
struct Installed {
    name: String,
    version: String,
}

#[derive(Debug, Default)]
pub struct Check {
    /// when Intel built the catalog ("2026-12-14"), "" if unknown
    pub data_date: String,
    pub offers: Vec<Offer>,
    /// By name, the compared devices: those the catalog lists for this Windows. Many Intel chips
    /// aren't in it, e.g. the I225-V and I226-V network ports (its network package lists the -LM and
    /// -K models). When the catalog couldn't be read: the PC's Intel devices, whether it lists them
    /// or not.
    pub devices: Vec<String>,
    /// By name, the installed Intel software compared with it
    pub software: Vec<String>,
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
#[derive(Clone)]
struct PcDev {
    instance: String,
    name: String,
    /// hardware and compatible IDs, upper case
    ids: Vec<String>,
    version: String,
    /// the running driver's date, YYYY-MM-DD ("" unknown)
    date: String,
    /// device class Display: compared by Intel's build number (`newer_for`)
    display: bool,
}

/// Newer Intel drivers for this PC. `raw` = the signed-driver rows of the device inventory (for
/// the running driver versions), `build` = the Windows build.
pub fn check(raw: &[RawDevice], build: u32) -> Check {
    let cat = match load() {
        Ok(c) => c,
        Err(error) => {
            log(&format!("Intel catalog: {error}"));
            return Check { error, devices: by_id(raw), ..Default::default() };
        }
    };
    let pkgs = parse_packages(&cat.software);
    let oses = parse_os(&cat.os);
    let devs = match pc_devices(raw) {
        // it would read as "every Intel driver is current"
        _ if !known_layout(&pkgs, &oses) => Err(tr!("Intel 的驱动目录换了格式，机灵看不懂")),
        Ok(d) if d.is_empty() => Err(tr!("Windows 没有给出设备列表")),
        r => r,
    };
    let devs = match devs {
        Ok(d) => d,
        Err(error) => {
            log(&format!("Intel catalog ({}, {} packages, {} Windows versions): {error}", cat.created, pkgs.len(), oses.len()));
            return Check { error, devices: by_id(raw), ..Default::default() };
        }
    };
    let Compared { offers, devices, software } = compare(&pkgs, &oses, build, &devs, &installed_by_guid);
    log(&format!(
        "Intel catalog ({}, {} packages): {} device(s) checked, {} listed ({}), software ({}), {} newer: {}",
        cat.created,
        pkgs.len(),
        devs.len(),
        devices.len(),
        devices.join("; "),
        software.join("; "),
        offers.len(),
        offers.iter().map(|o| format!("{} {} -> {}", o.device, o.current, o.version)).collect::<Vec<_>>().join("; ")
    ));
    Check { data_date: cat.created, offers, devices, software, error: String::new() }
}

/// The PC's Intel devices by their IDs (8086, and 8087 for Bluetooth), without those on Windows' own
/// drivers (bridges, host controllers).
fn by_id(raw: &[RawDevice]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for d in raw.iter().filter(|d| !d.inbox && (d.dev_id.starts_with(r"PCI\VEN_8086") || d.dev_id.starts_with(r"USB\VID_8087"))) {
        if !names.contains(&d.name) {
            names.push(d.name.clone());
        }
    }
    names
}

/// Whether the catalog still says what `compare` goes by. A field Intel renames only turns into its
/// default, so every package would still be read and none would be for this PC.
fn known_layout(pkgs: &[Package], oses: &[OsEntry]) -> bool {
    pkgs.iter().any(|p| p.files.iter().any(|f| !f.operating_systems.is_empty() && !f.url.is_empty()))
        && pkgs.iter().flat_map(|p| &p.components).any(|c| c.detection_type == "Default" && !c.detection_values.is_empty())
        && pkgs.iter().any(|p| !leading_version(&p.version).is_empty() || p.components.iter().any(|c| !c.version.trim().is_empty()))
        && oses.iter().any(|o| o.can_match && !o.dsa_id.is_empty() && o.build_min.is_some())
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

fn pc_devices(raw: &[RawDevice]) -> Result<Vec<PcDev>, String> {
    let rows = system::wmi_query(&wmi()?, "SELECT DeviceID, Name, HardwareID, CompatibleID FROM Win32_PnPEntity")?;
    Ok(rows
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
            let faked = pretend(&name);
            let date = if faked.is_some() { String::new() } else { d.map(|d| d.date.clone()).unwrap_or_default() };
            let version = faked.unwrap_or_else(|| d.map(|d| d.version.clone()).unwrap_or_default());
            let display = d.is_some_and(|d| d.class == "DISPLAY");
            Some(PcDev { instance, name, ids, version, date, display })
        })
        .collect())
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
/// Windows and is newer under its version mask. A "Guid" component does the same for Intel
/// software already installed (`sw` finds it by the GUID); it never offers software that isn't.
/// With the names of everything such a component lists, newer or not.
fn compare(pkgs: &[Package], oses: &[OsEntry], build: u32, devs: &[PcDev], sw: &dyn Fn(&str) -> Option<Installed>) -> Compared {
    let os = os_ids(oses, build);
    let mut best: Vec<Offer> = Vec::new();
    let (mut devices, mut software) = (Vec::new(), Vec::new());
    let list = |listed: &mut Vec<String>, name: &str| {
        if !listed.iter().any(|l| l == name) {
            listed.push(name.to_string());
        }
    };
    let keep = |best: &mut Vec<Offer>, o: Offer| match best.iter_mut().find(|b| b.instance == o.instance) {
        Some(b) if newer(&o.version, &b.version, "") => *b = o,
        Some(_) => {}
        None => best.push(o),
    };
    for p in pkgs {
        if p.is_beta || p.intel_system_only || !p.board_numbers.is_empty() || !p.model_numbers.is_empty() || p.name.starts_with("Historical") {
            continue;
        }
        let for_os: Vec<&PkgFile> = p.files.iter().filter(|f| f.operating_systems.iter().any(|o| os.contains(o))).collect();
        if for_os.is_empty() {
            continue;
        }
        let file = for_os.iter().find(|f| installable(f)).copied();
        let can_install = file.is_some();
        let (options, silent) = file.map(|f| silent_args(&f.url)).unwrap_or_default();
        let pkg_date: String = p.display_release_date.chars().take(10).collect();
        let offer = |instance: String, device: String, current: String, version: String, software: bool, mask: String| Offer {
            instance,
            device,
            current,
            version,
            package: p.name.clone(),
            date: pkg_date.clone(),
            url: p.url.clone(),
            package_id: p.id,
            can_install,
            size: file.map(|f| f.size).unwrap_or_default(),
            file_url: file.map(|f| f.url.clone()).unwrap_or_default(),
            sha1: file.map(|f| f.hash.to_ascii_lowercase()).unwrap_or_default(),
            options: options.clone(),
            silent,
            software,
            mask,
        };
        for c in &p.components {
            let by_guid = c.detection_type.eq_ignore_ascii_case("Guid");
            if c.detection_type != "Default" && !by_guid {
                continue;
            }
            if !c.operating_system_overrides.is_empty() && !c.operating_system_overrides.iter().any(|o| os.contains(o)) {
                continue;
            }
            let version = if c.version.trim().is_empty() { leading_version(&p.version) } else { c.version.trim().to_string() };
            if version.is_empty() {
                continue;
            }
            if by_guid {
                for key in c.detection_values.iter().filter_map(|v| guid_key(v)) {
                    let Some(i) = sw(&key).filter(|i| !i.version.is_empty()) else { continue };
                    let name = if i.name.is_empty() { p.name.clone() } else { i.name };
                    list(&mut software, &name);
                    if !newer(&version, &i.version, &c.version_comparison_mask) {
                        continue;
                    }
                    keep(&mut best, offer(format!("{SOFTWARE_PREFIX}{key}"), name, i.version, version.clone(), true, c.version_comparison_mask.clone()));
                }
                continue;
            }
            for d in devs {
                if !c.detection_values.iter().any(|v| d.ids.iter().any(|id| id_matches(&v.to_uppercase(), id))) {
                    continue;
                }
                list(&mut devices, &d.name);
                if !newer_for(d, &version, &c.version_comparison_mask, &pkg_date) {
                    continue;
                }
                let mask = if d.display { GRAPHICS_MASK.to_string() } else { c.version_comparison_mask.clone() };
                keep(&mut best, offer(d.instance.clone(), d.name.clone(), d.version.clone(), version.clone(), false, mask));
            }
        }
    }
    Compared { offers: best, devices, software }
}

struct Compared {
    offers: Vec<Offer>,
    devices: Vec<String>,
    software: Vec<String>,
}

/// A catalog GUID ("A523549E-6218-494F-AFD9-67122B3DA898", with or without braces, any case) as
/// "{A523549E-…}"; None for anything else.
fn guid_key(v: &str) -> Option<String> {
    let k = format!("{{{}}}", v.trim().trim_matches(['{', '}']).to_ascii_uppercase());
    crate::apps::is_guid_key(&k).then_some(k)
}

/// The installed product a catalog GUID names, read from the registry (no admin needed): first as
/// a machine-wide MSI UpgradeCode (Classes\Installer\UpgradeCodes lists the products installed
/// under it; the newest one counts), else as a product code / uninstall entry name. Per-user MSI
/// installs are not looked at: Intel's packages install per machine.
fn installed_by_guid(key: &str) -> Option<Installed> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    use winreg::RegKey;
    let reg_str = crate::apps::reg_str;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let packed = crate::apps::packed_guid(key)?;
    let mut best: Option<Installed> = None;
    if let Ok(up) = hklm.open_subkey_with_flags(format!(r"SOFTWARE\Classes\Installer\UpgradeCodes\{packed}"), KEY_READ | KEY_WOW64_64KEY) {
        for (product, _) in util::key_values(&up) {
            let Ok(props) = hklm.open_subkey_with_flags(
                format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\S-1-5-18\Products\{product}\InstallProperties"),
                KEY_READ | KEY_WOW64_64KEY,
            ) else {
                continue;
            };
            let i = Installed { name: reg_str(&props, "DisplayName"), version: reg_str(&props, "DisplayVersion") };
            if !i.version.is_empty() && best.as_ref().is_none_or(|b| newer(&i.version, &b.version, "")) {
                best = Some(i);
            }
        }
    }
    if best.is_some() {
        return best;
    }
    [KEY_WOW64_64KEY, KEY_WOW64_32KEY].into_iter().find_map(|view| {
        let k = hklm.open_subkey_with_flags(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{key}"), KEY_READ | view).ok()?;
        let i = Installed { name: reg_str(&k, "DisplayName"), version: reg_str(&k, "DisplayVersion") };
        (!i.version.is_empty()).then_some(i)
    })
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

/// Installer files come from Intel's download mirror only, over https (every installer file in
/// the catalog of 2026-12 is there; DSA downloads from it too).
fn is_intel_url(url: &str) -> bool {
    crate::drivers::https_host_in(url, &["downloadmirror.intel.com"])
}

/// The arguments RigWise runs a package's installer with, and whether it runs without a window.
/// Only Intel's graphics package is run silently: gfx_win_<version>.exe -s (Intel support article
/// 000006773; a self-extractor whose Installer.exe logs it as the "silent" argument), installed
/// that way through the window on the AERO 15 (2026-12-17: 32.0.101.7092 → 7095, exit 0, no
/// restart). Everything else runs as DSA runs it, with Intel's own window and no arguments (DSA's
/// log: "Starting exe in shell with parameters: (none)"); the catalog's InstallOptions
/// ("--nouninstall") are for its silent mode, which Intel marks not allowed for every package.
fn silent_args(url: &str) -> (Vec<String>, bool) {
    let name = url.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    if name.starts_with("gfx_win_") && name.ends_with(".exe") {
        (vec!["-s".to_string()], true)
    } else {
        (vec![], false)
    }
}

/// Graphics drivers: Intel's build is the last two parts (32.0.101.7095 = 101.7095; the first
/// part follows the Windows driver model), so 32.0.101.5590 is not newer than 31.0.101.5594; and a
/// package dated before the running driver never counts (no downgrade by version scheme). Other
/// devices: all parts under the component's mask, as DSA compares.
fn newer_for(d: &PcDev, offer: &str, mask: &str, pkg_date: &str) -> bool {
    if !d.display {
        return newer(offer, &d.version, mask);
    }
    if basic_display(&d.version) {
        return true;
    }
    let build = |v: &str| v.split('.').skip(2).collect::<Vec<_>>().join(".");
    if !d.version.is_empty() && !newer(&build(offer), &build(&d.version), "") {
        return false;
    }
    d.date.is_empty() || pkg_date.len() < 10 || pkg_date >= d.date.as_str()
}

/// Windows' own stand-in for a graphics card without a driver (Microsoft Basic Display Adapter):
/// its version is the Windows build, "10.0.26100.1", whose last parts look newer than any Intel
/// build ("32.0.101.7095").
pub(crate) fn basic_display(version: &str) -> bool {
    version.starts_with("10.0.")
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
pub(crate) fn newer(offer: &str, current: &str, mask: &str) -> bool {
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
        ..Default::default()
    }
}

/// The version the device runs now, or for Intel software the installed product's version.
fn running(o: &Offer) -> String {
    match o.instance.strip_prefix(SOFTWARE_PREFIX) {
        Some(key) => installed_by_guid(key).map(|i| i.version).unwrap_or_default(),
        None => crate::catdrv::running_version(&o.instance).unwrap_or_default(),
    }
}

/// Every device of the group runs the offered version or a newer one, compared as the scan did.
fn all_in(group: &[Offer]) -> bool {
    !group.is_empty()
        && group.iter().all(|o| {
            let v = running(o);
            !v.is_empty() && !(o.mask == GRAPHICS_MASK && basic_display(&v)) && !newer(&o.version, &v, &o.mask)
        })
}

/// Intel graphics: only the build (the last two parts) is compared (`newer_for`).
const GRAPHICS_MASK: &str = "O.O.X.X";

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

/// A package that only has to be run: downloaded and checked.
pub struct Ready {
    /// the offers of the package (one per device), at least one
    group: Vec<Offer>,
    /// its result so far: the checks it passed
    r: ItemResult,
    dir: std::path::PathBuf,
    file: std::path::PathBuf,
}

/// The result of a package that didn't go in; `dir` (its download) is deleted.
fn failed(mut r: ItemResult, why: impl Into<Stop>, dir: Option<&Path>, rep: &Reporter) -> ItemResult {
    let msg = match why.into() {
        Stop::No(m) => m,
        // held for the user's answer: the file stays, so that it isn't downloaded twice
        held => {
            let item = r.id.clone();
            held.put(&mut r, &item, rep);
            return r;
        }
    };
    if let Some(d) = dir {
        let _ = std::fs::remove_dir_all(d);
    }
    r.message = tr!("{msg}。可以改用 Intel 驱动与支持助理，或者点“官方页面”从 Intel 下载", msg);
    rep.send(&r.id, "error", &r.message);
    r
}

/// Download and check one Intel package, for `install`; `group` = the offers of that package (one
/// per device). Changes nothing on the system. Err = refused or failed, with the reason.
pub fn get_ready(group: &[Offer], s: &Settings, rep: &Reporter) -> Result<Ready, ItemResult> {
    let Some(o) = group.first() else { return Err(result_for(&Offer::default())) };
    let mut r = result_for(o);
    let item = r.id.clone();
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    if !o.can_install || !is_intel_url(&o.file_url) || o.sha1.len() != 40 || name.is_empty() || group.iter().any(|g| g.package_id != o.package_id) {
        return Err(failed(r, tr!("这个安装包机灵不能直接安装"), None, rep));
    }
    // the elevated app runs this file: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        return Err(failed(r, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"), None, rep));
    }
    let dir = sub_dir("downloads").join(format!("intel_{}", o.package_id));
    let _ = std::fs::create_dir_all(&dir);
    match prepare(o, &dir, s.defender_scan, &item, rep, &mut r.checks) {
        Ok(file) => {
            rep.send(&item, "ready", &crate::drivers::ready_message());
            Ok(Ready { group: group.to_vec(), r, dir, file })
        }
        Err(e) => Err(failed(r, e, Some(&dir), rep)),
    }
}

/// Whether Intel's installer says that the PC has to restart. The graphics package's outer program adds 1000
/// to the code of its Installer.exe, whose 14 is "Success, but to completely apply all required
/// settings/changes the system needs to be restarted" (32.0.101.9261 for an Arc B580, 2026-12-26: the card
/// stood at code 43 until then, and RigWise said that everything was done and verified).
fn wants_restart(code: Option<i32>) -> bool {
    matches!(code, Some(3010) | Some(1641) | Some(1014))
}

/// Run the package `get_ready` left.
pub fn install(ready: Ready, s: &Settings, rep: &Reporter) -> ItemResult {
    let Ready { group, mut r, dir, file } = ready;
    let group = group.as_slice();
    let o = &group[0];
    let item = r.id.clone();
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    let fail = |r: ItemResult, msg: String, dir: Option<&Path>| failed(r, msg, dir, rep);

    let software = group.iter().all(|g| g.software);
    // the graphics package replaces ControlLib.dll, which the live monitor has open
    let _swap = group.iter().any(|g| g.mask == GRAPHICS_MASK).then(crate::igcl::close_for_driver_swap);
    if o.silent {
        rep.send(&item, "install", &tr!("正在安装 Intel 显卡驱动（不弹窗口，通常几分钟）：屏幕可能会黑一下或闪几下，这是正常的"));
    } else if software {
        rep.send(&item, "install", &tr!("Intel 的安装程序已经打开：请在它的窗口里按提示点完。机灵会等它结束，再确认装上了新版本"));
    } else {
        rep.send(&item, "install", &tr!("Intel 的安装程序已经打开：请在它的窗口里按提示点完。机灵会等它结束，再确认设备用上了新驱动"));
    }
    log(&format!("Intel install: {} {} ({}) {:?}", o.package, o.version, name, o.options));
    // a device already waiting for a restart (a driver installed earlier in this run) says nothing
    // about what Intel's installer does
    let waited_before: Vec<bool> = group.iter().map(|g| system::device_waits_for_restart(&g.instance)).collect();
    let lingering = || rep.send(&item, "install", &tr!("新驱动已经装上，正在等 Intel 的安装程序关闭…"));
    let waited = match util::run_and_wait(&file, &o.options, || all_in(group), lingering, LINGER, MAX_WAIT) {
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
    r.reboot = wants_restart(code);
    let now: Vec<String> = group.iter().map(running).collect();
    if all_in(group) {
        r.ok = true;
        r.verified = true;
        for (g, v) in group.iter().zip(&now) {
            r.checks.push(tr!("✔ 已确认：{device} 现在用的是 {v}", device = g.device, v));
        }
        r.message = tr!("已更新到 {v}", v = o.version);
        // the device names the new driver already, but doesn't work with it until the restart
        let stuck: Vec<&Offer> = group.iter().filter(|g| system::device_problem(&g.instance).is_some_and(|p| p != 0)).collect();
        if !stuck.is_empty() {
            log(&format!("Intel install: {} reports a problem with the new driver", stuck.iter().map(|g| g.device.as_str()).collect::<Vec<_>>().join(", ")));
            r.reboot = true;
        }
        if r.reboot {
            r.message = tr!("已更新到 {v}，要重启电脑才能正常工作", v = o.version);
        }
    } else if waited.timed_out {
        r.message = tr!("Intel 的安装程序 2 小时还没结束，机灵不再等它；装完后重新扫描就能看到结果");
    } else if wants_restart(code) || (code == Some(0) && group.iter().zip(&waited_before).any(|(g, before)| !before && system::device_waits_for_restart(&g.instance))) {
        // the installer says so (3010 / 1641), or the device itself waits for a restart
        r.ok = true;
        r.reboot = true;
        r.checks.push(tr!("ℹ 现在读到的版本是 {now}，重启后再确认", now = now.join(", ")));
        r.message = tr!("安装程序已完成，重启电脑后生效");
    } else if matches!(code, Some(1602) | Some(1223)) {
        r.message = tr!("安装被取消了");
    } else if code == Some(0) {
        // exit 0 alone proves nothing: the unpacker's code, or an installer that found nothing to do
        r.checks.push(tr!("⚠ 现在读到的版本还是 {now}", now = now.join(", ")));
        r.message = if software {
            tr!("安装程序结束了，但装的还是原来的版本，没能确认装上了新版本。重新扫描看看；还是旧版本的话，改用 Intel 驱动与支持助理")
        } else {
            tr!("安装程序结束了，但设备还在用原来的驱动，没能确认装上了新版本。重新扫描看看；还是旧版本的话，改用 Intel 驱动与支持助理")
        };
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
fn prepare(o: &Offer, dir: &Path, defender: bool, item: &str, rep: &Reporter, checks: &mut Vec<String>) -> Result<std::path::PathBuf, Stop> {
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    let file = dir.join(util::safe_name(name));
    let size = if o.size > 0 { fmt_size(o.size) } else { "?".into() };
    rep.send(item, "download", &tr!("正在从 Intel 官网下载 {name}（{size}）…", name = o.package, size));
    let got = if crate::trust::kept(&file, item) {
        std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0)
    } else {
        crate::drivers::patiently(item, rep, || crate::drivers::download_checked(&o.file_url, &file, item, rep, is_intel_url))?
    };
    checks.push(tr!("✔ 从 Intel 官方服务器下载：{host}", host = crate::drivers::url_host(&o.file_url)));
    if o.size > 0 && got != o.size {
        return Err(tr!("下载的文件大小和 Intel 驱动目录里写的不一样，已拒绝安装").into());
    }
    rep.send(item, "verify", &tr!("正在核对校验值、数字签名和病毒扫描…"));
    if sha1_file(&file)? != o.sha1 {
        return Err(tr!("下载的文件和 Intel 驱动目录里的校验值不符，已拒绝安装").into());
    }
    checks.push(tr!("✔ 和 Intel 驱动目录里的校验值一致（SHA-1）"));
    let sig = verify::authenticode(&file);
    if sig.state != SigState::Valid || sig.signer != INTEL_SIGNER {
        return Err(tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail).into());
    }
    checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if defender {
        rep.send(item, "verify", &tr!("正在用 Microsoft Defender 扫描…"));
        checks.push(crate::trust::scanned(&file, item, "")?);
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
                let _ = crate::util::write_atomic(&p, s);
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
    let r = client.get(DATA_URL).timeout(Duration::from_secs(60)).send().map_err(crate::drivers::web_error)?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    // after redirects: still https, still Intel
    if !crate::drivers::https_host_in(r.url().as_str(), &["intel.com"]) {
        return Err(tr!("下载地址被转到了 Intel 以外的网站：{host}", host = crate::drivers::url_host(r.url().as_str())));
    }
    let hash = r.headers().get("X-DSA-Hash").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_ascii_lowercase());
    let mut body = Vec::new();
    r.take(MAX_ZIP as u64 + 1).read_to_end(&mut body).map_err(crate::drivers::read_error)?;
    if body.len() > MAX_ZIP {
        return Err(tr!("Intel 的驱动目录文件格式变了，读不了"));
    }
    // without Intel's hash there is nothing to check the zip against: use the cached copy instead
    let Some(h) = hash else { return Err(tr!("Intel 没有给出驱动目录的校验值，没法核对")) };
    {
        use sha1::{Digest, Sha1};
        if hex::encode(Sha1::digest(&body)) != h {
            return Err(tr!("下载的驱动目录和 Intel 给的校验值不符"));
        }
    }
    let software = zip_text(&body, "software-configurations.json")?;
    let os = zip_text(&body, "os.json")?;
    // a catalog that can't be understood must not replace the saved one that can
    if !known_layout(&parse_packages(&software), &parse_os(&os)) {
        return Err(tr!("Intel 的驱动目录换了格式，机灵看不懂"));
    }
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

    #[test]
    fn codes_that_ask_for_a_restart() {
        assert!([3010, 1641, 1014].into_iter().all(|c| wants_restart(Some(c))));
        assert!([0, 1, 14, 1000, 1001, 1602].into_iter().all(|c| !wants_restart(Some(c))) && !wants_restart(None));
    }
    use std::time::Instant;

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
        PcDev {
            instance: format!("{}\\1", ids[0]),
            name: name.into(),
            ids: ids.iter().map(|s| s.to_string()).collect(),
            version: version.into(),
            date: String::new(),
            display: name.contains("Graphics"),
        }
    }

    fn offers(pkgs: &[Package], oses: &[OsEntry], build: u32, devs: &[PcDev], sw: &dyn Fn(&str) -> Option<Installed>) -> Vec<Offer> {
        compare(pkgs, oses, build, devs, sw).offers
    }

    /// A field with another name doesn't read as "nothing newer for this PC".
    #[test]
    fn a_renamed_field_is_no_catalog() {
        let ok = |pkgs: &str, oses: &str| known_layout(&parse_packages(pkgs), &parse_os(oses));
        assert!(ok(PKGS, OS));
        for field in ["DetectionValues", "DetectionType", "Components", "OperatingSystems", "Files", "Url", "Version"] {
            assert!(!ok(&PKGS.replace(&format!("\"{field}\":"), "\"Other\":"), OS), "{field}");
        }
        for field in ["OperatingSystems", "DsaId", "CanMatch", "BuildMin"] {
            assert!(!ok(PKGS, &OS.replace(&format!("\"{field}\":"), "\"Other\":")), "{field}");
        }
        assert!(!ok("[]", OS) && !ok(PKGS, "{}"));
    }

    /// What the card may say it compared: listed for this Windows, newer or not.
    #[test]
    fn devices_the_catalog_lists() {
        let (pkgs, oses) = (parse_packages(PKGS), parse_os(OS));
        let listed = |build, devs: &[PcDev]| compare(&pkgs, &oses, build, devs, &|_| None).devices;
        let wifi = |v: &str| dev("Intel(R) Wi-Fi 6E AX210 160MHz", v, &[r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086"]);
        let lan = dev("Intel(R) Ethernet Controller (3) I225-V", "2.1.5.15", &[r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03", r"PCI\VEN_8086&DEV_15F3"]);
        // the 7700X: its board's network port is the only Intel chip, and Intel doesn't list it
        assert!(listed(26300, std::slice::from_ref(&lan)).is_empty());
        // current or not, one name however many of them
        for v in ["24.80.0.4", "24.90.0.3", "99.0"] {
            assert_eq!(listed(26300, &[lan.clone(), wifi(v), wifi(v)]), ["Intel(R) Wi-Fi 6E AX210 160MHz"], "{v}");
        }
        // the Wi-Fi package has no file for Windows 10
        assert!(listed(19045, &[wifi("24.80.0.4")]).is_empty());
        // installed software counts as well, a current one too
        let sw = r#"[{"Id":9,"Version":"2.0","Name":"Intel tool","Components":[{"DetectionType":"Guid","DetectionValues":["A523549E-6218-494F-AFD9-67122B3DA898"]}],"Files":[{"OperatingSystems":["windows-11"]}]}]"#;
        let found = compare(&parse_packages(sw), &oses, 26300, &[], &|_| Some(Installed { name: "Killer Suite".into(), version: "2.0".into() }));
        assert_eq!((found.offers.len(), found.devices.len(), found.software), (0, 0, vec!["Killer Suite".to_string()]));
    }

    #[test]
    fn intel_devices_by_their_ids() {
        let raw = |name: &str, id: &str, inbox| RawDevice { name: name.into(), dev_id: id.into(), inbox, ..Default::default() };
        let l = [
            raw("I225-V", r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043", false),
            raw("Bluetooth", r"USB\VID_8087&PID_0032\5&1", false),
            raw("Bluetooth", r"USB\VID_8087&PID_0032\5&2", false),
            raw("PCI Express Root Port", r"PCI\VEN_8086&DEV_1136", true),
            raw("RTL8126", r"PCI\VEN_10EC&DEV_8126&SUBSYS_00018086", false),
        ];
        assert_eq!(by_id(&l), ["I225-V", "Bluetooth"]);
    }

    #[test]
    fn graphics_by_build_and_date() {
        let mut g = dev("Intel(R) UHD Graphics", "31.0.101.5594", &[r"PCI\VEN_8086&DEV_9A60"]);
        // a higher driver-model part with an older build is not newer
        assert!(!newer_for(&g, "32.0.101.5590", "", "2026-12-04"));
        assert!(newer_for(&g, "32.0.101.7095", "", "2026-12-04"));
        // no real driver: Microsoft Basic Display Adapter, versioned like Windows itself
        let basic = PcDev { version: "10.0.26100.1".into(), date: "2006-06-21".into(), ..g.clone() };
        assert!(newer_for(&basic, "32.0.101.7095", "", "2026-12-04"));
        // a package dated before the running driver never counts
        g.date = "2026-12-10".into();
        assert!(!newer_for(&g, "32.0.101.7095", "", "2026-12-04"));
        // not graphics: every part, as before
        let w = dev("Intel(R) Wi-Fi 6E AX210 160MHz", "24.80.0.4", &[r"PCI\VEN_8086&DEV_2725"]);
        assert!(newer_for(&w, "24.90.0.3", "", ""));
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
        let o = offers(&pkgs, &oses, 26300, &[igpu, wifi, killer, lan, npu], &|_| None);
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
        assert_eq!((o[0].options.clone(), o[0].silent), (vec!["-s".to_string()], true));
        assert!(!o[1].can_install && !o[2].can_install);
        // installed already, or newer: nothing
        let igpu = dev("Intel(R) UHD Graphics", "32.0.101.7095", &[r"PCI\VEN_8086&DEV_9A60"]);
        assert!(offers(&pkgs, &oses, 26300, &[igpu], &|_| None).is_empty());
        // Windows 10 22H2: the graphics package has a file for it, the Wi-Fi one doesn't
        let igpu = dev("Intel(R) UHD Graphics", "32.0.101.7092", &[r"PCI\VEN_8086&DEV_9A60"]);
        let wifi = dev("Wi-Fi", "1.0", &[r"PCI\VEN_8086&DEV_2725&SUBSYS_00248086"]);
        assert_eq!(offers(&pkgs, &oses, 19045, &[igpu, wifi], &|_| None).len(), 1);
    }

    /// Intel software by its MSI UpgradeCode: the Killer Performance Suite of the 2026-12-14
    /// catalog (cut down) against the G513QY's "Killer Performance Driver Suite UWD" 50.26.915.
    #[test]
    fn software_by_upgrade_code() {
        let pkgs = parse_packages(
            r#"[{"Id":933045,"Version":"50.26.1103.2762","DisplayReleaseDate":"2026-12-08T00:00:00Z","Name":"Intel® Killer™ Performance Suite","Url":"https://www.intel.com/killer.html","BoardNumbers":[],"ModelNumbers":[],
              "Components":[{"Category":"OtherDownloads","Version":"50.26.1103","DetectionType":"Guid","DetectionValues":["A523549E-6218-494F-AFD9-67122B3DA898"],"OperatingSystemOverrides":["windows-11-26h2-64"]},
                            {"Category":"Wireless","Version":"24.90.0.3","DetectionType":"Default","DetectionValues":["VEN_8086&DEV_2725&SUBSYS_*1A56"],"OperatingSystemOverrides":["windows-11-26h2-64"]}],
              "Files":[{"OperatingSystems":["windows-11-26h2-64"],"Size":203518232,"Url":"https://downloadmirror.intel.com/933045/KillerPerformanceSuite_50.26.1103.2762_UWD_x64.exe","Hash":"1EF06A4C46BE64EABF1FE3D745D5560EB6B21F58"}]},
             {"Id":918134,"Version":"8.1.54","Name":"Intel® Processor Identification Utility","Components":[{"Category":"OtherDownloads","Version":null,"DetectionType":"Guid","DetectionValues":["{d8c2af0c-121f-43d4-ac10-68841fba086c}"]}],
              "Files":[{"OperatingSystems":["windows-11-64"],"Url":"https://downloadmirror.intel.com/918134/Intel_Processor_Identification_Utility_v8.1.54.exe","Hash":"0000000000000000000000000000000000000000"}]},
             {"Id":927220,"Version":"26.08.100.3","Name":"Intel® Platform Performance Package","Components":[{"Category":"OtherDownloads","DetectionType":"Custom","DetectionValues":["IPPPBUNDLE"]}],"Files":[{"OperatingSystems":["windows-11-64"]}]}]"#,
        );
        let oses = parse_os(OS);
        let killer = "{A523549E-6218-494F-AFD9-67122B3DA898}";
        let piu = "{D8C2AF0C-121F-43D4-AC10-68841FBA086C}";
        let installed = |v: &'static str| move |k: &str| (k == killer).then(|| Installed { name: "Killer Performance Driver Suite UWD".into(), version: v.into() });
        // the Wi-Fi driver is current: only the software is offered
        let wifi = dev("Killer(R) Wi-Fi 6E AX1675x 160MHz", "24.90.0.3", &[r"PCI\VEN_8086&DEV_2725&SUBSYS_16741A56&REV_1A", r"PCI\VEN_8086&DEV_2725&SUBSYS_16741A56"]);
        let o = offers(&pkgs, &oses, 26340, std::slice::from_ref(&wifi), &installed("50.26.915"));
        assert_eq!(o.len(), 1);
        assert_eq!((o[0].instance.as_str(), o[0].device.as_str(), o[0].current.as_str(), o[0].version.as_str()), ("MSI:{A523549E-6218-494F-AFD9-67122B3DA898}", "Killer Performance Driver Suite UWD", "50.26.915", "50.26.1103"));
        assert!(o[0].software && o[0].can_install && o[0].package_id == 933045 && o[0].sha1 == "1ef06a4c46be64eabf1fe3d745d5560eb6b21f58");
        // installed at that version or later, or not installed at all: nothing
        assert!(offers(&pkgs, &oses, 26340, std::slice::from_ref(&wifi), &installed("50.26.1103")).is_empty());
        assert!(offers(&pkgs, &oses, 26340, std::slice::from_ref(&wifi), &installed("50.26.1103.2762")).is_empty());
        assert!(offers(&pkgs, &oses, 26340, std::slice::from_ref(&wifi), &|_| None).is_empty());
        // an older Wi-Fi driver too: one offer per item, both from the one package
        let old = dev("Killer(R) Wi-Fi 6E AX1675x 160MHz", "24.80.0.4", &wifi.ids.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        let o = offers(&pkgs, &oses, 26340, &[old], &installed("50.26.915"));
        assert_eq!(o.iter().map(|o| (o.software, o.package_id)).collect::<Vec<_>>(), vec![(true, 933045), (false, 933045)]);
        // a GUID in braces and lower case; no component version: the package's; "Custom" ignored
        let o = offers(&pkgs, &oses, 26340, &[], &|k: &str| (k == piu).then(|| Installed { name: String::new(), version: "8.0.40".into() }));
        assert_eq!(o.iter().map(|o| (o.device.as_str(), o.version.as_str())).collect::<Vec<_>>(), vec![("Intel® Processor Identification Utility", "8.1.54")]);
        assert_eq!(guid_key("a523549e-6218-494f-afd9-67122b3da898").as_deref(), Some(killer));
        assert_eq!(guid_key("IPPPBUNDLE"), None);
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
        // only Intel's download mirror, only https
        assert!(!installable(&f("https://www.intel.com/1/BT.exe", h)), "other Intel host");
        assert!(!installable(&f("http://downloadmirror.intel.com/1/BT.exe", h)), "http");
        assert!(!installable(&f("https://downloadmirror.intel.com.evil.example/1/BT.exe", h)));
        assert_eq!(silent_args("https://downloadmirror.intel.com/934571/gfx_win_101.7095.exe"), (vec!["-s".to_string()], true));
        assert_eq!(silent_args("https://downloadmirror.intel.com/1/WiFi-24.90.0.3-Driver64-Win10-Win11.exe"), (vec![], false));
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
    /// package does): `util::run_and_wait` must wait for the child too, and report the first exit code.
    #[test]
    #[ignore]
    fn live_intel_job_wait() {
        // run_and_wait makes a tmp folder next to the file, as for a download: a copy of cmd.exe
        let dir = std::env::temp_dir().join(format!("rigwise-jobwait-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cmd = dir.join("cmd.exe");
        std::fs::copy(std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe"), &cmd).unwrap();
        // no "" title for start: Rust quotes it as \"\" and start then looks for a program named \"
        let args: Vec<String> = ["/d", "/c", "echo", "%TEMP%>temp.txt", "&", "start", "/min", "ping", "-n", "4", "127.0.0.1"].iter().map(|s| s.to_string()).collect();
        let t = Instant::now();
        let w = util::run_and_wait(&cmd, &args, || false, || {}, LINGER, MAX_WAIT).unwrap();
        let secs = t.elapsed().as_secs_f64();
        println!("ended {} code {:?} after {secs:.1} s", w.ended, w.code);
        assert!(w.ended && w.code == Some(0) && !w.timed_out);
        assert!(secs > 2.5, "waited for ping (3 s), not just for cmd");
        // the installer's TEMP is a new short folder (`util::installer_temp`), not the user's
        // %TEMP%, and it is gone once everything in the job has ended
        let temp = std::fs::read_to_string(dir.join("temp.txt")).unwrap();
        let temp = std::path::PathBuf::from(temp.trim());
        println!("child TEMP = {}", temp.display());
        assert_ne!(temp, std::env::temp_dir());
        assert!(temp.as_os_str().len() <= std::env::temp_dir().as_os_str().len() + 8, "{}", temp.display());
        assert!(!temp.exists(), "removed after the run");
        // `done` true at once: told once, still waits for the job to end (LINGER is far away)
        let told = std::cell::Cell::new(0);
        let w = util::run_and_wait(&cmd, &args, || true, || told.set(told.get() + 1), LINGER, MAX_WAIT).unwrap();
        assert!(w.ended && told.get() == 1);
        let _ = std::fs::remove_dir_all(&dir);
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
            options: silent_args(&f.url).0,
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
    /// RIGWISE_INTEL_AS="I225-V=PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03;…" asks about another PC's devices.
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
            system::wmi_rows(&w, "SELECT DeviceName, DriverVersion, DeviceID FROM Win32_PnPSignedDriver")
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
        let devs = match std::env::var("RIGWISE_INTEL_AS") {
            // Windows lists a device's ID with and without its revision and board
            Ok(v) => v
                .split(';')
                .filter_map(|d| d.split_once('='))
                .map(|(name, id)| dev(name, "1.0", &id.match_indices('&').map(|(i, _)| &id[..i]).chain([id]).rev().collect::<Vec<_>>()))
                .collect(),
            Err(_) => pc_devices(&raw).unwrap(),
        };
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
        for p in &pkgs {
            for comp in p.components.iter().filter(|c| c.detection_type.eq_ignore_ascii_case("Guid")) {
                for key in comp.detection_values.iter().filter_map(|v| guid_key(v)) {
                    if let Some(i) = installed_by_guid(&key) {
                        println!("  software {} [{}] {key} — {} {}", i.name, i.version, p.name, comp.version);
                    }
                }
            }
        }
        let Compared { offers, devices, software } = compare(&pkgs, &oses, build, &devs, &installed_by_guid);
        println!("listed for this Windows: devices {devices:?}, software {software:?}");
        for o in offers {
            println!("OFFER {} {} -> {} ({}, {}) {}", o.device, o.current, o.version, o.package, o.date, o.url);
        }
    }
}
