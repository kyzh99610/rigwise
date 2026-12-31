//! Driver updates from the Microsoft Update Catalog (catalog.update.microsoft.com), matched to
//! this PC by exact hardware ID.
//!
//! Windows Update only offers what a vendor published for automatic install. The catalog also
//! holds the drivers published for manual install, for example Qualcomm's own Bluetooth driver
//! for a card that runs on Windows' generic driver. Every package there was signed by Microsoft
//! (WHQL), the catalog's detail page lists the hardware IDs each package supports, and the file
//! comes from Microsoft's servers with its SHA-1 in the file name.
//!
//! A package is offered only when Windows itself would pick it for the device (driver ranking:
//! the more specific hardware-ID match first, then the newer date) and it is newer than the
//! driver running now, so an install never downgrades anything. Where the board maker stopped
//! updating and the chip maker's newer package lists only other makers' boards, the scan says so
//! (`CatalogScan::lagging`) instead of installing anything: Windows ranks a board-specific match
//! above the chip's own ID (a compatible ID on PCI devices with a SUBSYS), so a forced install
//! would be replaced by the older board driver again. Storage controllers, NVIDIA
//! graphics (see the NVIDIA card) and firmware are left alone. Scanning only reads; installing
//! needs the user's click, makes a restore point first (lib.rs) and checks afterwards that the
//! device really runs the new driver, otherwise the package is removed again.

use crate::apps::ItemResult;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::system::{self, var_list, var_str, wmi, wmi_rows};
use crate::util::{self, fmt_size, log, sub_dir};
use crate::trust;
use crate::verify::{self, SigState};
use crate::{drivers, wufix};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtOrd};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

const SEARCH: &str = "https://www.catalog.update.microsoft.com/Search.aspx?q=";
const DETAIL: &str = "https://www.catalog.update.microsoft.com/ScopedViewInline.aspx?updateid=";
const DOWNLOAD: &str = "https://www.catalog.update.microsoft.com/DownloadDialog.aspx";
/// Certificate names catalog driver cabinets are signed with (compared exactly).
const CAB_SIGNERS: &[&str] = &["Microsoft Windows Hardware Compatibility Publisher", "Microsoft Corporation", "Microsoft Windows"];
/// Parallel requests. The catalog answers too many at once with a "Too many search requests"
/// page (HTTP 200, `searchThrottled`), retried after a pause.
const THREADS: usize = 4;
/// Detail pages checked per device at most, newest first.
const MAX_DETAILS: usize = 6;
/// Replacing Windows' own driver only with a vendor driver from this date on: old packages
/// published "for Windows 10 and later" (USB 3 and SATA drivers from 2015…) are worse than
/// what Windows has built in today.
const GENERIC_FLOOR: &str = "2020-01-01";

// ------------------------------------------------------------------ results

#[derive(Serialize, Clone, Debug)]
pub struct CatDevice {
    /// device instance ID (upper case, as WMI reports it)
    pub instance: String,
    pub name: String,
    /// the driver running now, for the window
    pub current: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct CatalogDriver {
    /// the catalog's update ID (same as Windows Update's)
    pub guid: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub version: String,
    pub date: String,
    pub size: u64,
    pub size_text: String,
    pub category: String,
    /// "missing" (the device has no driver), "generic" (replaces Windows' generic driver), "newer",
    /// "store" (a better driver already on this PC that the device doesn't run: `guid` is
    /// "store:oem16.inf", nothing to download)
    pub kind: &'static str,
    pub devices: Vec<CatDevice>,
    /// the hardware ID (lower case) the package lists for these devices
    pub hwid: String,
    /// the version the makers' cards offer for all of these devices, released on or after this
    /// package ("" = none), and its date: listed, but neither ticked nor counted
    /// (`drivers::mark_catalog`)
    pub instead: String,
    pub instead_date: String,
    /// nothing needs it (`system::drive_extra`): listed, but neither ticked nor counted
    pub optional: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct CatalogScan {
    pub drivers: Vec<CatalogDriver>,
    /// devices looked up
    pub devices: usize,
    /// lookups the catalog kept refusing (throttled): the result may be incomplete
    pub failed: usize,
    pub error: String,
    /// devices whose chip maker published a newer driver for the same chip that lists only other
    /// makers' hardware IDs: nothing to install, but the user learns the board maker lags behind
    pub lagging: Vec<CatLag>,
    /// the catalog refused more requests for now ("Too many search requests"): the window scans
    /// again a few minutes later by itself, and only what is still missing is asked for
    pub throttled: bool,
    /// lookups the connection lost, not the catalog refused: the window says so and also scans again
    pub offline: bool,
    /// the newest BIOS package the catalog has for this PC's system firmware: shown on the BIOS
    /// card, never installed from here
    pub firmware: Option<FirmwareOffer>,
}

/// A system firmware (BIOS) package in the catalog for this PC's ESRT GUID.
#[derive(Serialize, Clone, Debug)]
pub struct FirmwareOffer {
    /// the catalog's update ID
    pub guid: String,
    pub title: String,
    pub provider: String,
    /// the package's model text ("MS-15M4 SBIOS Ver.10C")
    pub model: String,
    pub version: String,
    /// the package's driver date, YYYY-MM-DD
    pub date: String,
    pub size_text: String,
    /// "newer": a newer BIOS than this PC runs; "likely": newer going by the dates only;
    /// "current": nothing newer than this PC's BIOS
    pub state: &'static str,
    /// how that was decided (translated)
    pub why: String,
    /// how many BIOS versions for this PC the catalog has (of the newest looked at)
    pub versions: usize,
}

#[derive(Serialize, Clone, Debug)]
pub struct CatLag {
    pub instance: String,
    pub name: String,
    pub current: String,
    pub provider: String,
    pub version: String,
    pub date: String,
}

// ------------------------------------------------------------------ this PC

struct Os {
    build: u32,
    /// "24H2", lower case
    display: String,
    /// as the catalog writes it: "amd64" / "arm64" / "x86"
    arch: &'static str,
}

fn os() -> Os {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").ok();
    let get = |n: &str| k.as_ref().and_then(|k| k.get_value::<String, _>(n).ok()).unwrap_or_default();
    let arch = match util::native_arch().to_uppercase().as_str() {
        "ARM64" => "arm64",
        "X86" => "x86",
        _ => "amd64",
    };
    Os { build: get("CurrentBuild").parse().unwrap_or(0), display: get("DisplayVersion").to_lowercase(), arch }
}

#[derive(Clone, Debug, Default)]
struct Current {
    version: String,
    /// YYYY-MM-DD
    date: String,
    provider: String,
    /// lower case
    matching: String,
    /// lower case, "oem12.inf" for third-party packages, "bth.inf" for Windows' own
    inf: String,
}

impl Current {
    fn inbox(&self) -> bool {
        !self.inf.starts_with("oem")
    }
}

#[derive(Clone, Debug)]
struct Dev {
    instance: String,
    name: String,
    class: String,
    /// lower case: hardware IDs (most specific first), then compatible IDs
    ids: Vec<String>,
    /// how many of `ids` are hardware IDs (the rest are compatible IDs)
    hw: usize,
    /// Device Manager problem code (28 = no driver)
    problem: u32,
    cur: Option<Current>,
}

/// "6-3-2026" (driver key) -> "2026-06-03"
pub(crate) fn reg_date(s: &str) -> String {
    let p: Vec<&str> = s.trim().split(['-', '/']).collect();
    match p.as_slice() {
        [m, d, y] if y.len() == 4 => match (m.parse::<u32>(), d.parse::<u32>()) {
            (Ok(m), Ok(d)) => format!("{y}-{m:02}-{d:02}"),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// The driver version a device runs now (`intelcat` checks its installs with it).
pub(crate) fn running_version(instance: &str) -> Option<String> {
    current_driver(instance).map(|c| c.version).filter(|v| !v.is_empty())
}

/// The driver a device runs now, from its driver key (readable without admin rights).
fn current_driver(instance: &str) -> Option<Current> {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let e = hk.open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\{instance}")).ok()?;
    let drv: String = e.get_value("Driver").ok()?;
    let k = hk.open_subkey(format!(r"SYSTEM\CurrentControlSet\Control\Class\{drv}")).ok()?;
    let get = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
    let c = Current {
        version: get("DriverVersion"),
        date: reg_date(&get("DriverDate")),
        provider: get("ProviderName"),
        matching: get("MatchingDeviceId").to_lowercase(),
        inf: get("InfPath").to_lowercase(),
    };
    (!c.version.is_empty() || !c.inf.is_empty()).then_some(c)
}

/// Devices worth a lookup: real hardware on PCI / USB / HD Audio / ACPI / I²C HID.
fn wanted(instance: &str, class: &str, hw: &[String]) -> bool {
    const BUSES: &[&str] = &["PCI\\", "USB\\", "HDAUDIO\\", "INTELAUDIO\\", "ACPI\\", "HID\\"];
    let Some(first) = hw.first() else { return false };
    // of an external drive only its control interface, never the disk
    if instance.starts_with("USBSTOR\\") || instance.starts_with("SCSI\\") {
        return crate::system::drive_extra(first);
    }
    if !BUSES.iter().any(|b| instance.starts_with(b)) || instance.starts_with("USB\\ROOT_HUB") {
        return false;
    }
    if let Some(id) = first.strip_prefix("acpi\\") {
        // Windows' own ACPI devices (PNPxxxx, processors, buttons, thermal zones) have no vendor driver
        if ["pnp", "ven_pnp", "acpi", "ven_acpi", "genuineintel", "authenticamd", "fixedbutton", "thermalzone"].iter().any(|p| id.starts_with(p)) {
            return false;
        }
    }
    // HID: only parts with their own vendor ID (I²C touchpads, touchscreens); USB HID interfaces
    // are looked up through their USB parent
    if instance.starts_with("HID\\") && !first.starts_with("hid\\ven_") {
        return false;
    }
    let c = class.to_lowercase();
    // storage controllers: a wrong driver can keep Windows from starting, never touched here
    if matches!(c.as_str(), "hdc" | "scsiadapter" | "processor" | "computer" | "volume" | "diskdrive" | "firmware" | "softwarecomponent" | "softwaredevice") {
        return false;
    }
    // NVIDIA graphics: the official driver from nvidia.com, see the NVIDIA card
    !(c == "display" && first.starts_with("pci\\ven_10de"))
}

/// Windows' own driver is the right one for hubs, USB host controllers, PCI bridges and USB
/// composite parents (their interfaces are looked up one by one).
fn worth_checking(cur: Option<&Current>) -> bool {
    let Some(c) = cur else { return true };
    if !c.inbox() {
        return true;
    }
    let m = c.matching.as_str();
    !(m == "usb\\composite" || m.starts_with("usb\\class_09") || m.starts_with("pci\\cc_0c03") || m.starts_with("pci\\cc_06"))
}

/// What to call a device: Windows' name for it, else its instance ID, which `wanted` has checked
/// starts with a bus ("PCI\VEN_…"). So a line about a device never starts with nothing.
fn device_name(name: String, instance: &str) -> String {
    if name.trim().is_empty() { instance.to_string() } else { name }
}

/// The devices to look up. An error when Windows' hardware queries (WMI) don't answer: every PC
/// has devices, so an empty answer is one too.
fn devices() -> Result<Vec<Dev>, String> {
    let rows = crate::system::wmi_query(&wmi()?, "SELECT DeviceID, Name, PNPClass, HardwareID, CompatibleID, ConfigManagerErrorCode FROM Win32_PnPEntity")?;
    if rows.is_empty() {
        return Err("Win32_PnPEntity: 0".into());
    }
    let mut out = Vec::new();
    for r in rows {
        let instance = var_str(r.get("DeviceID")).to_uppercase();
        let hw: Vec<String> = var_list(r.get("HardwareID")).iter().map(|s| s.to_lowercase()).collect();
        let class = var_str(r.get("PNPClass"));
        if !wanted(&instance, &class, &hw) {
            continue;
        }
        let cur = current_driver(&instance);
        if !worth_checking(cur.as_ref()) {
            continue;
        }
        let n_hw = hw.len();
        let mut ids = hw;
        ids.extend(var_list(r.get("CompatibleID")).iter().map(|s| s.to_lowercase()));
        let name = var_str(r.get("Name"));
        out.push(Dev {
            name: device_name(name, &instance),
            instance,
            class,
            ids,
            hw: n_hw,
            problem: var_str(r.get("ConfigManagerErrorCode")).parse().unwrap_or(0),
            cur,
        });
    }
    Ok(out)
}

// ------------------------------------------------------------------ what to search for

fn strip_rev(id: &str) -> String {
    id.split('&').filter(|p| !p.starts_with("rev_")).collect::<Vec<_>>().join("&")
}

/// The device's base ID: "pci\ven_10ec&dev_8125", "usb\vid_0489&pid_e10a",
/// "hdaudio\func_01&ven_10ec&dev_1220", "acpi\amdi0101".
fn base_id(id: &str) -> String {
    let Some((bus, rest)) = id.split_once('\\') else { return id.to_string() };
    let keep: &[&str] = match bus {
        "pci" => &["ven_", "dev_"],
        "usb" => &["vid_", "pid_"],
        "hdaudio" | "intelaudio" => &["func_", "ven_", "dev_"],
        "hid" => &["ven_", "dev_"],
        _ => return id.to_string(),
    };
    let parts: Vec<&str> = rest.split('&').filter(|p| keep.iter().any(|k| p.starts_with(k))).collect();
    format!("{bus}\\{}", parts.join("&"))
}

/// Catalog searches for a device. The search finds the packages that list all the words of the
/// query (a hardware ID is one word, matched whole) and shows them newest first, 25 per page: the
/// board-specific ID (with SUBSYS) finds the board maker's packages, the base ID the chip maker's
/// newest ones. But it returns at most 1000 matches, and not the newest 1000 (`truncated`):
/// a cut-off search is repeated with this Windows version added (`narrow_terms`).
fn queries(d: &Dev) -> Vec<String> {
    let Some(first) = d.ids.first() else { return vec![] };
    // an external drive's control interface: its first ID ends in the four characters of the firmware's
    // revision ("USBSTOR\OtherWD______SES_Device______2003"), which no package lists
    if crate::system::drive_extra(first) {
        let plain = d.ids.iter().take(d.hw).find(|i| i.len() + 4 == first.len() && first.starts_with(i.as_str()));
        return vec![plain.unwrap_or(first).to_uppercase()];
    }
    let base = base_id(first);
    let mut q = Vec::new();
    if first.starts_with("pci\\") || first.starts_with("hdaudio\\") || first.starts_with("intelaudio\\") {
        let s = strip_rev(first);
        if s != base && s.contains("subsys_") {
            q.push(s.to_uppercase());
        }
    }
    q.push(base.to_uppercase());
    // ACPI: Windows lists "ACPI\VEN_AMDI&DEV_0010" first, but driver packages (and so the catalog)
    // use the older form "ACPI\AMDI0010", which comes second
    if first.starts_with("acpi\\ven_") {
        if let Some(old) = d.ids.iter().take(d.hw).find(|i| i.starts_with("acpi\\") && !i.contains('&')) {
            q.push(old.to_uppercase());
        }
    }
    q
}

/// Company of a driver provider, for "same chip maker": "Intel Corporation" -> "intel",
/// "MediaTek, Inc." -> "mediatek", "Realtek Semiconductor Corp." -> "realtek".
fn company(provider: &str) -> String {
    provider.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()).unwrap_or("").to_lowercase()
}

/// Words that narrow a search to packages published for this Windows version or the one before,
/// as the catalog's product names write them ("Windows 11 Client, version 25H2 and later",
/// "Windows 10, Vibranium and later"). A chip maker that still publishes targets current Windows.
fn narrow_terms(os: &Os) -> Vec<String> {
    if os.build >= 22000 {
        let i = WIN11.iter().rposition(|(_, b)| *b <= os.build).unwrap_or(0);
        return WIN11[..=i].iter().rev().take(2).map(|(n, _)| n.to_uppercase()).collect();
    }
    if os.build >= 19041 {
        return vec!["Vibranium".into(), "1809".into()];
    }
    vec!["1809".into()]
}

/// The catalog lists at most this many hardware IDs per update. A package that supports more is
/// published as several updates with the same title and size, each with its own slice of the IDs
/// (Intel Wi-Fi 24.90.0.3: four updates with 56 + 300 + 237 + 300 = 893 IDs, no ID twice), so
/// `choose` looks at more than one of them. A list this long may also be the first of those slices.
const HWID_LIST_CAP: usize = 300;

// ------------------------------------------------------------------ catalog pages

fn text(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                out.push(' ');
            }
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    let s = out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "1/20/2026" -> "2026-01-20"
fn us_date(s: &str) -> String {
    reg_date(s)
}

fn version_in(title: &str) -> String {
    title
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .rev()
        .find(|t| t.matches('.').count() >= 2 && t.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .unwrap_or("")
        .to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Row {
    guid: String,
    title: String,
    products: String,
    class: String,
    date: String,
    version: String,
    size: u64,
}

fn parse_rows(html: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(p) = rest.find("<tr id=\"") {
        let after = &rest[p + 8..];
        let end = after.find("</tr>").unwrap_or(after.len());
        let tr = &after[..end];
        rest = &after[end..];
        let Some(q) = tr.find('"') else { continue };
        let Some((guid, r)) = tr[..q].split_once("_R") else { continue };
        if guid.len() != 36 || !guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') || !r.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let cells: Vec<String> = tr
            .split("<td")
            .skip(1)
            .map(|c| text(c.split_once('>').map(|x| x.1).unwrap_or("").split("</td>").next().unwrap_or("")))
            .collect();
        if cells.len() < 7 {
            continue;
        }
        let version = if cells[5].chars().next().is_some_and(|c| c.is_ascii_digit()) { cells[5].clone() } else { version_in(&cells[1]) };
        out.push(Row {
            guid: guid.to_lowercase(),
            title: cells[1].clone(),
            products: cells[2].clone(),
            class: cells[3].clone(),
            date: us_date(&cells[4]),
            version,
            size: cells[6].split_whitespace().last().and_then(|x| x.parse().ok()).unwrap_or(0),
        });
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Detail {
    arch: String,
    provider: String,
    model: String,
    version: String,
    date: String,
    /// lower case
    hwids: Vec<String>,
}

/// Text of the element with this id, up to its closing `end` tag.
fn element(html: &str, id: &str, end: &str) -> String {
    let Some(p) = html.find(&format!("id=\"{id}\"")) else { return String::new() };
    let after = &html[p..];
    let Some(gt) = after.find('>') else { return String::new() };
    let body = &after[gt + 1..];
    text(&body[..body.find(end).unwrap_or(body.len())])
}

fn parse_detail(html: &str) -> Detail {
    // "<div id="archDiv"><span …>Architecture:</span> AMD64 </div>": drop the label
    let arch = {
        let Some(p) = html.find("id=\"archDiv\"") else { return Detail::default() };
        let body = &html[p..];
        let body = &body[..body.find("</div>").unwrap_or(body.len())];
        text(body.split_once("</span>").map(|x| x.1).unwrap_or(""))
    };
    let mut hwids = Vec::new();
    if let Some(p) = html.find("id=\"driverhwIDs\"") {
        let body = &html[p..];
        let body = &body[..body.find("labelSupportedUpdateIDs").unwrap_or(body.len())];
        for part in body.split("<div").skip(1) {
            let t = text(part.split_once('>').map(|x| x.1).unwrap_or("").split("</div>").next().unwrap_or("")).to_lowercase();
            if t.contains('\\') && !t.contains(' ') && !hwids.contains(&t) {
                hwids.push(t);
            }
        }
    }
    Detail {
        arch,
        provider: element(html, "ScopedViewHandler_driverProvider", "</span>"),
        model: element(html, "ScopedViewHandler_driverModel", "</span>"),
        version: element(html, "ScopedViewHandler_version", "</span>"),
        date: us_date(&element(html, "ScopedViewHandler_versionDate", "</span>")),
        hwids,
    }
}

const WIN11: &[(&str, u32)] = &[("21h2", 22000), ("22h2", 22621), ("23h2", 22631), ("24h2", 26100), ("25h2", 26200), ("26h1", 28000)];
const WIN10: &[(&str, u32)] = &[
    ("1507", 10240),
    ("1511", 10586),
    ("1607", 14393),
    ("1703", 15063),
    ("1709", 16299),
    ("1803", 17134),
    ("1809", 17763),
    ("1903", 18362),
    ("1909", 18363),
    ("2004", 19041),
    ("20h2", 19042),
    ("21h1", 19043),
    ("21h2", 19044),
    ("22h2", 19045),
];
const WIN10_NAMED: &[(&str, u32)] = &[
    ("windows 10", 10240),
    ("windows 10 anniversary update", 14393),
    ("windows 10 creators update", 15063),
    ("windows 10 fall creators update", 16299),
    ("windows 10 april 2018 update", 17134),
    ("windows 10 october 2018 update", 17763),
    ("windows 10 may 2019 update", 18362),
    ("windows 10, vibranium", 19041),
];

/// First build a catalog product ("windows 11 client, version 24h2", the text before
/// " and later") applies to. None = server, S mode, or a name we don't know.
fn min_build(seg: &str, os: &Os) -> Option<u32> {
    if seg.contains("server") || seg.contains(" s,") || seg.contains("10 s") || seg.contains("client s") {
        return None;
    }
    if let Some(v) = seg.strip_prefix("windows 11 client, version ").or_else(|| seg.strip_prefix("windows - client, version ")) {
        let v = v.trim();
        return WIN11.iter().find(|(n, _)| *n == v).map(|x| x.1).or_else(|| (v == os.display && os.build >= 22000).then_some(os.build));
    }
    if let Some(v) = seg.strip_prefix("windows 10, version ") {
        return WIN10.iter().find(|(n, _)| *n == v.trim()).map(|x| x.1);
    }
    WIN10_NAMED.iter().find(|(n, _)| seg == *n).map(|x| x.1)
}

/// Does one of the products in the catalog's "Products" column cover this Windows?
fn product_fits(products: &str, os: &Os) -> bool {
    let t = products.to_lowercase();
    t.match_indices("windows").any(|(i, _)| {
        let seg = &t[i..];
        match seg.find(" and later") {
            Some(e) if e < 90 => min_build(&seg[..e], os).is_some_and(|b| b <= os.build),
            _ => false,
        }
    })
}

pub(crate) fn ver_cmp(a: &str, b: &str) -> Ordering {
    let p = |s: &str| s.split('.').map(|x| x.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (p(a), p(b));
    for i in 0..x.len().max(y.len()) {
        let o = x.get(i).unwrap_or(&0).cmp(y.get(i).unwrap_or(&0));
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Offer(&'static str),
    /// Windows keeps the current driver (it matches a more specific ID): try older packages
    WorseRank,
    /// not newer than what runs now: older packages won't be either
    NotNewer,
}

/// "2026-01-21", 2 → "2026-01-19"; anything that is no date stays as it is.
fn day_before(date: &str, days: u64) -> String {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok().and_then(|d| d.checked_sub_days(chrono::Days::new(days))).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| date.to_string())
}

/// Would Windows pick this package (`rank` = position of its best hardware-ID match in the
/// device's ID list), and is it an improvement?
fn verdict(d: &Dev, rank: usize, version: &str, date: &str) -> Verdict {
    let Some(c) = d.cur.as_ref().filter(|_| d.problem != 28) else { return Verdict::Offer("missing") };
    let cur_rank = d.ids.iter().position(|i| *i == c.matching).unwrap_or(usize::MAX);
    if rank > cur_rank {
        return Verdict::WorseRank;
    }
    if c.inbox() {
        let better = rank < cur_rank || c.date.is_empty() || date > c.date.as_str();
        return if better && date >= GENERIC_FLOOR { Verdict::Offer("generic") } else { Verdict::NotNewer };
    }
    let newer = ver_cmp(version, &c.version) == Ordering::Greater && (c.date.is_empty() || date >= c.date.as_str());
    if newer { Verdict::Offer("newer") } else { Verdict::NotNewer }
}

struct Pick {
    row: Row,
    det: Detail,
    kind: &'static str,
    hwid: String,
}

/// `board` = packages the board-specific search (SUBSYS ID) found, with that ID's position in
/// `d.ids`. They get their own detail budget: on an older board the chip-ID search is full of newer
/// packages for other makers' machines, which would otherwise use up every look before the one that
/// lists this board. And the search matches whole IDs, so such a package lists the ID even when its
/// detail page shows a full slice of IDs without it (`HWID_LIST_CAP`).
fn choose(d: &Dev, rows: &[Row], board: &HashMap<String, usize>, detail: &dyn Fn(&str) -> Option<Detail>, os: &Os) -> (Option<Pick>, Option<CatLag>) {
    let mut cands: Vec<&Row> = Vec::new();
    for r in rows {
        let class = r.class.to_lowercase();
        if !class.starts_with("drivers") || class.contains("firmware") || r.title.to_lowercase().contains("firmware") || !product_fits(&r.products, os) {
            continue;
        }
        if !cands.iter().any(|x| x.guid == r.guid) {
            cands.push(r);
        }
    }
    // newest first; of one package's updates, those the board-specific search found come first
    cands.sort_by(|a, b| {
        b.date
            .cmp(&a.date)
            .then_with(|| ver_cmp(&b.version, &a.version))
            .then_with(|| board.contains_key(&b.guid).cmp(&board.contains_key(&a.guid)))
    });
    // A package (same title and size) is listed once per Windows version it targets, with the same
    // IDs, and when it supports more IDs than one update can list, once per slice of them, with
    // the same products (`HWID_LIST_CAP`): look at further updates of the same products until one
    // lists the device or one repeats a list already seen.
    let mut tried: HashMap<(String, u64), Tried> = HashMap::new();
    let mut settled: HashSet<(String, u64)> = HashSet::new();
    let (mut fetched, mut fetched_board) = (0, 0);
    let mut lag: Option<(CatLag, (String, u64))> = None;
    for r in cands.iter().copied() {
        let pkg = (r.title.clone(), r.size);
        if settled.contains(&pkg) {
            continue;
        }
        if let Some(t) = tried.get(&pkg) {
            if t.n >= SIBLINGS || (t.products != r.products && !board.contains_key(&r.guid)) {
                continue;
            }
        }
        if let Some(c) = &d.cur {
            if !c.inbox() && d.problem != 28 && !c.date.is_empty() && r.date < c.date {
                // the search list's date may be a day before the package's own (Qualcomm's 1/20/2026
                // for 1/21/2026), and Intel dates every chipset INF 1968-07-18: a higher version within
                // that day is looked at, and `verdict` then decides by the exact date
                if r.date < day_before(&c.date, 2) {
                    break;
                }
                if ver_cmp(&r.version, &c.version) != Ordering::Greater {
                    continue;
                }
            }
        }
        let budget = if board.contains_key(&r.guid) { &mut fetched_board } else { &mut fetched };
        if *budget == MAX_DETAILS {
            continue;
        }
        *budget += 1;
        let Some(det) = detail(&r.guid) else { continue };
        if !det.arch.to_lowercase().contains(os.arch) {
            settled.insert(pkg);
            continue;
        }
        let version = if det.version.chars().next().is_some_and(|c| c.is_ascii_digit()) { det.version.clone() } else { r.version.clone() };
        let date = if det.date.is_empty() { r.date.clone() } else { det.date.clone() };
        let listed = d.ids.iter().position(|id| det.hwids.contains(id));
        let cut = det.hwids.len() >= HWID_LIST_CAP;
        let Some(rank) = listed.or_else(|| if cut { board.get(&r.guid).copied() } else { None }) else {
            let t = tried.entry(pkg.clone()).or_insert_with(|| Tried { products: r.products.clone(), ids: det.hwids.clone(), n: 0 });
            if t.n > 0 && t.ids == det.hwids {
                // the same IDs again: copies of one list, not slices
                settled.insert(pkg.clone());
            }
            t.n += 1;
            // Newer, from the same chip maker, but only for other makers' boards (complete list):
            // nothing to install, worth saying. The newest such package is the one to name.
            if let Some(c) = d.cur.as_ref().filter(|c| !c.inbox() && d.problem != 28) {
                let same = !company(&det.provider).is_empty() && company(&det.provider) == company(&c.provider);
                if !cut && lag.is_none() && same && ver_cmp(&version, &c.version) == Ordering::Greater && (c.date.is_empty() || date > c.date) {
                    lag = Some((CatLag { instance: d.instance.clone(), name: d.name.clone(), current: current_text(Some(c)), provider: det.provider.clone(), version, date }, pkg));
                }
            }
            continue;
        };
        settled.insert(pkg.clone());
        // another slice of the same package lists the device: it is not for other makers only
        if lag.as_ref().is_some_and(|(_, p)| *p == pkg) {
            lag = None;
        }
        match verdict(d, rank, &version, &date) {
            Verdict::Offer(kind) => {
                let hwid = d.ids[rank].clone();
                let det = Detail { version, date, ..det };
                return (Some(Pick { row: r.clone(), det, kind, hwid }), None);
            }
            Verdict::WorseRank => continue,
            Verdict::NotNewer => break,
        }
    }
    // "other makers only" needs every slice of that package: not when some went unchecked
    let lag = lag.filter(|(_, pkg)| {
        let slices = cands.iter().filter(|r| r.title == pkg.0 && r.size == pkg.1 && tried.get(pkg).is_some_and(|t| t.products == r.products)).count();
        settled.contains(pkg) || tried.get(pkg).is_some_and(|t| t.n >= slices)
    });
    (None, lag.map(|(l, _)| l))
}

/// Updates of one package looked at, at most (see `choose`).
const SIBLINGS: usize = 4;

/// What `choose` saw of a package that didn't list the device.
struct Tried {
    products: String,
    ids: Vec<String>,
    n: usize,
}

fn get_once(client: &reqwest::blocking::Client, url: &str) -> Result<String, String> {
    let r = client.get(url).timeout(Duration::from_secs(45)).send().map_err(crate::drivers::web_error)?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    r.text().map_err(crate::drivers::web_error)
}

const THROTTLED: &str = "Too many search requests";

/// Seconds to wait before each try of one lookup the catalog refused.
const TRIES: [u64; 5] = [0, 2, 4, 8, 16];
/// Refused pages in a row, over all lookups of a scan, after which the catalog counts as throttled.
const REFUSED_IN_ROW: usize = 12;

/// How the catalog has been answering one scan (shared by its threads).
#[derive(Default)]
struct Gate {
    /// stop asking: `REFUSED_IN_ROW` refused pages in a row
    stop: AtomicBool,
    in_row: AtomicUsize,
    /// for the log: refused pages, and lookups that got through on a later try
    refused: AtomicUsize,
    rescued: AtomicUsize,
    /// lookups that failed on the connection, twice
    lost: AtomicUsize,
    /// unit tests: no pauses
    #[cfg(test)]
    quick: bool,
}

impl Gate {
    fn stopped(&self) -> bool {
        self.stop.load(AtOrd::SeqCst)
    }

    /// Wait, but not past a stop.
    fn nap(&self, secs: u64) {
        #[cfg(test)]
        if self.quick {
            return;
        }
        let until = std::time::Instant::now() + Duration::from_secs(secs);
        while !self.stopped() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// The catalog's HTTP clients: `kept` reuses connections (a scan of ~130 pages took 13 s), `fresh`
/// opens a new one for every request (37 s, every TLS handshake again), used once the catalog
/// has refused a page (see `get`).
struct Http {
    kept: reqwest::blocking::Client,
    fresh: reqwest::blocking::Client,
}

impl Http {
    fn new() -> Result<Http, String> {
        Ok(Http { kept: drivers::http()?, fresh: drivers::http_unpooled()? })
    }
}

/// GET with retries. The catalog answers bursts with a normal-looking "Too many search requests"
/// page (`complete` says whether a page is a real answer), and not from all of its servers at
/// once: on the 13900KS (2026-12-17), new connections got that page for about half of the same
/// searches, and a scan that stopped refused (each page tried twice on its kept-open connection)
/// asked everything again 4 s later on new connections without a single refusal. So once a page
/// was refused, requests go out on new connections (`Http::fresh`), a refused page is asked again
/// with growing pauses, and the scan stops only after `REFUSED_IN_ROW` refusals in a row (the next
/// scan fetches only what is missing, the rest comes from the cache). A network error is tried
/// twice, as before: an offline PC shouldn't wait for every lookup.
fn get(http: &Http, url: &str, complete: fn(&str) -> bool, gate: &Gate) -> Result<String, String> {
    get_with(|fresh| get_once(if fresh { &http.fresh } else { &http.kept }, url), complete, gate)
}

/// `fetch(fresh)`: one request, on a new connection when `fresh`.
fn get_with(fetch: impl Fn(bool) -> Result<String, String>, complete: fn(&str) -> bool, gate: &Gate) -> Result<String, String> {
    let mut last = String::new();
    for (k, wait) in TRIES.iter().enumerate() {
        gate.nap(*wait);
        if gate.stopped() {
            return Err(THROTTLED.into());
        }
        match fetch(gate.refused.load(AtOrd::SeqCst) > 0) {
            Ok(h) if complete(&h) => {
                gate.in_row.store(0, AtOrd::SeqCst);
                if k > 0 && last == THROTTLED {
                    gate.rescued.fetch_add(1, AtOrd::SeqCst);
                }
                return Ok(h);
            }
            Ok(_) => {
                last = THROTTLED.into();
                gate.refused.fetch_add(1, AtOrd::SeqCst);
                if gate.in_row.fetch_add(1, AtOrd::SeqCst) + 1 >= REFUSED_IN_ROW {
                    gate.stop.store(true, AtOrd::SeqCst);
                    break;
                }
            }
            Err(e) => {
                last = e;
                if k >= 1 {
                    gate.lost.fetch_add(1, AtOrd::SeqCst);
                    break;
                }
            }
        }
    }
    Err(last)
}

fn search_complete(h: &str) -> bool {
    !h.contains("searchThrottled") && h.contains("ctl00_catalogBody_searchString")
}

/// "Your search resulted in over 1000 matching updates. Only the first 1000 are returned." And
/// they are not the newest 1000: searching an Intel Wi-Fi card's board-specific ID shows 24.40.0.4
/// of 2026-04 as the newest while 24.90.0.3 of 2026-10 lists that ID (checked 2026-12-16).
fn truncated(h: &str) -> bool {
    h.contains("id=\"ctl00_catalogBody_moreResults\"")
}

/// One search, from the cache while it is fresh: the rows and whether the catalog cut them off.
fn search(client: &Http, q: &str, gate: &Gate) -> Result<(Vec<Row>, bool), String> {
    let cached = cache().lock().unwrap_or_else(|e| e.into_inner()).searches.get(q).filter(|(t, ..)| fresh(*t, SEARCH_TTL)).map(|(_, r, c)| (r.clone(), *c));
    if let Some(x) = cached {
        return Ok(x);
    }
    let html = get(client, &format!("{SEARCH}{}", drivers::url_encode(q)), search_complete, gate)?;
    let (rows, cut) = (parse_rows(&html), truncated(&html));
    cache().lock().unwrap_or_else(|e| e.into_inner()).searches.insert(q.to_string(), (now_secs(), rows.clone(), cut));
    Ok((rows, cut))
}

fn detail_complete(h: &str) -> bool {
    h.contains("id=\"archDiv\"") || withdrawn(h)
}

/// "The update requested could not be found. It may no longer be available through the Microsoft
/// Update Catalog." The search still lists some withdrawn updates (ASUS's ATK4002 packages of 2021):
/// a real answer, not a failed lookup, or every scan of such a PC says "try again in a few minutes".
fn withdrawn(h: &str) -> bool {
    h.contains("id=\"ctl00_catalogBody_thanksNoUpdate\"")
}

/// Run `f(0..n)` on a few threads.
fn parallel(n: usize, f: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..THREADS.min(n.max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, AtOrd::SeqCst);
                if i >= n {
                    break;
                }
                f(i);
            });
        }
    });
}

/// Catalog answers: the rescan after every install, a scan resumed after throttling and the
/// next start of the app ask the catalog only for what they don't have yet, which keeps us under
/// the catalog's request limit (a PC with ~50 devices needs ~100 requests for a full scan, and the
/// catalog starts refusing after somewhat fewer within a few minutes). Kept on disk in
/// `util::private_dir()`: the elevated app (which installs) only reads its own admin-only copy.
/// Times are seconds since 1970; an entry is used only while `fresh`.
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    /// the app version that wrote it: another version may parse pages differently
    #[serde(default)]
    app: String,
    /// query -> (when, rows, cut off at 1000 matches)
    searches: HashMap<String, (u64, Vec<Row>, bool)>,
    /// GUID -> (last used, detail page): a package's detail page never changes
    details: HashMap<String, (u64, Detail)>,
    /// package GUID -> (last used, only names devices, see `names_only`)
    peeks: HashMap<String, (u64, bool)>,
}

const SEARCH_TTL: Duration = Duration::from_secs(6 * 3600);
/// detail pages and peeks nobody looked at for this long are dropped from the file
const KEEP_UNUSED: Duration = Duration::from_secs(30 * 86400);
const CACHE_FILE: &str = "catalog-cache.json";

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Written at most `ttl` ago (and not in the future: a clock set back makes everything stale).
fn fresh(t: u64, ttl: Duration) -> bool {
    let now = now_secs();
    t <= now && now - t < ttl.as_secs()
}

fn cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None; // tests never read or write the real data folder
    }
    util::private_dir().map(|d| d.join(CACHE_FILE))
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(load_cache().unwrap_or_default()))
}

fn load_cache() -> Option<Cache> {
    let text = fs::read_to_string(cache_path()?).ok()?;
    let mut c: Cache = serde_json::from_str(&text).ok()?;
    if c.app != env!("CARGO_PKG_VERSION") {
        return None;
    }
    c.searches.retain(|_, (t, ..)| fresh(*t, SEARCH_TTL));
    Some(c)
}

/// Write the cache (to a new file, then replace the old one), without what has gone stale.
fn save_cache() {
    let Some(path) = cache_path() else { return };
    let text = {
        let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
        c.app = env!("CARGO_PKG_VERSION").to_string();
        c.searches.retain(|_, (t, ..)| fresh(*t, SEARCH_TTL));
        c.details.retain(|_, (t, _)| fresh(*t, KEEP_UNUSED));
        c.peeks.retain(|_, (t, _)| fresh(*t, KEEP_UNUSED));
        match serde_json::to_string(&*c) {
            Ok(s) => s,
            Err(_) => return,
        }
    };
    let _ = util::write_atomic(&path, text);
}

fn current_text(c: Option<&Current>) -> String {
    match c {
        None => tr!("没有驱动"),
        Some(c) if c.inbox() => tr!("Windows 通用驱动 · {v}", v = c.version),
        Some(c) if c.date.is_empty() => tr!("{provider} · {v}", provider = c.provider, v = c.version),
        Some(c) => tr!("{provider} · {v}（{date}）", provider = c.provider, v = c.version, date = c.date),
    }
}

/// A Windows Update driver offer, as the catalog scan compares packages with it.
#[derive(Clone, Debug, Default)]
pub struct WuOffer {
    pub id: String,
    pub title: String,
    /// the hardware ID it is offered for, lower case
    pub hwid: String,
    /// older than the driver the device runs (not ticked, not installed)
    pub older: bool,
    /// Windows Update's driver class ("Net", "Extension", "OtherHardware" …)
    pub class: String,
}

impl WuOffer {
    /// An extension or software component: goes beside the device's driver, never in its place.
    fn adds(&self) -> bool {
        matches!(self.class.to_lowercase().as_str(), "extension" | "softwarecomponent") || adds_to_a_driver(&self.title)
    }
}

/// Look up every device in the catalog. `wu` = Windows Update's driver offers, which are not
/// listed twice. What the catalog answered is kept (`Cache`), also when it stopped
/// answering part-way.
pub fn scan(wu: &[WuOffer], rep: &Reporter) -> CatalogScan {
    let out = scan_all(wu, rep);
    save_cache();
    out
}

fn scan_all(wu: &[WuOffer], rep: &Reporter) -> CatalogScan {
    let mut out = CatalogScan::default();
    let os = os();
    let devs = match devices() {
        Ok(d) => d,
        Err(e) => {
            log(&format!("  catalog: no device list: {e}"));
            out.error = tr!("读不到这台电脑的设备列表（Windows 的硬件查询没有回应），这次没能查微软官方驱动目录。重启电脑后再扫描一次");
            return out;
        }
    };
    out.devices = devs.len();
    let client = match Http::new() {
        Ok(c) => c,
        Err(e) => {
            out.error = e;
            return out;
        }
    };
    let mut qs: Vec<String> = Vec::new();
    for d in &devs {
        for q in queries(d) {
            if !qs.contains(&q) {
                qs.push(q);
            }
        }
    }
    // every search, the narrowed ones once they are known, then every device
    let total = AtomicUsize::new(qs.len() + devs.len());
    let done = AtomicUsize::new(0);
    let tick = || {
        let k = done.fetch_add(1, AtOrd::SeqCst) + 1;
        let total = total.load(AtOrd::SeqCst);
        rep.progress("catalog", "search", &tr!("正在微软官方驱动目录里按硬件 ID 查找（{k}/{total}）…", k, total), Some(k as f64 * 100.0 / total.max(1) as f64));
    };
    let found: Mutex<HashMap<String, Vec<Row>>> = Mutex::new(HashMap::new());
    let cutoff: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let gate = Gate::default();
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    parallel(qs.len(), |i| {
        let q = &qs[i];
        match search(&client, q, &gate) {
            Ok((rows, cut)) => {
                if cut {
                    cutoff.lock().unwrap_or_else(|e| e.into_inner()).insert(q.clone());
                }
                found.lock().unwrap_or_else(|e| e.into_inner()).insert(q.clone(), rows);
            }
            Err(e) => errors.lock().unwrap_or_else(|e| e.into_inner()).push(e),
        }
        tick();
    });
    // A search cut off at 1000 matches may miss the newest packages: the same search again for
    // packages published for this Windows version, and only if that finds nothing, for the one
    // before (fewer searches: the catalog throttles bursts). Their rows count as found by the
    // original search (a board-specific search stays board-specific).
    let cutoff = cutoff.into_inner().unwrap_or_default();
    let terms = narrow_terms(&os);
    let run = |pairs: &[(String, String)]| -> Vec<(usize, Vec<Row>, bool)> {
        total.fetch_add(pairs.len(), AtOrd::SeqCst);
        let res: Mutex<Vec<(usize, Vec<Row>, bool)>> = Mutex::new(Vec::new());
        parallel(pairs.len(), |i| {
            match search(&client, &pairs[i].1, &gate) {
                Ok((rows, cut)) => res.lock().unwrap_or_else(|e| e.into_inner()).push((i, rows, cut)),
                Err(e) => errors.lock().unwrap_or_else(|e| e.into_inner()).push(e),
            }
            tick();
        });
        let mut res = res.into_inner().unwrap_or_default();
        res.sort_by_key(|x| x.0);
        res
    };
    let mut narrow: Vec<(String, String)> = qs.iter().filter(|q| cutoff.contains(*q)).filter_map(|q| terms.first().map(|t| (q.clone(), format!("{q} {t}")))).collect();
    let first = run(&narrow);
    let again: Vec<(String, String)> = first.iter().filter(|(_, rows, _)| rows.is_empty()).filter_map(|(i, ..)| terms.get(1).map(|t| (narrow[*i].0.clone(), format!("{} {t}", narrow[*i].0)))).collect();
    let second = run(&again);
    let still_cut = first.iter().chain(&second).filter(|x| x.2).count();
    let mut found = found.into_inner().unwrap_or_default();
    let n_first = narrow.len();
    narrow.extend(again);
    for (i, rows, _) in first.into_iter().chain(second.into_iter().map(|(i, r, c)| (i + n_first, r, c))) {
        let v = found.entry(narrow[i].0.clone()).or_default();
        for r in rows {
            if !v.iter().any(|x| x.guid == r.guid) {
                v.push(r);
            }
        }
    }
    let errors = errors.into_inner().unwrap_or_default();
    out.failed = errors.len();
    out.throttled = gate.stopped();
    out.offline = gate.lost.load(AtOrd::SeqCst) > 0;
    if !qs.is_empty() && found.is_empty() {
        // throttled: `failed` makes the window say "try again in a few minutes"
        if !gate.stopped() {
            out.error = tr!("连不上微软更新目录：{e}", e = errors.first().cloned().unwrap_or_default());
            return out;
        }
        // the drivers already on this PC need no network
        add_store_switches(&devs, &mut out, &|g: &str, ids: &[String], p: &str, v: &str| wu_has(wu, g, ids, p, v), &mut |i| store_drivers(&devs[i].instance, &devs[i].ids));
        return out;
    }
    let details: Mutex<HashMap<String, Option<Detail>>> = Mutex::new(HashMap::new());
    let failed_details = AtomicUsize::new(0);
    let detail = |guid: &str| -> Option<Detail> {
        if let Some(d) = details.lock().unwrap_or_else(|e| e.into_inner()).get(guid) {
            return d.clone();
        }
        if let Some((t, d)) = cache().lock().unwrap_or_else(|e| e.into_inner()).details.get_mut(guid) {
            *t = now_secs();
            return Some(d.clone()).filter(|d| !d.hwids.is_empty());
        }
        let page = get(&client, &format!("{DETAIL}{guid}"), detail_complete, &gate);
        if page.is_err() {
            failed_details.fetch_add(1, AtOrd::SeqCst);
        }
        // a withdrawn update parses to nothing and is remembered that way, like any other page
        let parsed = page.ok().map(|h| parse_detail(&h));
        if let Some(x) = &parsed {
            cache().lock().unwrap_or_else(|e| e.into_inner()).details.insert(guid.to_string(), (now_secs(), x.clone()));
        }
        let d = parsed.filter(|d| !d.hwids.is_empty());
        details.lock().unwrap_or_else(|e| e.into_inner()).insert(guid.to_string(), d.clone());
        d
    };
    let picks: Mutex<Vec<(usize, Pick)>> = Mutex::new(Vec::new());
    let lags: Mutex<Vec<(usize, CatLag)>> = Mutex::new(Vec::new());
    parallel(devs.len(), |i| {
        let d = &devs[i];
        let qs = queries(d);
        let rows: Vec<Row> = qs.iter().flat_map(|q| found.get(q).cloned().unwrap_or_default()).collect();
        // packages the board-specific search found (not the second query of an ACPI device)
        let mut board = HashMap::new();
        for q in qs.iter().filter(|q| q.contains("SUBSYS_")) {
            if let Some(k) = d.ids.iter().position(|id| id.eq_ignore_ascii_case(q)) {
                for r in found.get(q).into_iter().flatten() {
                    board.entry(r.guid.clone()).or_insert(k);
                }
            }
        }
        let (pick, lag) = choose(d, &rows, &board, &detail, &os);
        if let Some(p) = pick {
            picks.lock().unwrap_or_else(|e| e.into_inner()).push((i, p));
        }
        if let Some(l) = lag {
            lags.lock().unwrap_or_else(|e| e.into_inner()).push((i, l));
        }
        tick();
    });
    let mut lags = lags.into_inner().unwrap_or_default();
    lags.sort_by_key(|(i, _)| *i);
    out.lagging = lags.into_iter().filter(|(i, l)| !wu_covers(wu, &devs[*i].ids, &l.version)).map(|(_, l)| l).collect();
    match firmware_offer(&client, &gate, &detail, &os) {
        Ok(f) => out.firmware = f,
        Err(e) => {
            log(&format!("  BIOS: the catalog search failed: {e}"));
            out.failed += 1;
        }
    }
    out.failed += failed_details.load(AtOrd::SeqCst);
    out.throttled = gate.stopped();
    out.offline = gate.lost.load(AtOrd::SeqCst) > 0;
    let mut picks = picks.into_inner().unwrap_or_default();
    picks.sort_by_key(|(i, _)| *i);
    // the drivers already on this PC, as Windows ranks them, per device (read once, ~40 ms each)
    let mut stores: HashMap<usize, Option<Vec<StoreDrv>>> = HashMap::new();
    let mut store_of = |i: usize| stores.entry(i).or_insert_with(|| store_drivers(&devs[i].instance, &devs[i].ids)).clone();
    // already in Windows Update's list (same update, or the same version under another ID)
    let in_wu = |guid: &str, ids: &[String], provider: &str, version: &str| wu_has(wu, guid, ids, provider, version);
    for (i, p) in picks {
        let d = &devs[i];
        if in_wu(&p.row.guid, &d.ids, &p.det.provider, &p.det.version) || wu_covers(wu, &d.ids, &p.det.version) {
            continue;
        }
        // Windows picks among the drivers on this PC and the new one: a better one already here
        // keeps the package from ever being installed (pnputil answers "no better matching driver").
        // Never for a device without a driver: it has nothing to switch to either.
        if p.kind != "missing" {
            if let Some(b) = store_of(i).as_deref().and_then(|st| outranked(st, &p.det.provider, &p.det.version, &p.det.date)) {
                log(&format!("  skipped {} {} {} [{}] ({}) for {}: Windows ranks {} {} {} [{}] on this PC above it", p.det.provider, p.det.model, p.det.version, p.det.date, p.row.guid, d.name, b.inf, b.provider, b.version, b.date));
                continue;
            }
        }
        let dev = CatDevice { instance: d.instance.clone(), name: d.name.clone(), current: current_text(d.cur.as_ref().filter(|_| d.problem != 28)) };
        if let Some(x) = out.drivers.iter_mut().find(|x| x.guid == p.row.guid) {
            // by instance: two of the same adapter are both checked after the install
            if !x.devices.iter().any(|y| y.instance == dev.instance) {
                x.devices.push(dev);
            }
            if p.kind == "missing" || (p.kind == "generic" && x.kind == "newer") {
                x.kind = p.kind;
            }
            continue;
        }
        let category = drivers::category(&d.class, &d.name).map(drivers::group_name).unwrap_or_else(|| tr!("其他设备"));
        out.drivers.push(CatalogDriver {
            guid: p.row.guid.clone(),
            title: p.row.title.clone(),
            provider: p.det.provider.clone(),
            // "AMD PCI,AMD SMBUS,AMD PSP" -> "AMD PCI, AMD SMBUS, AMD PSP"
            model: if p.det.model.is_empty() { p.row.title.clone() } else { p.det.model.split(',').map(str::trim).collect::<Vec<_>>().join(", ") },
            version: p.det.version.clone(),
            date: p.det.date.clone(),
            size: p.row.size,
            size_text: fmt_size(p.row.size),
            category,
            kind: p.kind,
            devices: vec![dev],
            hwid: p.hwid.clone(),
            instead: String::new(),
            instead_date: String::new(),
            optional: crate::system::drive_extra(&p.hwid),
        });
    }
    add_store_switches(&devs, &mut out, &in_wu, &mut store_of);
    // a package that only names devices changes nothing for a device that already has a driver
    let peek: Vec<usize> = (0..out.drivers.len()).filter(|&i| !matches!(out.drivers[i].kind, "missing" | "store") && out.drivers[i].size <= PEEK_MAX).collect();
    if !peek.is_empty() {
        rep.progress("catalog", "search", &tr!("正在检查找到的驱动包里有什么…"), None);
        let seen: Mutex<HashMap<String, Peek>> = Mutex::new(HashMap::new());
        parallel(peek.len(), |k| {
            let guid = &out.drivers[peek[k]].guid;
            let p = peek_package(&client.kept, guid, gate.refused.load(AtOrd::SeqCst) > 0);
            seen.lock().unwrap_or_else(|e| e.into_inner()).insert(guid.clone(), p);
        });
        settle_peeks(&mut out, &seen.into_inner().unwrap_or_default());
    }
    let rank = |k: &str| match k {
        "missing" => 0,
        "generic" => 1,
        _ => 2,
    };
    out.drivers.sort_by_key(|x| rank(x.kind));
    log(&tr!("微软驱动目录：查了 {n} 个设备（{q} 次搜索），找到 {found} 个可安装的驱动", n = devs.len(), q = qs.len() + narrow.len(), found = out.drivers.len()));
    if !cutoff.is_empty() {
        log(&format!("  {} searches cut off at 1000 matches, searched again with {:?} ({} still cut off)", cutoff.len(), terms, still_cut));
    }
    let refused = gate.refused.load(AtOrd::SeqCst);
    if refused > 0 {
        log(&format!("  the catalog refused {refused} pages (too many requests); {} lookups got through on a later try", gate.rescued.load(AtOrd::SeqCst)));
    }
    if out.failed > 0 {
        log(&format!("  {} catalog lookups failed after retries{}: {:?}", out.failed, if out.throttled { " (throttled, stopped)" } else { "" }, errors.first()));
    }
    for x in &out.drivers {
        log(&format!("  {} {} {} {} [{}] {} -> {}", x.kind, x.provider, x.model, x.version, x.date, x.guid, x.devices.iter().map(|d| format!("{} ({})", d.name, d.current)).collect::<Vec<_>>().join("; ")));
    }
    for l in &out.lagging {
        log(&format!("  newer for other makers only: {} {} [{}] -> {} ({})", l.provider, l.version, l.date, l.name, l.current));
    }
    out
}

// ------------------------------------------------------------------ the BIOS

/// How many of the newest catalog packages for the system firmware get a detail page: enough to
/// find the one this PC runs among the last few releases.
const FW_LOOKS: usize = 6;
/// A firmware package's driver date is often some days after the date inside the BIOS itself.
const FW_DATE_SLACK: i64 = 14;

/// One BIOS package: version, driver date (YYYY-MM-DD), model text; newest first in a list.
struct FwPkg<'a> {
    version: &'a str,
    date: &'a str,
    model: &'a str,
}

/// What of the SMBIOS BIOS version a package's model text repeats: the whole version ("1.17.0")
/// and its last part when that is 2+ characters with a digit. MSI's laptop packages name the BIOS
/// as "MS-15M4 SBIOS Ver.10C", the code after the dot of MSI's BIOS version.
fn bios_tokens(v: &str) -> Vec<String> {
    let v = v.trim().to_ascii_lowercase();
    let mut t = Vec::new();
    if v.len() >= 3 {
        t.push(v.clone());
    }
    if let Some(last) = v.split(|c: char| !c.is_ascii_alphanumeric()).filter(|x| !x.is_empty()).last() {
        if last.len() >= 2 && last.chars().any(|c| c.is_ascii_digit()) && !t.iter().any(|x| x == last) {
            t.push(last.to_string());
        }
    }
    t
}

/// `w` (lower case) appears in `hay` as a word of its own: no letter or digit right before or after.
fn has_word(hay: &str, w: &str) -> bool {
    let h = hay.to_ascii_lowercase();
    let mut start = 0;
    while let Some(p) = h[start..].find(w) {
        let a = start + p;
        let b = a + w.len();
        let before = h[..a].chars().last().is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = h[b..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
        if before && after {
            return true;
        }
        start = a + w.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Is the newest package newer than this PC's BIOS? Exact when Windows installed the BIOS package
/// (the firmware device's driver version) or a package names this BIOS version; otherwise by date.
fn firmware_state(pkgs: &[FwPkg], cur: Option<&Current>, bios_version: &str, bios_date: &str) -> (&'static str, String) {
    let Some(newest) = pkgs.first() else { return ("current", String::new()) };
    // The firmware device's driver is the last capsule Windows installed; a BIOS flashed by hand
    // later (EZ Flash, M-Flash) leaves it behind: the 13900KS's is ASUS's capsule 10.1.2.1720 of
    // 2022-08-12 under BIOS 4505 of 2025-11-29. So it decides only when it isn't older than the
    // running BIOS (two weeks' slack; a capsule's INF is dated around the BIOS's release).
    let stale = |c: &Current| match (crate::bios::bios_date(&c.date), crate::bios::bios_date(bios_date)) {
        (Some(d), Some(b)) => (b - d).num_days() > FW_DATE_SLACK,
        _ => false,
    };
    if let Some(c) = cur.filter(|c| !c.inbox() && !c.version.is_empty() && !stale(c)) {
        let newer = ver_cmp(newest.version, &c.version) == Ordering::Greater;
        return (if newer { "newer" } else { "current" }, tr!("Windows 记录这台电脑装的是 {v} 版 BIOS 固件包", v = c.version));
    }
    let toks = bios_tokens(bios_version);
    if let Some(i) = pkgs.iter().position(|p| toks.iter().any(|t| has_word(p.model, t))) {
        return if i == 0 {
            ("current", tr!("这台电脑的 BIOS {v} 就是目录里最新的", v = bios_version.trim()))
        } else {
            ("newer", tr!("这台电脑的 BIOS {v} 是目录里的 {pkg} 版，之后还有 {n} 个新版", v = bios_version.trim(), pkg = pkgs[i].version, n = i))
        };
    }
    match (crate::bios::bios_date(newest.date), crate::bios::bios_date(bios_date)) {
        (Some(p), Some(b)) if (p - b).num_days() > FW_DATE_SLACK => ("likely", tr!("按日期判断：目录里最新的固件包比这台电脑的 BIOS 晚 {n} 天", n = (p - b).num_days())),
        (Some(_), Some(_)) => ("current", tr!("按日期判断：目录里没有比这台电脑的 BIOS 明显更新的固件包")),
        _ => ("likely", tr!("没法和这台电脑的 BIOS 对照，请比较日期")),
    }
}

/// The system firmware packages the catalog has for this PC's ESRT GUID, newest first. Searched by
/// the bare GUID: a search for "UEFI\RES_{GUID}" finds nothing even for a package whose detail page
/// lists exactly that ID (MSI laptop firmware {1822d7f8-…}: nine packages by GUID, 2026-12-17).
/// Desktop boards are usually not there at all (MSI B850M POWER: no result for its GUID). An error
/// when the search failed: whether there is one is then not known.
fn firmware_offer(client: &Http, gate: &Gate, detail: &dyn Fn(&str) -> Option<Detail>, os: &Os) -> Result<Option<FirmwareOffer>, String> {
    let Some(e) = crate::bios::esrt_system() else { return Ok(None) };
    if !e.names_firmware() {
        log(&format!("  BIOS: the firmware's ESRT GUID {{{}}} names no firmware, not searched", e.guid));
        return Ok(None);
    }
    let (rows, _) = search(client, &e.guid, gate)?;
    let id = format!("uefi\\res_{{{}}}", e.guid);
    let with_rev = format!("{id}&");
    let looked: Vec<Row> = rows.into_iter().filter(|r| r.class.to_lowercase().contains("firmware") && product_fits(&r.products, os)).take(FW_LOOKS).collect();
    let mut pkgs: Vec<(Row, Detail)> = looked
        .into_iter()
        .filter_map(|r| detail(&r.guid).filter(|d| d.hwids.iter().any(|h| *h == id || h.starts_with(&with_rev))).map(|d| (r, d)))
        .collect();
    if pkgs.is_empty() {
        log(&format!("  BIOS: no firmware for {{{}}} in the catalog", e.guid));
        return Ok(None);
    }
    pkgs.sort_by(|a, b| b.1.date.cmp(&a.1.date).then_with(|| ver_cmp(&b.1.version, &a.1.version)));
    let (bios_version, bios_date) = crate::hw::bios_id(&crate::hw::smbios());
    let cur = current_driver(&format!("UEFI\\RES_{{{}}}\\0", e.guid.to_ascii_uppercase()));
    let list: Vec<FwPkg> = pkgs.iter().map(|(r, d)| FwPkg { version: &d.version, date: &d.date, model: if d.model.is_empty() { &r.title } else { &d.model } }).collect();
    let (state, why) = firmware_state(&list, cur.as_ref(), &bios_version, &bios_date);
    let (r, d) = &pkgs[0];
    log(&format!("  BIOS: {} {} {} [{}] {} for {{{}}} (this PC: {bios_version} {bios_date}, {} versions looked at): {state}", d.provider, d.model, d.version, d.date, r.guid, e.guid, pkgs.len()));
    Ok(Some(FirmwareOffer {
        guid: r.guid.clone(),
        title: r.title.clone(),
        provider: d.provider.clone(),
        model: d.model.clone(),
        version: d.version.clone(),
        date: d.date.clone(),
        size_text: fmt_size(r.size),
        state,
        why,
        versions: pkgs.len(),
    }))
}

// ------------------------------------------------------------------ drivers already on this PC

/// A driver package already on this PC (the driver store or Windows' own INF folder) that fits a
/// device, as Windows itself ranks it. Windows installs the best of these and of any package added
/// now: the lowest rank (signature, the INF's feature score, how specific the matching ID is),
/// then the newest date, then the highest version (`win_cmp`). An installer may still have put a
/// worse one on the device (AMD Software 26.12.1 put its own HDMI audio driver 10.0.1.41 of
/// 2025-05-26 on the 8700G's two HDMI audio devices over the store's 10.0.1.42 of 2026-10-05).
#[derive(Clone, Debug, PartialEq)]
struct StoreDrv {
    /// "oem16.inf" (a package in the driver store) or "hdaudio.inf" (Windows' own), lower case
    inf: String,
    /// the driver's name for the device ("AMD High Definition Audio Device")
    desc: String,
    provider: String,
    version: String,
    /// YYYY-MM-DD
    date: String,
    /// Windows' driver rank, 0xSSGGTHHH: lower is better
    rank: u32,
    /// position in the device's ID list of the most specific ID the package lists (usize::MAX: none)
    pos: usize,
}

impl StoreDrv {
    fn inbox(&self) -> bool {
        !self.inf.starts_with("oem")
    }
}

/// Windows' choice between two drivers for a device: `Less` = it picks `a`.
fn win_cmp(a: &StoreDrv, b: &StoreDrv) -> Ordering {
    a.rank.cmp(&b.rank).then_with(|| b.date.cmp(&a.date)).then_with(|| ver_cmp(&b.version, &a.version))
}

/// FILETIME (100 ns since 1601, UTC) -> "YYYY-MM-DD"; empty for 0.
fn ft_date(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    // days since 1970-01-01, then Howard Hinnant's civil_from_days
    let z = (ft / 864_000_000_000) as i64 - 134_774 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The drivers on this PC that fit a device, as Windows ranks them (SetupDiBuildDriverInfoList
/// reads the driver store's index and changes nothing; it needs no admin rights). `ids` = the
/// device's IDs (lower case) for `StoreDrv::pos`. None when Windows can't say.
fn store_drivers(instance: &str, ids: &[String]) -> Option<Vec<StoreDrv>> {
    use std::mem::{offset_of, size_of};
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    let wstr = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
    unsafe {
        let set = di::SetupDiCreateDeviceInfoList(None, None).ok()?;
        let mut dev = di::SP_DEVINFO_DATA { cbSize: size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
        let mut out = None;
        if di::SetupDiOpenDeviceInfoW(set, &HSTRING::from(instance), None, 0, Some(&mut dev)).is_ok()
            && di::SetupDiBuildDriverInfoList(set, Some(&mut dev), di::SPDIT_COMPATDRIVER).is_ok()
        {
            let mut v = Vec::new();
            for i in 0.. {
                let mut d = di::SP_DRVINFO_DATA_V2_W { cbSize: size_of::<di::SP_DRVINFO_DATA_V2_W>() as u32, ..Default::default() };
                if di::SetupDiEnumDriverInfoW(set, Some(&dev), di::SPDIT_COMPATDRIVER, i, &mut d).is_err() {
                    break;
                }
                let mut p = di::SP_DRVINSTALL_PARAMS { cbSize: size_of::<di::SP_DRVINSTALL_PARAMS>() as u32, ..Default::default() };
                // a driver Windows marked bad is never picked
                if di::SetupDiGetDriverInstallParamsW(set, Some(&dev), &d, &mut p).is_err() || p.Flags.0 & di::DNF_BAD_DRIVER.0 != 0 {
                    continue;
                }
                let mut need = 0u32;
                let _ = di::SetupDiGetDriverInfoDetailW(set, Some(&dev), &d, None, 0, Some(&mut need));
                let len = (need as usize).max(size_of::<di::SP_DRVINFO_DETAIL_DATA_W>());
                let mut buf = vec![0u64; len.div_ceil(8)];
                let det = buf.as_mut_ptr() as *mut di::SP_DRVINFO_DETAIL_DATA_W;
                (*det).cbSize = size_of::<di::SP_DRVINFO_DETAIL_DATA_W>() as u32;
                if di::SetupDiGetDriverInfoDetailW(set, Some(&dev), &d, Some(det), len as u32, None).is_err() {
                    continue;
                }
                // the INF's hardware ID and compatible IDs for this model line, NUL-separated
                let start = offset_of!(di::SP_DRVINFO_DETAIL_DATA_W, HardwareID);
                let all = std::slice::from_raw_parts((buf.as_ptr() as *const u8).add(start) as *const u16, (len - start) / 2);
                let listed: Vec<String> = String::from_utf16_lossy(all).split('\0').filter(|s| !s.is_empty()).map(str::to_lowercase).collect();
                let inf = wstr(&(*det).InfFileName);
                let v4 = d.DriverVersion;
                v.push(StoreDrv {
                    inf: inf.rsplit('\\').next().unwrap_or(&inf).to_lowercase(),
                    desc: wstr(&d.Description),
                    provider: wstr(&d.ProviderName),
                    version: format!("{}.{}.{}.{}", v4 >> 48, (v4 >> 32) & 0xFFFF, (v4 >> 16) & 0xFFFF, v4 & 0xFFFF),
                    date: ft_date(((d.DriverDate.dwHighDateTime as u64) << 32) | d.DriverDate.dwLowDateTime as u64),
                    rank: p.Rank,
                    pos: ids.iter().position(|id| listed.contains(id)).unwrap_or(usize::MAX),
                });
            }
            out = Some(v);
        }
        let _ = di::SetupDiDestroyDriverInfoList(set, Some(&dev), di::SPDIT_COMPATDRIVER);
        let _ = di::SetupDiDestroyDeviceInfoList(set);
        out
    }
}

/// Already in Windows Update's list for a device (hardware or compatible IDs `ids`, lower case): the
/// same update, or the same version of the maker's driver under another ID. For this device: Intel
/// gives its Wi-Fi and Bluetooth drivers the same version, so Windows Update's Bluetooth 24.90.0.3
/// hid the catalog's Wi-Fi 24.90.0.3.
fn wu_has(wu: &[WuOffer], guid: &str, ids: &[String], provider: &str, version: &str) -> bool {
    let first_word = provider.split_whitespace().next().unwrap_or("").to_lowercase();
    wu.iter().any(|o| {
        o.id.eq_ignore_ascii_case(guid)
            || (!o.adds() && (o.hwid.is_empty() || ids.contains(&o.hwid)) && o.title.contains(version) && o.title.to_lowercase().contains(&first_word))
    })
}

/// Windows Update offers the device (hardware or compatible IDs `ids`, lower case) a driver at
/// least as new as the package's `version`. Both ticked, Windows Update's goes in first and Windows
/// then keeps it: on the BD790i (2026-12-18) Intel Bluetooth 24.90.0.3 came from Windows Update and
/// the catalog's 24.80.0.2 for the same card failed with "Windows didn't switch to this driver".
fn wu_covers(wu: &[WuOffer], ids: &[String], version: &str) -> bool {
    wu.iter().any(|o| {
        let v = version_in(&o.title);
        !o.older && !o.adds() && !o.hwid.is_empty() && ids.contains(&o.hwid) && !v.is_empty() && ver_cmp(&v, version) != Ordering::Less
    })
}

/// The driver on this PC that Windows would pick over a catalog package for a device, judged only
/// when the driver store holds that package already (same maker, version and date), so its rank is
/// Windows' own. A package that isn't on the PC has an unknown rank (its INF's feature score and
/// signature may differ from the same maker's older one) and is never dropped.
fn outranked<'a>(store: &'a [StoreDrv], provider: &str, version: &str, date: &str) -> Option<&'a StoreDrv> {
    let best = store.iter().min_by(|a, b| win_cmp(a, b))?;
    let maker = company(provider);
    let rank = store
        .iter()
        .filter(|s| ver_cmp(&s.version, version) == Ordering::Equal && s.date == date && (maker.is_empty() || company(&s.provider) == maker))
        .map(|s| s.rank)
        .min()?;
    let pkg = StoreDrv { inf: String::new(), desc: String::new(), provider: provider.into(), version: version.into(), date: date.into(), rank, pos: usize::MAX };
    (win_cmp(best, &pkg) == Ordering::Less).then_some(best)
}

/// A vendor driver on this PC that Windows ranks first for a device although the device runs
/// another, older one (`cur.inf`, which must be on the list too): worth switching to, nothing to
/// download.
fn switch_to<'a>(store: &'a [StoreDrv], cur: &Current) -> Option<&'a StoreDrv> {
    let best = store.iter().min_by(|a, b| win_cmp(a, b))?;
    let running = store.iter().find(|s| s.inf == cur.inf)?;
    let newer = ver_cmp(&best.version, &cur.version) == Ordering::Greater && (cur.date.is_empty() || best.date >= cur.date);
    // signature byte 00: signed as Windows trusts it (unsigned and unknown signers rank 0x80… / 0xFF…)
    let signed = best.rank >> 24 == 0;
    (!best.inbox() && signed && best.inf != running.inf && win_cmp(best, running) == Ordering::Less && newer).then_some(best)
}

/// The device class an INF in the driver store installs ("MEDIA", "Net"), from its Version section.
fn inf_class(inf: &str) -> Option<String> {
    use windows::core::{GUID, HSTRING};
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    let path = store_path(inf)?;
    let mut guid = GUID::zeroed();
    let mut name = [0u16; 64];
    unsafe { di::SetupDiGetINFClassW(&HSTRING::from(path), &mut guid, &mut name, None) }.ok()?;
    let n = String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]);
    (!n.is_empty()).then_some(n)
}

/// A better vendor driver already on this PC that a device doesn't run: an installer put an older
/// one on it (AMD Software's own HDMI audio driver, see `StoreDrv`). Windows would pick it again;
/// nothing to download. Graphics drivers stay with their maker's software; a candidate must be
/// signed as Windows trusts it (rank's signature byte 00, as every signed driver on the 13900KS
/// and the 8700G ranks) and of the device's own class (`inf_class`).
fn add_store_switches(devs: &[Dev], out: &mut CatalogScan, in_wu: &dyn Fn(&str, &[String], &str, &str) -> bool, store_of: &mut dyn FnMut(usize) -> Option<Vec<StoreDrv>>) {
    for (i, d) in devs.iter().enumerate() {
        let Some(c) = d.cur.as_ref().filter(|_| d.problem != 28) else { continue };
        if d.class.eq_ignore_ascii_case("display") || out.drivers.iter().any(|x| x.devices.iter().any(|y| y.instance == d.instance)) {
            continue;
        }
        let Some(store) = store_of(i) else { continue };
        let Some(b) = switch_to(&store, c) else { continue };
        if in_wu("", &d.ids, &b.provider, &b.version) {
            continue;
        }
        if !inf_class(&b.inf).is_some_and(|k| k.eq_ignore_ascii_case(&d.class)) {
            log(&format!("  {} {} {} for {}: not of the device's class {}, not offered", b.inf, b.provider, b.version, d.name, d.class));
            continue;
        }
        let guid = format!("store:{}", b.inf);
        let dev = CatDevice { instance: d.instance.clone(), name: d.name.clone(), current: current_text(Some(c)) };
        if let Some(x) = out.drivers.iter_mut().find(|x| x.guid == guid) {
            x.devices.push(dev);
            continue;
        }
        out.drivers.push(CatalogDriver {
            guid,
            title: b.desc.clone(),
            provider: b.provider.clone(),
            model: if b.desc.is_empty() { d.name.clone() } else { b.desc.clone() },
            version: b.version.clone(),
            date: b.date.clone(),
            size: 0,
            size_text: tr!("已在本机"),
            category: drivers::category(&d.class, &d.name).map(drivers::group_name).unwrap_or_else(|| tr!("其他设备")),
            kind: "store",
            devices: vec![dev],
            hwid: d.ids.get(b.pos).cloned().unwrap_or_default(),
            instead: String::new(),
            instead_date: String::new(),
            optional: false,
        });
    }
}

/// Where the driver store keeps a package ("oem16.inf" ->
/// C:\Windows\System32\DriverStore\FileRepository\atihdwt6.inf_amd64_…\atihdwt6.inf).
pub(crate) fn store_path(inf: &str) -> Option<String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    let n = inf.strip_prefix("oem")?.strip_suffix(".inf")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut need = 0u32;
    unsafe { di::SetupGetInfDriverStoreLocationW(&HSTRING::from(inf), None, PCWSTR::null(), &mut buf, Some(&mut need)) }.ok()?;
    let p = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]);
    (!p.is_empty() && Path::new(&p).is_file()).then_some(p)
}

// ------------------------------------------------------------------ install

pub(crate) fn oem_infs() -> HashSet<String> {
    fs::read_dir(PathBuf::from(util::windir()).join("INF"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .filter(|n| n.starts_with("oem") && n.ends_with(".inf"))
                .collect()
        })
        .unwrap_or_default()
}

fn inf_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            inf_files(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("inf")) {
            out.push(p);
        }
    }
}

/// INF text, UTF-16 or 8-bit.
fn read_inf(p: &Path) -> String {
    let b = fs::read(p).unwrap_or_default();
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let w: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    }
}

/// "DriverVer = 01/21/2026,3.1.0.1647" -> "3.1.0.1647"
fn inf_version(inf: &str) -> String {
    inf.lines()
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            k.trim().eq_ignore_ascii_case("driverver").then(|| v.split(';').next().unwrap_or("").split(',').nth(1).unwrap_or("").trim().to_string())
        })
        .unwrap_or_default()
}

/// The package's .cab download addresses (Microsoft servers only); empty when the catalog's answer
/// names none.
pub(crate) fn download_urls(client: &reqwest::blocking::Client, guid: &str) -> Result<Vec<String>, String> {
    let body = format!(
        "updateIDs={}",
        drivers::url_encode(&format!("[{{\"size\":0,\"languages\":\"\",\"uidInfo\":\"{0}\",\"updateID\":\"{0}\"}}]", guid))
    );
    let dl = client
        .post(DOWNLOAD)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .timeout(Duration::from_secs(60))
        .send()
        .and_then(|x| x.text())
        .map_err(|e| tr!("拿不到下载地址：{e}", e = drivers::web_error(e)))?;
    Ok(wufix::parse_download_urls(&dl).into_iter().filter(|u| wufix::is_microsoft_url(u) && u.to_lowercase().ends_with(".cab")).collect())
}

fn expand_cab(cab: &Path, out: &Path) -> Result<(), String> {
    let exp = format!("{}\\System32\\expand.exe", util::windir());
    match util::run(&exp, &[&cab.to_string_lossy(), "-F:*", &out.to_string_lossy()], Duration::from_secs(600)) {
        Ok(o) if o.ok() => Ok(()),
        Ok(o) => Err(o.stdout.trim().to_string()),
        Err(e) => Err(e),
    }
}

/// An INF line without its comment (`;` outside quotes).
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

/// True when an INF only gives devices a name: no files, no named service, no registry values,
/// nothing pulled in from other INFs. AMD's "AMD PCI, AMD SMBUS, AMD PSP …" package is one: it
/// changes nothing for a device that already has a driver. Anything this can't rule out counts
/// as a real driver.
fn names_only(inf: &str) -> bool {
    const REAL: &[&str] = &[
        "copyfiles", "copyinf", "delfiles", "renfiles", "addcomponent", "addsoftware", "addinterface", "addproperty", "delproperty",
        "delreg", "bitreg", "registerdlls", "unregisterdlls", "updateinis", "updateinifields", "ini2reg", "include", "needs",
        "addpowersetting", "addeventprovider", "addfilter", "profileitems", "delservice",
    ];
    let mut sections: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut cur = String::new();
    for raw in inf.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.split_once(']')).map(|(n, _)| n.trim().to_lowercase()) {
            sections.entry(name.clone()).or_default();
            cur = name;
            continue;
        }
        let (k, v) = line.split_once('=').map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).unwrap_or((line.to_lowercase(), String::new()));
        sections.entry(cur.clone()).or_default().push((k, v));
    }
    if !sections.contains_key("version") {
        return false;
    }
    for (name, lines) in &sections {
        if name.starts_with("strings") || name.starts_with("sourcedisksnames") || matches!(name.as_str(), "version" | "destinationdirs" | "manufacturer") {
            continue;
        }
        if name.starts_with("sourcedisksfiles") {
            if !lines.is_empty() {
                return false;
            }
            continue;
        }
        for (k, v) in lines {
            if REAL.contains(&k.as_str()) {
                return false;
            }
            if k == "addservice" && !v.split(',').next().unwrap_or("").trim().is_empty() {
                return false;
            }
            if k == "addreg" {
                for sec in v.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()) {
                    if !sections.get(&sec).is_some_and(|l| l.is_empty()) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Packages up to this size are opened during the scan to see whether they hold a driver at all.
/// AMD's "NULL Driver for Microsoft Pluton Security Processor" 1.0.0.0 only names the device in
/// 2.5 MB; under the old limit of 2 MB it was offered in place of Windows' own Pluton driver
/// (9950X on a COLORFUL iGame X870E ULTRA-S, 2026-12-24).
const PEEK_MAX: u64 = 4 * 1024 * 1024;

/// What a look into a small package showed.
#[derive(Clone, Debug, PartialEq)]
enum Peek {
    /// it only names devices: installing it changes nothing
    NamesOnly,
    /// it holds a driver, or nothing here says that it doesn't: offered as usual
    Driver,
    /// it didn't arrive (why): nobody knows what is in it
    Lost(String),
}

/// Take what the looks showed out of the scan. A package that didn't arrive isn't offered either:
/// AMD's "AMD SMBUS" 2.0.0.29 only names the device, and on a bad connection (7950X3D, 2026-12-23)
/// it stood in the list as an update and was even recommended. It counts as a lookup that failed,
/// so the window says that the result isn't complete and scans again by itself.
fn settle_peeks(out: &mut CatalogScan, seen: &HashMap<String, Peek>) {
    out.drivers.retain(|x| match seen.get(&x.guid) {
        Some(Peek::NamesOnly) => {
            log(&format!("  skipped {} {} {} ({}): names the devices only, no driver files, service or settings", x.provider, x.model, x.version, x.guid));
            false
        }
        Some(Peek::Lost(e)) => {
            log(&format!("  not offered this time: {} {} {} ({}), the package couldn't be downloaded to look into it: {e}", x.provider, x.model, x.version, x.guid));
            false
        }
        Some(Peek::Driver) | None => true,
    });
    let lost = seen.values().filter(|p| matches!(p, Peek::Lost(_))).count();
    out.failed += lost;
    out.offline |= lost > 0;
}

/// Two tries, like every other page the catalog scan asks for.
fn twice<T>(f: impl Fn() -> Result<T, String>) -> Result<T, String> {
    f().or_else(|_| {
        std::thread::sleep(Duration::from_secs(2));
        f()
    })
}

/// Download a small package (hash checked, nothing installed, deleted again) and look into it.
/// `refusing`: the catalog has been refusing pages, so an answer without addresses may be one more.
fn peek_package(client: &reqwest::blocking::Client, guid: &str, refusing: bool) -> Peek {
    let known = |names_only: bool| if names_only { Peek::NamesOnly } else { Peek::Driver };
    if let Some((t, v)) = cache().lock().unwrap_or_else(|e| e.into_inner()).peeks.get_mut(guid) {
        *t = now_secs();
        return known(*v);
    }
    if guid.len() != 36 || !guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Peek::Driver;
    }
    let urls = match twice(|| download_urls(client, guid)) {
        Ok(u) if u.is_empty() && refusing => return Peek::Lost(THROTTLED.into()),
        Ok(u) => u,
        Err(e) => return Peek::Lost(e),
    };
    let dir = sub_dir("downloads").join(format!("catalog_peek_{}", &guid[..8]));
    let _ = fs::remove_dir_all(&dir);
    if fs::create_dir_all(&dir).is_err() {
        return Peek::Driver;
    }
    // Err: didn't arrive. Ok(None): arrived, but can't be read here; the install will say why
    let res = (|| -> Result<Option<bool>, String> {
        let rep = Reporter::silent("catdrv");
        let mut infs = Vec::new();
        for (i, u) in urls.iter().enumerate() {
            let name = util::safe_name(u.rsplit('/').next().unwrap_or("driver.cab"));
            let Some(sha1) = wufix::sha1_in_name(&name) else { return Ok(None) };
            let cab = dir.join(&name);
            twice(|| {
                drivers::download_checked(u, &cab, guid, &rep, wufix::is_microsoft_url)?;
                // a proxy's or a hotspot's own page instead of the file
                if verify::sha1_file(&cab)? == sha1 { Ok(()) } else { Err("not the file its name says (SHA-1)".into()) }
            })?;
            let out = dir.join(i.to_string());
            if fs::create_dir_all(&out).is_err() || expand_cab(&cab, &out).is_err() {
                return Ok(None);
            }
            inf_files(&out, &mut infs);
        }
        Ok((!infs.is_empty()).then(|| infs.iter().all(|p| names_only(&read_inf(p)))))
    })();
    let _ = fs::remove_dir_all(&dir);
    match res {
        Ok(Some(v)) => {
            cache().lock().unwrap_or_else(|e| e.into_inner()).peeks.insert(guid.to_string(), (now_secs(), v));
            known(v)
        }
        Ok(None) => Peek::Driver,
        Err(e) => Peek::Lost(e),
    }
}

/// Download the package, check hash, Microsoft signature, Defender, and that its INF lists the
/// device's hardware ID and the catalog's version. Some((folder, unpacked files)); None = refused
/// or failed, with the reason in `r`. Changes nothing on the system.
fn prepare(d: &CatalogDriver, s: &Settings, rep: &Reporter, r: &mut ItemResult) -> Option<(PathBuf, PathBuf)> {
    let item = d.guid.clone();
    let fail = |r: &mut ItemResult, msg: String| {
        rep.send(&r.id, "error", &msg);
        r.message = msg;
    };
    if d.guid.len() != 36 || !d.guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        fail(r, tr!("内部错误"));
        return None;
    }
    // the elevated app installs what it checked from here: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        fail(r, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"));
        return None;
    }
    rep.send(&item, "search", &tr!("正在向微软更新目录要下载地址…"));
    let client = match drivers::http() {
        Ok(c) => c,
        Err(e) => {
            fail(r, e);
            return None;
        }
    };
    let urls = match drivers::patiently(&item, rep, || download_urls(&client, &d.guid)) {
        Ok(u) if u.is_empty() => {
            fail(r, tr!("微软更新目录没有给出下载地址"));
            return None;
        }
        Ok(u) => u,
        Err(e) => {
            fail(r, e);
            return None;
        }
    };
    r.checks.push(tr!("✔ 来自微软官方驱动目录：{title}", title = d.title));
    let dir = sub_dir("downloads").join(format!("catalog_drv_{}", &d.guid[..8]));
    let _ = fs::remove_dir_all(&dir);
    if let Err(e) = fs::create_dir_all(&dir) {
        fail(r, tr!("无法写入文件：{e}", e));
        return None;
    }
    let cleanup = |dir: &Path| {
        if s.delete_installers {
            let _ = fs::remove_dir_all(dir);
        }
    };
    let files = dir.join("files");
    // what the user approves when no antivirus could look at them: exactly these files
    let all_files = trust::files_value(&urls.iter().filter_map(|u| wufix::sha1_in_name(u.rsplit('/').next().unwrap_or_default())).collect::<Vec<_>>());
    for (i, u) in urls.iter().enumerate() {
        let name = util::safe_name(u.rsplit('/').next().unwrap_or("driver.cab"));
        let cab = dir.join(&name);
        rep.send(&item, "download", &tr!("正在从微软服务器下载 {name}…", name));
        if let Err(e) = drivers::download_checked(u, &cab, &item, rep, wufix::is_microsoft_url) {
            fail(r, e);
            cleanup(&dir);
            return None;
        }
        rep.send(&item, "verify", &tr!("正在检查 {name} 的哈希和微软签名…", name));
        match wufix::sha1_in_name(&name) {
            Some(e) => match verify::sha1_file(&cab) {
                Ok(h) if h == e => r.checks.push(tr!("✔ {name}：哈希和微软目录一致", name)),
                _ => {
                    fail(r, tr!("{name} 的哈希和微软目录不一致，已拒绝安装", name));
                    cleanup(&dir);
                    return None;
                }
            },
            None => {
                fail(r, tr!("{name} 的哈希和微软目录不一致，已拒绝安装", name));
                cleanup(&dir);
                return None;
            }
        }
        let sig = verify::authenticode(&cab);
        if sig.state != SigState::Valid || !CAB_SIGNERS.contains(&sig.signer.as_str()) {
            fail(r, tr!("{name} 的签名检查没通过（{signer} {detail}），已拒绝安装", name, signer = sig.signer, detail = sig.detail));
            cleanup(&dir);
            return None;
        }
        r.checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
        if s.defender_scan {
            rep.send(&item, "verify", &tr!("正在用 Microsoft Defender 扫描 {name}（大文件要一两分钟）…", name));
            match trust::scanned(&cab, &d.guid, &all_files) {
                Ok(line) => r.checks.push(line),
                Err(stopped) => {
                    stopped.put(r, &item, rep);
                    cleanup(&dir);
                    return None;
                }
            }
        }
        rep.send(&item, "verify", &tr!("正在解压驱动包…"));
        let out = files.join(i.to_string());
        let _ = fs::create_dir_all(&out);
        if let Err(e) = expand_cab(&cab, &out) {
            fail(r, tr!("解压驱动包失败：{e}", e));
            cleanup(&dir);
            return None;
        }
    }
    // the package must really be for this device and this version
    let mut infs = Vec::new();
    inf_files(&files, &mut infs);
    let fits = infs.iter().map(|p| read_inf(p)).find(|t| t.to_lowercase().contains(&d.hwid));
    match fits {
        Some(t) => {
            let v = inf_version(&t);
            if !v.is_empty() && ver_cmp(&v, &d.version) != Ordering::Equal {
                fail(r, tr!("驱动包里的版本（{found}）和目录写的（{expected}）不一样，已拒绝安装", found = v, expected = d.version));
                cleanup(&dir);
                return None;
            }
            r.checks.push(tr!("✔ 驱动包支持这台电脑的硬件 ID {hwid}", hwid = d.hwid.to_uppercase()));
        }
        None => {
            fail(r, tr!("驱动包里没有这台电脑的硬件 ID {hwid}，已拒绝安装", hwid = d.hwid.to_uppercase()));
            cleanup(&dir);
            return None;
        }
    }
    Some((dir, files))
}

/// A package for a whole family of chips names every one of them, 46 for Intel's host bridges: the first two
/// and how many (main.ts `shortModel`).
fn short_model(m: &str) -> String {
    let all: Vec<&str> = m.split(", ").collect();
    if all.len() > 4 { tr!("{list} 等 {n} 个", list = all[..2].join(&tr!("、")), n = all.len()) } else { m.to_string() }
}

/// Already done (every device runs this version, e.g. a second click before the rescan
/// finished): the result to show, without downloading or installing anything.
pub fn already_installed(d: &CatalogDriver) -> Option<ItemResult> {
    let all = !d.devices.is_empty()
        && d.devices.iter().all(|x| current_driver(&x.instance).is_some_and(|c| ver_cmp(&c.version, &d.version) == Ordering::Equal));
    all.then(|| ItemResult {
        id: d.guid.clone(),
        name: tr!("{model} 驱动 {version}", model = short_model(&d.model), version = d.version),
        ok: true,
        verified: true,
        reboot: false,
        message: tr!("已经装好了，设备已经在用这个版本"),
        checks: vec![],
        ..Default::default()
    })
}

/// A driver that only has to be installed: downloaded, checked and unpacked, or (kind "store")
/// already in this PC's driver store.
pub struct Ready {
    d: CatalogDriver,
    /// its result so far: the checks it passed
    r: ItemResult,
    /// the download's folder and the unpacked files in it; None for kind "store"
    got: Option<(PathBuf, PathBuf)>,
}

/// Download and check one catalog driver, for `install`. Changes nothing on the system.
/// Err = refused or failed, with the reason.
pub fn get_ready(d: &CatalogDriver, s: &Settings, rep: &Reporter) -> Result<Ready, ItemResult> {
    let mut r = ItemResult {
        id: d.guid.clone(),
        name: tr!("{model} 驱动 {version}", model = short_model(&d.model), version = d.version),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    };
    if d.kind == "store" {
        return Ok(Ready { d: d.clone(), r, got: None });
    }
    let Some(got) = prepare(d, s, rep, &mut r) else { return Err(r) };
    rep.send(&r.id, "ready", &drivers::ready_message());
    Ok(Ready { d: d.clone(), r, got: Some(got) })
}

/// Install what `get_ready` left.
pub fn install(ready: Ready, s: &Settings, rep: &Reporter) -> ItemResult {
    let Ready { d, mut r, got } = ready;
    let item = d.guid.clone();
    let fail = |r: &mut ItemResult, msg: String| {
        rep.send(&r.id, "error", &msg);
        r.message = msg;
    };
    // an Intel graphics package replaces ControlLib.dll, which the live monitor has open
    let _swap = d.hwid.starts_with(r"pci\ven_8086").then(crate::igcl::close_for_driver_swap);
    // a driver already in the driver store is installed from there: nothing to download or check
    let (dir, inf_arg) = if let Some((dir, files)) = got {
        (Some(dir), format!("{}\\*.inf", files.display()))
    } else {
        let inf = d.guid.trim_start_matches("store:");
        let Some(path) = store_path(inf) else {
            fail(&mut r, tr!("这个驱动包已经不在这台电脑上了，请重新扫描"));
            return r;
        };
        // still what the scan saw: Windows still ranks this package first for every device, with
        // the version and date shown, and the devices still run an older one
        let still = d.devices.iter().all(|x| {
            let Some(c) = current_driver(&x.instance) else { return false };
            store_drivers(&x.instance, &[]).as_deref().and_then(|st| switch_to(st, &c)).is_some_and(|b| b.inf == inf && ver_cmp(&b.version, &d.version) == Ordering::Equal && b.date == d.date)
        });
        if !still {
            fail(&mut r, tr!("扫描之后驱动的情况变了，请重新扫描"));
            return r;
        }
        r.checks.push(tr!("✔ 驱动包已经在这台电脑的驱动库里（{inf}），不用下载", inf));
        (None, path)
    };
    let cleanup = |dir: &Option<PathBuf>| {
        if let Some(dir) = dir.as_deref().filter(|_| s.delete_installers) {
            let _ = fs::remove_dir_all(dir);
        }
    };
    let before = oem_infs();
    rep.send(&item, "install", &tr!("正在安装驱动（设备会重新启动，网络或声音可能断开几秒）…"));
    let args: &[&str] = if dir.is_some() { &["/add-driver", &inf_arg, "/subdirs", "/install"] } else { &["/add-driver", &inf_arg, "/install"] };
    let o = match util::run("pnputil.exe", args, Duration::from_secs(900)) {
        Ok(o) => o,
        Err(e) => {
            fail(&mut r, e);
            cleanup(&dir);
            return r;
        }
    };
    let code = o.code_u32().unwrap_or(1);
    let added: Vec<String> = oem_infs().difference(&before).cloned().collect();
    // which devices run the new driver now?
    let switched: Vec<&CatDevice> = d
        .devices
        .iter()
        .filter(|x| current_driver(&x.instance).is_some_and(|c| ver_cmp(&c.version, &d.version) == Ordering::Equal))
        .collect();
    util::log(&format!("pnputil /add-driver {} -> {code}; added {:?}; switched {}/{}", d.guid, added, switched.len(), d.devices.len()));
    if !switched.is_empty() {
        r.ok = true;
        r.verified = true;
        r.reboot = code == 3010;
        for x in &switched {
            r.checks.push(tr!("✔ {device} 现在用的是 {provider} {version}", device = x.name, provider = d.provider, version = d.version));
        }
        // a device of the same model that didn't switch (and isn't waiting for a restart) is named
        let left: Vec<&CatDevice> = d
            .devices
            .iter()
            .filter(|x| !switched.iter().any(|y| y.instance == x.instance) && !system::device_waits_for_restart(&x.instance))
            .collect();
        for x in &left {
            r.checks.push(tr!("⚠ {device} 还在用原来的驱动", device = x.name));
        }
        r.message = if !left.is_empty() {
            tr!("部分装好：{done}/{all} 个设备换上了新驱动", done = switched.len(), all = d.devices.len())
        } else if r.reboot {
            tr!("已装好，重启电脑后完全生效")
        } else {
            tr!("已装好，设备已经在用新驱动")
        };
        if r.reboot {
            system::mark_reboot_needed(&r.name);
        }
        rep.send(&item, "done", &r.message);
    } else if code == 3010 && d.devices.iter().any(|x| system::device_waits_for_restart(&x.instance)) {
        // 3010 alone also comes when pnputil only added the package to the store: a device must
        // actually be waiting for the restart
        r.ok = true;
        r.reboot = true;
        r.message = tr!("已装好，重启电脑后生效");
        system::mark_reboot_needed(&r.name);
        rep.send(&item, "done", &r.message);
    } else {
        // nothing changed: take a package this call added out of the driver store again (none when
        // the store held it already: pnputil then adds nothing)
        for inf in &added {
            let _ = util::run("pnputil.exe", &["/delete-driver", inf], Duration::from_secs(120));
        }
        // what Windows keeps picking instead, when that is another driver on this PC
        let other = d.devices.first().and_then(|x| {
            let cur = current_driver(&x.instance)?;
            let st = store_drivers(&x.instance, &[])?;
            let best = st.iter().min_by(|a, b| win_cmp(a, b))?;
            let same = ver_cmp(&best.version, &d.version) == Ordering::Equal && best.date == d.date;
            (best.inf != cur.inf && !same).then(|| best.clone())
        });
        let declined = code == 0 || code == 259 || code == 3010;
        let msg = match (declined, other, added.is_empty()) {
            (true, Some(b), true) => tr!("Windows 没有换用这个驱动：它更认这台电脑上已有的 {provider} {version}（{date}）。电脑没有任何改动", provider = b.provider, version = b.version, date = b.date),
            (true, Some(b), false) => tr!("Windows 没有换用这个驱动：它更认这台电脑上已有的 {provider} {version}（{date}）。刚加入的驱动包已删掉，电脑没有任何改动", provider = b.provider, version = b.version, date = b.date),
            (true, None, true) => tr!("Windows 没有换用这个驱动（它认为现在的驱动更合适），电脑没有任何改动"),
            (true, None, false) => tr!("Windows 没有换用这个驱动（它认为现在的驱动更合适），刚加入的驱动包已删掉，电脑没有任何改动"),
            (false, _, true) => tr!("安装失败（pnputil 代码 {code}）", code),
            (false, _, false) => tr!("安装失败（pnputil 代码 {code}），刚加入的驱动包已删掉", code),
        };
        fail(&mut r, msg);
    }
    if r.ok && dir.is_some() && s.delete_installers {
        r.checks.push(tr!("✔ 下载的安装包已删除"));
    }
    cleanup(&dir);
    r
}

// ------------------------------------------------------------------ Windows Update's older offers

/// Windows Update ranks a board maker's package that names this exact PC (its SUBSYS ID) above the
/// chip maker's newer one. So once the chip maker's driver runs (installed by Intel's Driver &
/// Support Assistant, AMD Software, the chip maker's site or this catalog), Windows Update keeps
/// offering the board maker's older package. For each offer (hardware ID, title, INF date, class):
/// the newer driver that every device it is for runs now, or None when the offer may be an
/// improvement (or anything is unknown). Reads only.
pub fn newer_running(offers: &[Offered]) -> Vec<Option<String>> {
    if offers.iter().all(|o| o.hwid.is_empty()) {
        return vec![None; offers.len()];
    }
    let Ok(w) = wmi() else { return vec![None; offers.len()] };
    // device instance, its hardware and compatible IDs (lower case), its class (lower case)
    let devs: Vec<(String, Vec<String>, String)> = wmi_rows(&w, "SELECT DeviceID, HardwareID, CompatibleID, PNPClass FROM Win32_PnPEntity")
        .iter()
        .map(|r| {
            let mut ids: Vec<String> = var_list(r.get("HardwareID")).iter().map(|s| s.to_lowercase()).collect();
            ids.extend(var_list(r.get("CompatibleID")).iter().map(|s| s.to_lowercase()));
            (var_str(r.get("DeviceID")), ids, var_str(r.get("PNPClass")).to_lowercase())
        })
        .collect();
    // a BIOS capsule is judged against the BIOS that runs, not only the firmware device's driver
    let bios = if offers.iter().any(is_firmware) { crate::hw::bios_id(&crate::hw::smbios()).1 } else { String::new() };
    offers
        .iter()
        .map(|o| if is_firmware(o) { firmware_older(o, &bios) } else { None }.or_else(|| older_than_running(&devs, o, &device_extensions)))
        .collect()
}

fn is_firmware(o: &Offered) -> bool {
    o.class.eq_ignore_ascii_case("firmware")
}

/// A BIOS capsule Windows Update offers, against the BIOS that runs now (SMBIOS date). The firmware
/// device's driver is only the last capsule Windows installed: a BIOS flashed by hand later leaves
/// it behind (the 13900KS: capsule 10.1.2.1720 of 2022-08-12 under BIOS 4505 of 2025-11-29), so an
/// offer newer than that driver can still be older than the BIOS. A capsule's INF is dated around
/// its BIOS's release, so one dated more than `FW_DATE_SLACK` days before the running BIOS is older.
fn firmware_older(o: &Offered, bios_date: &str) -> Option<String> {
    let (offer, bios) = (crate::bios::bios_date(&o.date)?, crate::bios::bios_date(bios_date)?);
    ((bios - offer).num_days() > FW_DATE_SLACK).then(|| tr!("这台电脑正在用的 BIOS（{date}）", date = bios.format("%Y-%m-%d").to_string()))
}

/// What `newer_running` needs of a Windows Update driver offer.
#[derive(Clone, Debug, Default)]
pub struct Offered {
    /// the hardware ID it is offered for
    pub hwid: String,
    pub title: String,
    /// INF date, YYYY-MM-DD
    pub date: String,
    pub class: String,
    /// the INF's name for the device or extension (Windows Update's DriverModel)
    pub model: String,
}

impl Offered {
    pub fn of(x: &crate::wu::DriverUpdate) -> Self {
        Offered { hwid: x.hwid.clone(), title: x.title.clone(), date: x.date.clone(), class: x.class.clone(), model: x.model.clone() }
    }
}

/// How a Windows Update driver's class (`DriverClass`, any case) stands to a device's setup class.
/// Windows Update has names of its own: "Video" for a display driver, and "OtherHardware" for many
/// drivers whatever they are for (Intel's Bluetooth driver and ASUS's mouse driver on the BD790i,
/// 2026-12-18), so that one says nothing. Compared as text, such an offer was never found older than
/// the running driver, nor replaced by the maker's newer one, and stayed ticked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OfferClass {
    /// a driver of the device's own class
    Same,
    /// "OtherHardware": judge by version, date and maker
    Unknown,
    /// another class, such as an extension or a software component, which adds to the device's driver
    Other,
}

pub fn offer_class(offer: &str, device: &str) -> OfferClass {
    let offer = offer.trim().to_lowercase();
    let offer = if offer == "video" { "display" } else { offer.as_str() };
    match offer {
        "" => OfferClass::Other,
        "otherhardware" => OfferClass::Unknown,
        o if o.eq_ignore_ascii_case(device.trim()) => OfferClass::Same,
        _ => OfferClass::Other,
    }
}

/// An offer of class "OtherHardware" that is another version of the driver the device runs, as far as
/// its title tells: from the same maker, with a version, and neither an extension nor a component.
fn same_driver_by_title(title: &str, provider: &str) -> bool {
    let maker = provider.split_whitespace().next().unwrap_or("").trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    !maker.is_empty() && !version_in(title).is_empty() && !adds_to_a_driver(title) && title.to_lowercase().contains(&maker)
}

/// The title names an extension or a software component, which adds to the device's driver.
pub fn adds_to_a_driver(title: &str) -> bool {
    let t = title.to_lowercase();
    ["extension", "softwarecomponent", "software component"].iter().any(|w| t.contains(w))
}

/// A Windows Update driver that replaces a graphics driver ("Display", or Windows Update's "Video").
pub fn is_display(class: &str) -> bool {
    offer_class(class, "Display") == OfferClass::Same
}

/// `exts` lists a device instance's extension drivers with their names (`device_extensions`).
fn older_than_running(devs: &[(String, Vec<String>, String)], o: &Offered, exts: &dyn Fn(&str) -> Vec<(String, Current)>) -> Option<String> {
    let h = o.hwid.to_lowercase();
    if h.is_empty() {
        return None;
    }
    let matching: Vec<&(String, Vec<String>, String)> = devs.iter().filter(|(_, ids, _)| ids.contains(&h)).collect();
    if matching.is_empty() {
        return None;
    }
    let cls = o.class.to_lowercase();
    let offer = version_in(&o.title);
    if cls == "extension" {
        // An extension adds to the device's driver and never replaces it, so it is compared with the
        // extension of the same name the device runs (same INF name for the device, any extension
        // ID): Intel's "Intel® PROSet/Wireless WiFi Software extension" (PieExtension.INF) changed
        // its ExtensionId between 22.1210.0.2 (2023-02-13, {22d79503-…}) and 24.1090.0.3
        // (2026-10-13, {4d3c822d-…}; the Killer suite installs it), so on the G513QY's AX1675x
        // (2026-12-17) Windows Update offered the 2023 one as an extension not yet installed;
        // installing it would have put both versions on the card.
        let model = o.model.trim();
        if model.is_empty() {
            return None;
        }
        let mut shown = None;
        for (inst, _, _) in matching {
            let e = exts(inst);
            let c = e.iter().filter(|(n, _)| n.trim().eq_ignore_ascii_case(model)).map(|(_, c)| c).find(|c| offer_is_older(c, &offer, &o.date))?;
            shown.get_or_insert_with(|| current_text(Some(c)));
        }
        return shown;
    }
    // a software-component package (another class) adds to the device's driver and never replaces
    // it: its version says nothing about the device's own driver
    if matching.iter().any(|(_, _, c)| offer_class(&cls, c) == OfferClass::Other) {
        return None;
    }
    let mut shown = None;
    for (inst, _, class) in matching {
        let c = current_driver(inst)?;
        if !offer_is_older(&c, &offer, &o.date) || (offer_class(&cls, class) == OfferClass::Unknown && !same_driver_by_title(&o.title, &c.provider)) {
            return None;
        }
        shown.get_or_insert_with(|| current_text(Some(&c)));
    }
    shown
}

/// The extension INFs Windows applied to a device, each with the name its INF gives the device
/// (DEVPKEY_Device_ExtendedConfigurationIds, then Windows' driver database under
/// `HKLM\SYSTEM\DriverDatabase`, which everyone may read: no admin rights needed).
fn device_extensions(instance: &str) -> Vec<(String, Current)> {
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS};
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_ExtendedConfigurationIds, DEVPROPTYPE, DEVPROP_TYPE_STRING_LIST};
    let mut node = 0u32;
    if unsafe { CM_Locate_DevNodeW(&mut node, &HSTRING::from(instance), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut ty = DEVPROPTYPE(0);
    let mut size = 0u32;
    let _ = unsafe { CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_ExtendedConfigurationIds, &mut ty, None, &mut size, 0) };
    if size < 2 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_ExtendedConfigurationIds, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) } != CR_SUCCESS || ty != DEVPROP_TYPE_STRING_LIST {
        return Vec::new();
    }
    let w: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&w)
        .split('\0')
        .filter_map(parse_ext_config)
        .filter_map(|c| {
            let (name, provider) = ext_name(&c.inf, &c.matching)?;
            Some((name, Current { provider, matching: c.matching.to_lowercase(), ..c }))
        })
        .collect()
}

/// One entry of DEVPKEY_Device_ExtendedConfigurationIds: "oem141.inf:PCI\VEN_8086&DEV_2725,
/// CUSTOMIZATION_EXTENSION_INSTALL,10/13/2026,24.1090.0.3" (INF, hardware ID, section, date,
/// version). `matching` keeps the hardware ID's case, which the driver database's key needs.
fn parse_ext_config(s: &str) -> Option<Current> {
    let (inf, rest) = s.trim().split_once(':')?;
    let f: Vec<&str> = rest.split(',').map(str::trim).collect();
    let [hwid, _section, date, version] = f.as_slice() else { return None };
    if !inf.to_lowercase().ends_with(".inf") || hwid.is_empty() {
        return None;
    }
    Some(Current { version: version.to_string(), date: reg_date(date), provider: String::new(), matching: hwid.to_string(), inf: inf.to_lowercase() })
}

/// (name, provider) the extension INF gives the device with this hardware ID, from Windows' driver
/// database: DriverInfFiles\oemNN.inf → the active package → Descriptors\<ID> "Description",
/// "%key%" looked up under the package's Strings.
fn ext_name(inf: &str, hwid: &str) -> Option<(String, String)> {
    let db = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\DriverDatabase").ok()?;
    let pkg: String = db.open_subkey(format!(r"DriverInfFiles\{inf}")).ok()?.get_value("Active").ok()?;
    let p = db.open_subkey(format!(r"DriverPackages\{pkg}")).ok()?;
    let provider: String = p.get_value("Provider").unwrap_or_default();
    let desc: String = p.open_subkey(format!(r"Descriptors\{hwid}")).ok()?.get_value("Description").ok()?;
    let name = match desc.trim().strip_prefix('%').and_then(|d| d.strip_suffix('%')) {
        Some(key) => p.open_subkey("Strings").ok()?.get_value::<String, _>(key).ok()?,
        None => desc,
    };
    (!name.trim().is_empty()).then_some((name, provider))
}

/// Is an offer (version from its title, may be empty; INF date YYYY-MM-DD) older than the vendor
/// driver running now? Version and date must both say so when both are known; Windows' own
/// drivers never count (an offer replacing them is what Windows Update is for).
fn offer_is_older(c: &Current, version: &str, date: &str) -> bool {
    if c.inbox() || c.version.is_empty() {
        return false;
    }
    if !version.is_empty() {
        let date_ok = date.is_empty() || c.date.is_empty() || date <= c.date.as_str();
        ver_cmp(&c.version, version) == Ordering::Greater && date_ok
    } else {
        // Intel's chipset INFs are all dated 1968: a date alone says nothing there
        !date.is_empty() && c.date.as_str() >= "2000" && date < c.date.as_str()
    }
}

#[cfg(test)]
mod tests {
    /// The chipset card's line about a newer driver starts with this name.
    #[test]
    fn nameless_device_shows_its_id() {
        let id = r"PCI\VEN_1022&DEV_15E2&SUBSYS_00000000&REV_01\4&0";
        assert_eq!(super::device_name("AMD Audio CoProcessor".into(), id), "AMD Audio CoProcessor");
        assert_eq!((super::device_name(String::new(), id), super::device_name(" ".into(), id)), (id.to_string(), id.to_string()));
        // no instance ID, no device: such a row never gets as far as a name
        assert!(!super::wanted("", "Media", &[r"pci\ven_1022&dev_15e2".to_string()]));
    }

    /// Windows Update's own class names, against the device's setup class.
    #[test]
    fn windows_update_class_names() {
        use super::*;
        assert_eq!(offer_class("Video", "Display"), OfferClass::Same);
        assert_eq!(offer_class("net", "Net"), OfferClass::Same);
        assert_eq!(offer_class("OtherHardware", "Bluetooth"), OfferClass::Unknown);
        assert_eq!(offer_class("Extension", "Net"), OfferClass::Other);
        assert_eq!(offer_class("", "Net"), OfferClass::Other);
        assert!(is_display("Video") && is_display("display") && !is_display("OtherHardware"));
        let intel = "Intel Corporation Bluetooth Driver Update (23.10.0.2)";
        assert!(same_driver_by_title(intel, "Intel Corporation"));
        assert!(!same_driver_by_title(intel, "Realtek Semiconductor Corp."));
        assert!(!same_driver_by_title("Intel Corporation - Extension - 23.10.0.2", "Intel Corporation"));
        assert!(!same_driver_by_title("Intel Corporation Bluetooth Driver Update", "Intel Corporation"));
        assert!(!same_driver_by_title(intel, ""));
    }

    #[test]
    fn windows_update_covers_older_catalog_package() {
        use super::*;
        let bt = |older| WuOffer { id: "03133b93".into(), title: "Intel Corporation Bluetooth Driver Update (24.90.0.3)".into(), hwid: r"usb\vid_8087&pid_0032&rev_0000".into(), older, class: "OtherHardware".into() };
        let ids = vec![r"usb\vid_8087&pid_0032&rev_0000".to_string(), r"usb\vid_8087&pid_0032".to_string()];
        assert!(wu_covers(&[bt(false)], &ids, "24.80.0.2"));
        assert!(wu_covers(&[bt(false)], &ids, "24.90.0.3"));
        assert!(!wu_covers(&[bt(false)], &ids, "24.100.0.1"));
        assert!(!wu_covers(&[bt(true)], &ids, "24.80.0.2"));
        assert!(!wu_covers(&[bt(false)], &[r"usb\vid_8087&pid_0033".to_string()], "24.80.0.2"));
        // the same maker's same version for another device is another driver
        let wifi = vec![r"pci\ven_8086&dev_2725&subsys_00248086".to_string(), r"pci\ven_8086&dev_2725".to_string()];
        assert!(wu_has(&[bt(false)], "x", &ids, "Intel Corporation", "24.90.0.3"));
        assert!(!wu_has(&[bt(false)], "x", &wifi, "Intel Corporation", "24.90.0.3"));
        assert!(wu_has(&[bt(false)], "03133B93", &wifi, "Intel Corporation", "24.90.0.3"), "the very same update");
        // an extension for the card doesn't bring its driver
        let ext = WuOffer { id: "e".into(), title: "Intel Corporation - Extension - 24.1090.0.3".into(), hwid: wifi[1].clone(), older: false, class: "Extension".into() };
        assert!(!wu_covers(&[ext.clone()], &wifi, "24.90.0.3") && !wu_has(&[ext], "x", &wifi, "Intel Corporation", "24.1090.0.3"));
    }

    #[test]
    fn bios_against_the_catalog() {
        use super::*;
        // MSI laptop firmware {1822d7f8-…} in the catalog, newest first (detail pages, 2026-12-17)
        let pk = [
            FwPkg { version: "1.0.0.12", date: "2026-10-27", model: "MS-15M4 SBIOS Ver.10C" },
            FwPkg { version: "1.0.0.10", date: "2026-08-26", model: "MS-15M4 SBIOS Ver.10A" },
            FwPkg { version: "1.0.0.6", date: "2025-10-09", model: "MS-15M4 SBIOS Ver.106" },
        ];
        // installed through Windows Update: the firmware device's driver version decides
        let oem = |v: &str| Current { version: v.into(), inf: "oem7.inf".into(), ..Default::default() };
        assert_eq!(firmware_state(&pk, Some(&oem("1.0.0.10")), "E15M4IMS.10A", "08/20/2026").0, "newer");
        assert_eq!(firmware_state(&pk, Some(&oem("1.0.0.12")), "", "").0, "current");
        // the same capsule, then BIOS 10C flashed by hand two months later: the stale driver
        // version doesn't count, the BIOS code in the package's name does
        let old = Current { version: "1.0.0.10".into(), date: "2026-08-26".into(), inf: "oem7.inf".into(), ..Default::default() };
        assert_eq!(firmware_state(&pk, Some(&old), "E15M4IMS.10A", "08/20/2026").0, "newer");
        let (s, why) = firmware_state(&pk, Some(&old), "E15M4IMS.10C", "10/20/2026");
        assert_eq!(s, "current", "{why}");
        // flashed by hand (Windows' generic firmware driver): the BIOS code in the package's name
        let inbox = Current { version: "10.0.26100.4768".into(), inf: "c_firmware.inf".into(), ..Default::default() };
        let (s, why) = firmware_state(&pk, Some(&inbox), "E15M4IMS.10A", "08/20/2026");
        assert_eq!(s, "newer");
        assert!(why.contains("1.0.0.10"), "{why}");
        assert_eq!(firmware_state(&pk, Some(&inbox), "E15M4IMS.10C", "10/20/2026").0, "current");
        // a version no package names: by date, with two weeks' slack
        assert_eq!(firmware_state(&pk, None, "E15M4IMS.104", "03/01/2025").0, "likely");
        assert_eq!(firmware_state(&pk, None, "E15M4IMS.10D", "10/20/2026").0, "current");
        assert!(has_word("MS-15M4 SBIOS Ver.10C", "10c"));
        assert!(!has_word("MS-15M4 SBIOS Ver.10C1", "10c"));
        assert_eq!(bios_tokens("E15M4IMS.10A"), ["e15m4ims.10a", "10a"]);
        assert_eq!(bios_tokens("1.17.0"), ["1.17.0"]);
        assert_eq!(bios_tokens("N3FET34W (1.34)"), ["n3fet34w (1.34)", "34"]);
    }

    use super::*;

    fn sd(inf: &str, provider: &str, version: &str, date: &str, rank: u32, pos: usize) -> StoreDrv {
        StoreDrv { inf: inf.into(), desc: String::new(), provider: provider.into(), version: version.into(), date: date.into(), rank, pos }
    }

    /// The 8700G's HDMI audio devices on 2026-12-17, as SetupDi ranked them (setupapi.dev.log
    /// agreed: oem16 "Selected", oem126 "Outranked | Installed").
    fn hdmi_audio() -> Vec<StoreDrv> {
        let amd = "Advanced Micro Devices";
        vec![
            sd("hdaudio.inf", "Microsoft", "10.0.26100.9818", "2026-10-25", 0x00FF300C, 14),
            sd("oem16.inf", amd, "10.0.1.42", "2026-10-05", 0x00FF0000, 0),
            sd("oem97.inf", amd, "10.0.1.42", "2025-11-04", 0x00FF0000, 0),
            sd("oem126.inf", amd, "10.0.1.41", "2025-05-26", 0x00FF0000, 0),
        ]
    }

    #[test]
    fn windows_driver_order() {
        let st = hdmi_audio();
        let best = st.iter().min_by(|a, b| win_cmp(a, b)).unwrap();
        assert_eq!(best.inf, "oem16.inf");
        // rank first: a newer driver that matches only a compatible ID loses
        assert_eq!(win_cmp(&st[1], &st[0]), Ordering::Less);
        // same rank and date: the higher version
        let a = sd("oem1.inf", "X", "1.2.0.0", "2026-01-01", 0x00FF0001, 1);
        let b = sd("oem2.inf", "X", "1.10.0.0", "2026-01-01", 0x00FF0001, 1);
        assert_eq!(win_cmp(&b, &a), Ordering::Less);
        assert_eq!(ft_date(0), "");
        // 2025-11-04 00:00 UTC and 2026-10-05 00:00 UTC as FILETIME
        assert_eq!(ft_date(134_066_880_000_000_000), "2025-11-04");
        assert_eq!(ft_date(134_356_320_000_000_000 + 863_999_999_999), "2026-10-05");
        assert_eq!(ft_date(125_911_584_000_000_000), "2000-01-01");
    }

    #[test]
    fn catalog_package_outranked_by_store() {
        let st = hdmi_audio();
        let amd = "Advanced Micro Devices";
        // the catalog's 10.0.1.42 of 2025-11-04 is oem97 already: oem16 wins
        assert_eq!(outranked(&st, amd, "10.0.1.42", "2025-11-04").map(|b| b.inf.as_str()), Some("oem16.inf"));
        // not in the store: its rank is unknown (its INF may rank better than the maker's older
        // one), so it is offered and Windows decides at install time
        assert_eq!(outranked(&st, amd, "10.0.1.42", "2026-01-15"), None);
        // newer than everything on this PC: offered
        assert_eq!(outranked(&st, amd, "10.0.1.43", "2026-11-20"), None);
        // the store's best itself: nothing ranks above it
        assert_eq!(outranked(&st, amd, "10.0.1.42", "2026-10-05"), None);
        // the same version and date from another maker is not this package
        assert_eq!(outranked(&st, "Realtek", "10.0.1.42", "2025-11-04"), None);
        assert_eq!(outranked(&[], amd, "10.0.1.42", "2025-11-04"), None);

    }

    #[test]
    fn switch_to_better_store_driver() {
        let st = hdmi_audio();
        let cur = |inf: &str, version: &str, date: &str| Current { version: version.into(), date: date.into(), provider: "Advanced Micro Devices".into(), matching: String::new(), inf: inf.into() };
        // AMD Software put its 10.0.1.41 on the device: back to the store's best
        assert_eq!(switch_to(&st, &cur("oem126.inf", "10.0.1.41", "2025-05-26")).map(|b| b.inf.as_str()), Some("oem16.inf"));
        // already runs the best
        assert_eq!(switch_to(&st, &cur("oem16.inf", "10.0.1.42", "2026-10-05")), None);
        // same version, older date (oem97): not "newer", left alone
        assert_eq!(switch_to(&st, &cur("oem97.inf", "10.0.1.42", "2025-11-04")), None);
        // the running driver isn't on the list: unknown, left alone
        assert_eq!(switch_to(&st, &cur("oem55.inf", "10.0.1.30", "2024-01-01")), None);
        // Windows' own driver ranked first is never a switch target
        let inbox = vec![sd("hdaudio.inf", "Microsoft", "10.0.26100.9818", "2026-10-25", 0x00FF0000, 0), sd("oem126.inf", "Advanced Micro Devices", "10.0.1.41", "2025-05-26", 0x00FF0001, 1)];
        assert_eq!(switch_to(&inbox, &cur("oem126.inf", "10.0.1.41", "2025-05-26")), None);
        // an unsigned (or unknown-signer) package is never a switch target
        let unsigned = vec![sd("oem200.inf", "Advanced Micro Devices", "10.0.1.50", "2026-11-01", 0x80FF0001, 1), sd("oem126.inf", "Advanced Micro Devices", "10.0.1.41", "2025-05-26", 0x00FF0001, 1)];
        assert_eq!(switch_to(&unsigned, &cur("oem126.inf", "10.0.1.41", "2025-05-26")), None);
        assert_eq!(store_path("oem16.inf;x"), None);
        assert_eq!(store_path("..\\oem1.inf"), None);
    }

    #[test]
    fn cache_file_round_trip() {
        let now = now_secs();
        assert!(fresh(now - 60, SEARCH_TTL));
        assert!(!fresh(now - 7 * 3600, SEARCH_TTL));
        // a clock set back: everything written "later" is stale
        assert!(!fresh(now + 3600, SEARCH_TTL));
        let row = Row { guid: "0b4c1bd6-3a4c-4c39-a2b2-0b6e9a2a9d13".into(), title: "Intel - Net - 24.90.0.3".into(), products: "Windows 11 Client, version 25H2 and later".into(), class: "Drivers (Networking)".into(), date: "2026-10-25".into(), version: "24.90.0.3".into(), size: 31457280 };
        let det = Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "Intel(R) Wi-Fi 6 AX201".into(), version: "24.90.0.3".into(), date: "2026-10-25".into(), hwids: vec!["pci\\ven_8086&dev_7af0&subsys_00748086".into()] };
        let mut c = Cache { app: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
        c.searches.insert("PCI\\VEN_8086&DEV_7AF0".into(), (now, vec![row.clone()], true));
        c.details.insert(row.guid.clone(), (now, det.clone()));
        c.peeks.insert(row.guid.clone(), (now, false));
        let back: Cache = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.app, c.app);
        assert_eq!(back.searches["PCI\\VEN_8086&DEV_7AF0"], (now, vec![row.clone()], true));
        assert_eq!(back.details[&row.guid], (now, det));
        assert_eq!(back.peeks[&row.guid], (now, false));
        // tests never touch the real data folder
        assert!(cache_path().is_none());
    }

    #[test]
    fn older_offer() {
        let cur = |version: &str, date: &str, inf: &str| Current { version: version.into(), date: date.into(), provider: "Intel".into(), inf: inf.into(), ..Default::default() };
        let intel = cur("23.160.0.4", "2026-09-10", "oem41.inf");
        // the board maker's older package for the same Wi-Fi card
        assert!(offer_is_older(&intel, "22.250.1.2", "2025-03-01"));
        // newer, same, or a newer date with an older number: not marked
        assert!(!offer_is_older(&intel, "23.170.0.1", "2026-11-01"));
        assert!(!offer_is_older(&intel, "23.160.0.4", "2026-09-10"));
        assert!(!offer_is_older(&intel, "22.250.1.2", "2026-10-01"));
        // no version in the title: the date decides, but not against Intel's 1968 chipset dates
        assert!(offer_is_older(&intel, "", "2025-03-01"));
        assert!(!offer_is_older(&cur("10.1.18.1", "1968-07-18", "oem7.inf"), "", "1968-07-18"));
        assert!(offer_is_older(&cur("10.1.20.2", "1968-07-18", "oem7.inf"), "10.1.18.1", "1968-07-18"));
        // Windows' own driver: whatever Windows Update offers may be an improvement
        assert!(!offer_is_older(&cur("10.0.26100.1", "2006-06-21", "netwtw.inf"), "1.0.0.1", "2001-01-01"));
        let devs = vec![
            ("PCI\\X\\1".to_string(), vec!["pci\\ven_8086&dev_2725".to_string()], "net".to_string()),
            ("PCI\\X\\2".to_string(), vec!["pci\\ven_8086&dev_2725".to_string()], "net".to_string()),
        ];
        let o = |hwid: &str, title: &str, date: &str, class: &str, model: &str| Offered { hwid: hwid.into(), title: title.into(), date: date.into(), class: class.into(), model: model.into() };
        let none = |_: &str| Vec::new();
        // a BIOS capsule against the running BIOS's date (SMBIOS form), two weeks' slack
        let fw = |date: &str| o("UEFI\\RES_{X}", "ASUSTeK - Firmware - 10.1.2.1800", date, "Firmware", "");
        assert!(firmware_older(&fw("2023-03-01"), "11/29/2025").is_some());
        assert!(firmware_older(&fw("2025-11-20"), "11/29/2025").is_none());
        assert!(firmware_older(&fw("2026-11-17"), "11/29/2025").is_none());
        assert!(firmware_older(&fw(""), "11/29/2025").is_none());
        assert!(firmware_older(&fw("2023-03-01"), "").is_none());
        // made-up instances have no driver key, so nothing is known and nothing is marked
        assert_eq!(older_than_running(&devs, &o("PCI\\VEN_8086&DEV_2725", "Intel - Net - 1.0.0.1", "2001-01-01", "Net", ""), &none), None);
        // a software component or an unknown ID is never marked; an extension without extensions on the device neither
        assert_eq!(older_than_running(&devs, &o("pci\\ven_8086&dev_2725", "Intel - SoftwareComponent - 1.0.0.1", "2001-01-01", "SoftwareComponent", ""), &none), None);
        assert_eq!(older_than_running(&devs, &o("pci\\ven_8086&dev_2725", "Intel - Extension - 1.0.0.1", "2001-01-01", "Extension", "x"), &none), None);
        assert_eq!(older_than_running(&devs, &o("pci\\ven_ffff&dev_ffff", "x - Net - 1.0.0.1", "2001-01-01", "Net", ""), &none), None);
    }

    #[test]
    fn older_extension_offer() {
        // the G513QY's AX1675x (2026-12-17): the Killer suite's Intel PROSet/Wireless WiFi Software
        // extension 24.1090.0.3 (oem141), Windows Update's 22.1210.0.2 of 2023 under another ExtensionId
        let entry = "oem141.inf:PCI\\VEN_8086&DEV_2725,CUSTOMIZATION_EXTENSION_INSTALL,10/13/2026,24.1090.0.3";
        let c = parse_ext_config(entry).unwrap();
        assert_eq!((c.inf.as_str(), c.matching.as_str(), c.date.as_str(), c.version.as_str()), ("oem141.inf", "PCI\\VEN_8086&DEV_2725", "2026-10-13", "24.1090.0.3"));
        assert!(parse_ext_config("PCI\\VEN_8086&DEV_2725,X,10/13/2026,1.0").is_none());
        assert!(parse_ext_config("oem1.inf:PCI\\X,X,10/13/2026").is_none());
        let pie = "Intel® PROSet/Wireless WiFi Software extension";
        let killer = Current { version: "50.26.1103.276".into(), date: "2026-11-03".into(), provider: "Intel Corporation".into(), inf: "oem183.inf".into(), ..Default::default() };
        let running = Current { provider: "Intel Corporation".into(), ..c };
        let exts = |_: &str| vec![("Killer Network Extension".to_string(), killer.clone()), (pie.to_string(), running.clone())];
        let devs = vec![("PCI\\VEN_8086&DEV_2725\\4&1".to_string(), vec!["pci\\ven_8086&dev_2725&subsys_16741a56".to_string(), "pci\\ven_8086&dev_2725".to_string()], "net".to_string())];
        let o = |title: &str, date: &str, model: &str| Offered { hwid: "pci\\ven_8086&dev_2725".into(), title: title.into(), date: date.into(), class: "Extension".into(), model: model.into() };
        let shown = older_than_running(&devs, &o("Intel Corporation - Extension - 22.1210.0.2", "2023-02-13", pie), &exts);
        assert_eq!(shown.as_deref(), Some("Intel Corporation · 24.1090.0.3（2026-10-13）"));
        // the name is compared without case
        assert!(older_than_running(&devs, &o("Intel Corporation - Extension - 22.1210.0.2", "2023-02-13", &pie.to_uppercase()), &exts).is_some());
        // a newer one, another extension's name, or no name: not marked
        assert_eq!(older_than_running(&devs, &o("Intel Corporation - Extension - 24.2000.0.1", "2026-12-01", pie), &exts), None);
        assert_eq!(older_than_running(&devs, &o("Intel Corporation - Extension - 22.1210.0.2", "2023-02-13", "Intel® Bluetooth extension"), &exts), None);
        assert_eq!(older_than_running(&devs, &o("Intel Corporation - Extension - 22.1210.0.2", "2023-02-13", ""), &exts), None);
        // Windows' own extension INF (not oemNN) never counts
        let inbox = |_: &str| vec![(pie.to_string(), Current { inf: "netext.inf".into(), ..running.clone() })];
        assert_eq!(older_than_running(&devs, &o("Intel Corporation - Extension - 22.1210.0.2", "2023-02-13", pie), &inbox), None);
    }

    /// Read-only: made-up Windows Update offers for the first network adapter here that runs a
    /// vendor driver: an older one must be marked, a newer one, an unknown ID and an extension
    /// package not (cargo test --lib live_older_offers -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_older_offers() {
        let d = devices().unwrap()
            .into_iter()
            .find(|d| d.class.eq_ignore_ascii_case("net") && d.cur.as_ref().is_some_and(|c| !c.inbox() && !c.date.starts_with("1968")))
            .expect("a network adapter on a vendor driver");
        let c = d.cur.clone().unwrap();
        let id = d.ids.iter().find(|i| i.contains("&dev_") && !i.contains("subsys")).cloned().unwrap_or_else(|| d.ids[0].clone());
        let o = |id: &str, title: &str, date: &str, class: &str| Offered { hwid: id.into(), title: title.into(), date: date.into(), class: class.into(), model: String::new() };
        let offers = vec![
            o(&id, "Vendor - Net - 0.0.0.1", "2001-01-01", "Net"),
            o(&id, "Vendor - Net - 99999.0.0.1", "2099-01-01", "Net"),
            o("pci\\ven_ffff&dev_ffff", "Vendor - Net - 0.0.0.1", "2001-01-01", "Net"),
            o(&id, "Vendor - Extension - 0.0.0.1", "2001-01-01", "Extension"),
        ];
        let r = newer_running(&offers);
        println!("{} runs {} {} ({}), offers for {id}: {:?}", d.name, c.provider, c.version, c.date, r);
        assert!(r[0].is_some() && r[1].is_none() && r[2].is_none() && r[3].is_none());
    }

    /// Read-only: every device's extension drivers with the names Windows' driver database gives
    /// them, and whether an old copy of each (version 0.0.0.1, 2001) would count as older
    /// (cargo test --lib live_device_extensions -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_device_extensions() {
        let mut found = 0;
        for d in devices().unwrap() {
            let e = device_extensions(&d.instance);
            if e.is_empty() {
                continue;
            }
            println!("{} [{}]", d.name, d.instance);
            for (name, c) in &e {
                found += 1;
                let o = Offered { hwid: c.matching.clone(), title: "x - Extension - 0.0.0.1".into(), date: "2001-01-01".into(), class: "Extension".into(), model: name.clone() };
                let devs = vec![(d.instance.clone(), vec![c.matching.clone()], d.class.to_lowercase())];
                let older = older_than_running(&devs, &o, &device_extensions);
                println!("  {name} | {} {} ({}) {} | old copy marked: {older:?}", c.provider, c.version, c.date, c.inf);
                assert!(older.is_some() || c.inbox(), "{name}");
            }
        }
        assert!(found > 0, "no device with an extension driver here");
    }

    /// AMDInterface.inf 2.0.0.29 (catalog 7b552c09-…), shortened
    const AMD_INF: &str = r#"; AMDInterface.inf
[Version]
Signature="$Windows NT$"
Provider=%AMD%
ClassGUID={4d36e97d-e325-11ce-bfc1-08002be10318}
Class=System
CatalogFile=AMDInterface.cat
DriverVer=07/08/2026, 2.0.0.29
PnpLockdown=1
[DestinationDirs]
DefaultDestDir   = 13
[Manufacturer]
%AMD%   = AMD.Mfg, NTamd64.10.0...22000, NTamd64.10.0...26100
[AMD.Mfg.NTamd64.10.0...26100]
%AMD.DeviceDesc1%  = AMDPCI64, PCI\VEN_1022&DEV_790B
%AMD.DeviceDesc24% = AMDPCI64, ACPI\AMDI0062 ; SPI
[AMDPCI64]
AddReg=Install.AddReg.NTamd64
[AMDPCI64.Services]
AddService = , 0x00000002
[Install.AddReg.NTamd64]
[SourceDisksNames]
1 = %DiskId1%,,,
[SourceDisksFiles]
[Strings]
AMD.DeviceDesc1  = "AMD SMBUS"
AMD.DeviceDesc24 = "AMD SPI Controller; rev 1"
AMD = "Advanced Micro Devices, Inc"
"#;

    /// Which IDs the newest catalog packages for a chip list (env CHIPS = "PCI\\VEN_8086&DEV_15F3;…").
    /// One request at a time.
    #[test]
    #[ignore]
    fn live_catalog_chips() {
        let client = Http::new().unwrap();
        let stop = Gate::default();
        let chips = std::env::var("CHIPS").unwrap_or_default();
        for base in chips.split(';').filter(|x| !x.is_empty()) {
            let Ok(h) = get(&client, &format!("{SEARCH}{}", drivers::url_encode(base)), search_complete, &stop) else {
                println!("{base}: THROTTLED");
                return;
            };
            let mut rows: Vec<Row> = parse_rows(&h).into_iter().filter(|r| r.class.to_lowercase().starts_with("drivers") && !r.products.to_lowercase().contains("server")).collect();
            rows.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| ver_cmp(&b.version, &a.version)));
            let mut seen = HashSet::new();
            rows.retain(|r| seen.insert((r.title.clone(), r.version.clone())));
            println!("== {base}: {} packages", rows.len());
            let b = base.to_lowercase();
            for r in rows.iter().take(5) {
                std::thread::sleep(Duration::from_millis(700));
                let Some(d) = get(&client, &format!("{DETAIL}{}", r.guid), detail_complete, &stop).ok().map(|h| parse_detail(&h)) else {
                    println!("   {} {} (detail failed)", r.date, r.title);
                    continue;
                };
                let mine: Vec<&String> = d.hwids.iter().filter(|i| i.starts_with(&b)).collect();
                let subsys: Vec<&&String> = mine.iter().filter(|i| i.contains("subsys_")).collect();
                let mut vendors: Vec<String> = subsys.iter().filter_map(|i| i.split("subsys_").nth(1).map(|x| x.get(4..8).unwrap_or("").to_string())).collect();
                vendors.sort();
                vendors.dedup();
                let other: Vec<&String> = mine.iter().copied().filter(|i| !i.contains("subsys_")).collect();
                println!(
                    "   {} {:<24} {:>18} | {} ids: {} SUBSYS (makers {}), other {:?} | {}",
                    r.date, d.provider.chars().take(24).collect::<String>(), d.version, mine.len(), subsys.len(), vendors.join(","), other, r.title.chars().take(55).collect::<String>()
                );
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    #[test]
    fn board_specific_packages_get_their_own_look() {
        let os = win(26300, "26h2");
        // a 2023 board: Realtek LAN on the board maker's driver, matched by the board's SUBSYS ID
        let ids = ["pci\\ven_10ec&dev_8125&subsys_86d71043&rev_05", "pci\\ven_10ec&dev_8125&subsys_86d71043", "pci\\ven_10ec&dev_8125&rev_05", "pci\\ven_10ec&dev_8125"];
        let lan = dev(&ids, cur("10.60.0.0", "2023-03-01", "pci\\ven_10ec&dev_8125&subsys_86d71043", "oem7.inf"));
        let row = |guid: &str, date: &str, ver: &str| Row {
            guid: guid.into(),
            title: format!("Realtek Net Driver Update ({ver})"),
            products: "Windows 11 Client, version 24H2 and later, Servicing Drivers".into(),
            class: "Drivers (Networking)".into(),
            date: date.into(),
            version: ver.into(),
            size: 1,
        };
        // eight newer packages for laptops, then the one that lists this board
        let mut rows: Vec<Row> = (0..8).map(|i| row(&format!("oem{i}"), &format!("2026-0{}-01", 9 - i), &format!("1125.3{}.0.0", 9 - i))).collect();
        rows.push(row("board", "2025-05-01", "1125.20.0.0"));
        let detail = |g: &str| -> Option<Detail> {
            let hw = if g == "board" { "pci\\ven_10ec&dev_8125&subsys_86d71043" } else { "pci\\ven_10ec&dev_8125&subsys_0b9f1028" };
            Some(Detail { arch: "AMD64".into(), provider: "Realtek".into(), model: "LAN".into(), version: String::new(), date: String::new(), hwids: vec![hw.into()] })
        };
        // without the board search the six looks go to laptop packages
        assert!(choose(&lan, &rows, &HashMap::new(), &detail, &os).0.is_none());
        let board = HashMap::from([("board".to_string(), 1usize)]);
        let p = choose(&lan, &rows, &board, &detail, &os).0.expect("the board's package");
        assert_eq!(p.row.guid, "board");
        assert_eq!(p.kind, "newer");
    }

    /// What the scan does with small packages it looked into, and with one that didn't arrive.
    #[test]
    fn packages_that_did_not_arrive_are_not_offered() {
        let drv = |guid: &str| CatalogDriver { guid: guid.into(), title: String::new(), provider: "AMD".into(), model: guid.into(), version: "2.0.0.29".into(), date: String::new(), size: 1, size_text: String::new(), category: String::new(), kind: "newer", devices: vec![], hwid: String::new(), instead: String::new(), instead_date: String::new(), optional: false };
        let mut out = CatalogScan { drivers: ["real", "names", "lost", "big"].map(drv).into(), failed: 1, ..Default::default() };
        let seen = HashMap::from([("real".to_string(), Peek::Driver), ("names".into(), Peek::NamesOnly), ("lost".into(), Peek::Lost("dns".into()))]);
        settle_peeks(&mut out, &seen);
        assert_eq!(out.drivers.iter().map(|x| x.guid.as_str()).collect::<Vec<_>>(), ["real", "big"]);
        assert!(out.failed == 2 && out.offline);
        // everything arrived: nothing to scan again for
        let mut out = CatalogScan { drivers: vec![drv("real")], ..Default::default() };
        settle_peeks(&mut out, &HashMap::from([("real".to_string(), Peek::Driver)]));
        assert!(out.drivers.len() == 1 && out.failed == 0 && !out.offline);
        // no way to Microsoft: a closed port on this PC stands in for the lost connection
        let dead = reqwest::blocking::Client::builder().proxy(reqwest::Proxy::all("http://127.0.0.1:9").unwrap()).build().unwrap();
        assert!(matches!(peek_package(&dead, "00000000-1111-2222-3333-444444444444", false), Peek::Lost(_)));
    }

    #[test]
    fn packages_that_only_name_devices() {
        assert!(names_only(AMD_INF));
        // a real driver: files and a service
        let bt = AMD_INF.replace("AddService = , 0x00000002", "AddService = BtFilter, 0x00000002, BtFilter_Service")
            .replace("[SourceDisksFiles]", "[SourceDisksFiles]\nbtfilter.sys = 1");
        assert!(!names_only(&bt));
        assert!(!names_only(&AMD_INF.replace("AddReg=Install.AddReg.NTamd64", "CopyFiles=Drv.Copy")));
        // settings for the device
        assert!(!names_only(&AMD_INF.replace("[Install.AddReg.NTamd64]", "[Install.AddReg.NTamd64]\nHKR,,LowerFilters,0x00010000,\"x\"")));
        // Windows' own driver pulled in (Intel chipset INFs do this): can't tell, so real
        assert!(!names_only(&AMD_INF.replace("AddReg=Install.AddReg.NTamd64", "Include=machine.inf\nNeeds=PCI_DRV")));
        // a section that isn't there
        assert!(!names_only(&AMD_INF.replace("AddReg=Install.AddReg.NTamd64", "AddReg=Missing.AddReg")));
        assert!(!names_only(""));
        assert!(!names_only("garbage"));
        assert_eq!(strip_comment(r#"a = "x;y" ; note"#), r#"a = "x;y" "#);
    }

    const ROW: &str = r#"<tr id="303ce393-7464-45d9-b1e5-b2f5441aa666_R1" style="border-width:0px;">
		<td class="resultsbottomBorder resultspadding resultsIconWidth " id="303ce393-7464-45d9-b1e5-b2f5441aa666_C0_R1">
                    </td><td class="resultsbottomBorder resultspadding" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C1_R1">
                        <a id='303ce393-7464-45d9-b1e5-b2f5441aa666_link' href= "javascript:void(0);" onclick='goToDetails("303ce393-7464-45d9-b1e5-b2f5441aa666");' class="contentTextItemSpacerNoBreakLink">
                            Qualcomm Atheros Communications Bluetooth Driver Update (3.1.0.1647)
                        </a>
                    </td><td class="resultsbottomBorder resultspadding" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C2_R1">
                        Windows 11 Client,  version 25H2 and later,  Servicing Drivers, Windows 11 Client,  version 25H2 and later,  Upgrade &amp; Servicing Drivers
                    </td><td class="resultsbottomBorder resultspadding" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C3_R1">
                        Drivers (Other Hardware)
                    </td><td class="resultsbottomBorder resultspadding " id="303ce393-7464-45d9-b1e5-b2f5441aa666_C4_R1">
                        1/20/2026
                    </td><td class="resultsbottomBorder resultspadding" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C5_R1">
                        n/a
                    </td><td class="resultsbottomBorder resultspadding resultsSizeWidth" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C6_R1">
                       <span id="303ce393-7464-45d9-b1e5-b2f5441aa666_size">267 KB</span>
                       <span class="noDisplay" id="303ce393-7464-45d9-b1e5-b2f5441aa666_originalSize">274054</span>
                    </td><td class="resultsbottomBorder resultsButtonWidth" id="303ce393-7464-45d9-b1e5-b2f5441aa666_C7_R1">
                            <input id="303ce393-7464-45d9-b1e5-b2f5441aa666" class="flatBlueButtonDownload focus-only" type="button" value='Download' />
                        </td>
	</tr>"#;

    const DETAIL_HTML: &str = r#"
        <div id="archDiv">
            <span id="ScopedViewHandler_labelArchitecture_Separator" class="labelTitle">Architecture:</span>
                    AMD64
        </div>
        <div id="driverModelDiv"><span id="ScopedViewHandler_labelDriverModel_Separator" class="labelTitle">Driver Model:</span>
            <span id="ScopedViewHandler_driverModel">Qualcomm FastConnect 7800 Dual Bluetooth Adapter</span></div>
        <div id="driverProviderDiv"><span id="ScopedViewHandler_labelDriverProvider_Separator" class="labelTitle">Driver Provider:</span>
            <span id="ScopedViewHandler_driverProvider">Qualcomm Atheros Communications</span></div>
        <span id="ScopedViewHandler_version">3.1.0.1647</span>
        <span id="ScopedViewHandler_versionDate">1/21/2026</span>
        <span id="ScopedViewHandler_labelSupportedHWIDs" class="boxTitleDetails">Supported Hardware IDs</span>
        <div class="tabDriverPackageContentBox" id="driverhwIDs" TABINDEX="1">
            <div style="padding-bottom: 0.3em;">
                usb\vid_0cf3&amp;pid_e700
            </div>
            <div style="padding-bottom: 0.3em;">
                usb\vid_0489&amp;pid_e10a
            </div>
        </div>
        <span id="ScopedViewHandler_labelSupportedUpdateIDs" class="boxTitleDetails">Supported Update IDs</span>
        <div>e831b5d7-7209-47a1-9446-ec8a9a0c5b00</div>"#;

    fn win(build: u32, display: &str) -> Os {
        Os { build, display: display.into(), arch: "amd64" }
    }

    #[test]
    fn parses_catalog_pages() {
        let rows = parse_rows(ROW);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.guid, "303ce393-7464-45d9-b1e5-b2f5441aa666");
        assert_eq!(r.title, "Qualcomm Atheros Communications Bluetooth Driver Update (3.1.0.1647)");
        assert_eq!(r.class, "Drivers (Other Hardware)");
        assert_eq!(r.date, "2026-01-20");
        assert_eq!(r.version, "3.1.0.1647"); // "n/a" in the column: taken from the title
        assert_eq!(r.size, 274054);
        assert!(r.products.starts_with("Windows 11 Client, version 25H2 and later"));
        let d = parse_detail(DETAIL_HTML);
        assert_eq!(d.arch, "AMD64");
        assert_eq!(d.provider, "Qualcomm Atheros Communications");
        assert_eq!(d.model, "Qualcomm FastConnect 7800 Dual Bluetooth Adapter");
        assert_eq!(d.version, "3.1.0.1647");
        assert_eq!(d.date, "2026-01-21");
        assert_eq!(d.hwids, ["usb\\vid_0cf3&pid_e700", "usb\\vid_0489&pid_e10a"]);
        assert_eq!(version_in("Realtek - Net - 10.66.621.2023"), "10.66.621.2023");
        // the throttle page is HTTP 200 without rows: not a real "no results"
        let throttled = r#"<span id="ctl00_catalogBody_searchString">"USB\VID_0489"</span><span id="ctl00_catalogBody_searchThrottled">Too many search requests. Please wait a few minutes and try again.</span>"#;
        assert!(!search_complete(throttled));
        // a refused page is asked again; the scan goes on after it got through
        let page = |ok: bool| if ok { r#"<span id="ctl00_catalogBody_searchString">x</span>"#.to_string() } else { throttled.to_string() };
        let gate = Gate { quick: true, ..Default::default() };
        let n = std::cell::Cell::new(0);
        let r = get_with(|_| { n.set(n.get() + 1); Ok(page(n.get() == 3)) }, search_complete, &gate);
        assert!(r.is_ok() && n.get() == 3 && !gate.stopped());
        assert_eq!((gate.refused.load(AtOrd::SeqCst), gate.rescued.load(AtOrd::SeqCst), gate.in_row.load(AtOrd::SeqCst)), (2, 1, 0));
        // refused every time: gives up after the last try, the scan stops after 12 in a row
        assert!(get_with(|_| Ok(page(false)), search_complete, &gate).is_err());
        assert!(!gate.stopped() && gate.in_row.load(AtOrd::SeqCst) == TRIES.len());
        let n = std::cell::Cell::new(0);
        while get_with(|_| { n.set(n.get() + 1); Ok(page(false)) }, search_complete, &gate).is_err() && !gate.stopped() {}
        assert!(gate.stopped() && n.get() == REFUSED_IN_ROW - TRIES.len());
        assert_eq!(get_with(|_| Ok(page(true)), search_complete, &gate), Err(THROTTLED.to_string()));
        // a network error is tried twice, and never stops the scan
        let gate = Gate { quick: true, ..Default::default() };
        let n = std::cell::Cell::new(0);
        assert!(get_with(|_| { n.set(n.get() + 1); Err("connect".into()) }, search_complete, &gate).is_err());
        assert!(n.get() == 2 && !gate.stopped());
        assert!(search_complete(r#"<span id="ctl00_catalogBody_searchString">x</span>"#));
        assert!(detail_complete(DETAIL_HTML));
        assert_eq!(reg_date("6-3-2026"), "2026-06-03");
    }

    #[test]
    fn products_by_windows_version() {
        let w11 = win(26300, "26h2");
        assert!(product_fits("Windows 11 Client, version 24H2 and later, Servicing Drivers", &w11));
        assert!(product_fits("Windows 10, version 1903 and later, Servicing Drivers", &w11));
        assert!(product_fits("Windows 10 and later drivers, Windows 10 and later upgrade & servicing drivers", &w11));
        assert!(product_fits("Windows - Client, version 21H2 and later, Servicing Drivers", &w11));
        // 26H1 is build 28000 (new devices only), not this 26H2
        assert!(!product_fits("Windows 11 Client, version 26H1 and later, Servicing Drivers", &w11));
        assert!(product_fits("Windows 11 Client, version 26H2 and later, Servicing Drivers", &w11));
        assert!(!product_fits("Windows Server 2016 and Later Servicing Drivers", &w11));
        assert!(!product_fits("Windows 10 S and Later Servicing Drivers", &w11));
        assert!(!product_fits("Windows 8.1 and later drivers", &w11));
        let w10 = win(19045, "22h2");
        assert!(!product_fits("Windows 11 Client, version 22H2 and later, Servicing Drivers", &w10));
        assert!(product_fits("Windows 10, Vibranium and later, Servicing Drivers", &w10));
        assert!(product_fits("Windows 10 Anniversary Update and Later Servicing Drivers", &w10));
    }

    #[test]
    fn search_ids() {
        assert_eq!(base_id("pci\\ven_10ec&dev_8125&subsys_23141565&rev_0c"), "pci\\ven_10ec&dev_8125");
        assert_eq!(base_id("hdaudio\\func_01&ven_10ec&dev_1220&subsys_15658402&rev_1001"), "hdaudio\\func_01&ven_10ec&dev_1220");
        assert_eq!(base_id("usb\\vid_1532&pid_0099&rev_0200&mi_00"), "usb\\vid_1532&pid_0099");
        assert_eq!(base_id("acpi\\amdi0101"), "acpi\\amdi0101");
        let d = dev(&["pci\\ven_10ec&dev_8125&subsys_23141565&rev_0c", "pci\\ven_10ec&dev_8125&subsys_23141565"], None);
        assert_eq!(queries(&d), ["PCI\\VEN_10EC&DEV_8125&SUBSYS_23141565", "PCI\\VEN_10EC&DEV_8125"]);
        let u = dev(&["usb\\vid_0489&pid_e10a&rev_0001", "usb\\vid_0489&pid_e10a"], None);
        assert_eq!(queries(&u), ["USB\\VID_0489&PID_E10A"]);
    }

    fn dev(ids: &[&str], cur: Option<Current>) -> Dev {
        Dev { instance: "X".into(), name: "x".into(), class: "Net".into(), ids: ids.iter().map(|s| s.to_string()).collect(), hw: ids.len(), problem: 0, cur }
    }

    fn cur(version: &str, date: &str, matching: &str, inf: &str) -> Option<Current> {
        Some(Current { version: version.into(), date: date.into(), provider: "P".into(), matching: matching.into(), inf: inf.into() })
    }

    /// The IDs Windows gives the control interface of a WD external drive.
    const SES: &[&str] = &["usbstor\\otherwd______ses_device______2003", "usbstor\\otherwd______ses_device______", "usbstor\\otherwd______", "usbstor\\wd______ses_device______2"];

    #[test]
    fn an_external_drives_control_interface_is_looked_up() {
        let hw: Vec<String> = SES.iter().map(|s| s.to_string()).collect();
        assert!(wanted("USBSTOR\\OTHER&VEN_WD&PROD_SES_DEVICE&REV_2003\\0&1", "", &hw));
        // never the disk itself, on whatever bus
        for id in ["usbstor\\diskwd______my_passport_2626__2003", "scsi\\diskrog_____esd-s1c_________0___"] {
            let instance = if id.starts_with("scsi") { "SCSI\\DISK&VEN_ROG&PROD_ESD-S1C\\6&0" } else { "USBSTOR\\DISK&VEN_WD&PROD_MY_PASSPORT\\0&0" };
            assert!(!wanted(instance, "DiskDrive", &[id.to_string()]) && !wanted(instance, "", &[id.to_string()]), "{id}");
        }
        // packages list the ID without the revision, so that is what is searched for
        let d = Dev { problem: 28, ..dev(SES, None) };
        assert_eq!(queries(&d), ["USBSTOR\\OTHERWD______SES_DEVICE______"]);
        assert_eq!(verdict(&d, 1, "4.55.25.661", "2020-07-06"), Verdict::Offer("missing"));
    }

    /// Read-only: what the catalog has for the control interface of a WD external drive, which none of
    /// our PCs has (cargo test --lib live_catalog_ses -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_catalog_ses() {
        let (client, gate, os) = (Http::new().unwrap(), Gate::default(), os());
        let d = Dev { problem: 28, ..dev(SES, None) };
        let rows: Vec<Row> = queries(&d).iter().flat_map(|q| search(&client, q, &gate).unwrap().0).collect();
        let detail = |guid: &str| get(&client, &format!("{DETAIL}{guid}"), detail_complete, &gate).ok().map(|h| parse_detail(&h));
        let p = choose(&d, &rows, &HashMap::new(), &detail, &os).0.expect("a package");
        println!("{} rows; {} {} {} ({}) {} via {}", rows.len(), p.kind, p.det.provider, p.det.version, p.det.date, p.row.guid, p.hwid);
        assert_eq!((p.kind, p.hwid.as_str()), ("missing", SES[1]));
    }

    #[test]
    fn only_what_windows_would_pick_and_never_older() {
        // this PC's Bluetooth: generic driver matched by the class ID; Qualcomm's package lists the VID/PID
        let bt_ids = ["usb\\vid_0489&pid_e10a&rev_0001", "usb\\vid_0489&pid_e10a", "usb\\compat_vid_0489&class_e0&subclass_01&prot_01", "usb\\class_e0&subclass_01&prot_01"];
        let bt = dev(&bt_ids, cur("10.0.26100.10248", "2006-06-21", "usb\\class_e0&subclass_01&prot_01", "bth.inf"));
        assert_eq!(verdict(&bt, 1, "3.1.0.1647", "2026-01-21"), Verdict::Offer("generic"));
        // an ancient vendor package does not replace Windows' own driver
        assert_eq!(verdict(&bt, 1, "1.0.0.1", "2016-05-01"), Verdict::NotNewer);
        // this PC's RTL8125: Realtek's driver matched by the most specific ID
        let lan_ids = ["pci\\ven_10ec&dev_8125&subsys_23141565&rev_0c", "pci\\ven_10ec&dev_8125&subsys_23141565", "pci\\ven_10ec&dev_8125&rev_0c", "pci\\ven_10ec&dev_8125"];
        let lan = dev(&lan_ids, cur("1125.31.603.2026", "2026-06-03", "pci\\ven_10ec&dev_8125&subsys_23141565&rev_0c", "oem11.inf"));
        // the catalog's newest generic package matches only VEN/DEV: Windows keeps the current one
        assert_eq!(verdict(&lan, 3, "1125.32.0.1", "2026-09-01"), Verdict::WorseRank);
        // same match, newer: offered; older or same: not
        assert_eq!(verdict(&lan, 0, "1125.32.0.1", "2026-09-01"), Verdict::Offer("newer"));
        assert_eq!(verdict(&lan, 0, "1125.31.50.603", "2026-06-02"), Verdict::NotNewer);
        // a board maker's older package would win on rank: never offered (it would be a downgrade)
        let lan2 = dev(&lan_ids, cur("1125.31.603.2026", "2026-06-03", "pci\\ven_10ec&dev_8125", "oem11.inf"));
        assert_eq!(verdict(&lan2, 1, "1125.28.50.1224", "2025-12-23"), Verdict::NotNewer);
        // no driver at all
        let mut none = dev(&bt_ids, None);
        assert_eq!(verdict(&none, 1, "3.1.0.1647", "2026-01-21"), Verdict::Offer("missing"));
        none.cur = cur("1", "2020-01-01", "x", "oem1.inf");
        none.problem = 28;
        assert_eq!(verdict(&none, 1, "3.1.0.1647", "2026-01-21"), Verdict::Offer("missing"));
    }

    #[test]
    fn choose_takes_the_newest_package_that_lists_the_device() {
        let os = win(26300, "26h2");
        let bt_ids = ["usb\\vid_0489&pid_e10a&rev_0001", "usb\\vid_0489&pid_e10a", "usb\\class_e0&subclass_01&prot_01"];
        let bt = dev(&bt_ids, cur("10.0.26100.10248", "2006-06-21", "usb\\class_e0&subclass_01&prot_01", "bth.inf"));
        let row = |guid: &str, date: &str, ver: &str, products: &str| Row {
            guid: guid.into(),
            title: format!("Qualcomm Bluetooth ({ver})"),
            products: products.into(),
            class: "Drivers (Other Hardware)".into(),
            date: date.into(),
            version: ver.into(),
            size: 1,
        };
        let rows = vec![
            row("a", "2026-01-20", "3.1.0.1647", "Windows 11 Client, version 26H1 and later, Servicing Drivers"),
            row("b", "2025-10-15", "3.1.0.1571", "Windows 11 Client, version 24H2 and later, Servicing Drivers"),
            row("c", "2026-02-01", "9.9.9.9", "Windows 11 Client, version 24H2 and later, Servicing Drivers"),
        ];
        let detail = |g: &str| -> Option<Detail> {
            let hw = if g == "c" { "usb\\vid_0489&pid_ffff" } else { "usb\\vid_0489&pid_e10a" };
            Some(Detail { arch: "AMD64".into(), provider: "Qualcomm".into(), model: "BT".into(), version: String::new(), date: String::new(), hwids: vec![hw.into()] })
        };
        // "a" targets 26H1 only, "c" is for another device: "b" wins
        let p = choose(&bt, &rows, &HashMap::new(), &detail, &os).0.expect("a pick");
        assert_eq!(p.row.guid, "b");
        assert_eq!(p.kind, "generic");
        assert_eq!(p.hwid, "usb\\vid_0489&pid_e10a");
        assert_eq!(p.det.version, "3.1.0.1571");
    }

    /// The search list dates a package a day before its own date (Qualcomm's 1/20/2026 for
    /// 1/21/2026): a higher version from "a day earlier" than the installed one is still looked at.
    #[test]
    fn choose_allows_for_the_lists_day() {
        assert_eq!((day_before("2026-03-01", 2).as_str(), day_before("", 2).as_str()), ("2026-02-27", ""));
        let os = win(26300, "26h2");
        let id = "pci\\ven_8086&dev_2723";
        let d = dev(&[id], cur("10.1.1.44", "2026-01-21", id, "oem7.inf"));
        let detail = |_: &str| Some(Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "X".into(), version: String::new(), date: "2026-01-21".into(), hwids: vec![id.into()] });
        let pick = |date: &str, ver: &str| choose(&d, &[intel_row("a", date, ver)], &HashMap::new(), &detail, &os).0.map(|p| p.row.version);
        assert_eq!(pick("2026-01-20", "10.1.1.45").as_deref(), Some("10.1.1.45"));
        assert_eq!(pick("2026-01-20", "10.1.1.44"), None);
        assert_eq!(pick("2026-01-20", "10.1.1.43"), None);
        assert_eq!(pick("2026-01-10", "10.1.1.45"), None);
    }

    #[test]
    fn acpi_devices_are_searched_by_the_old_id_form() {
        // AMD I2C controller on the 8700G: driver packages list ACPI\AMDI0010
        let mut d = dev(&["acpi\\ven_amdi&dev_0010", "acpi\\amdi0010", "*amdi0010", "acpi\\amdi0010", "amdi0010"], None);
        d.hw = 3;
        assert_eq!(queries(&d), vec!["ACPI\\VEN_AMDI&DEV_0010".to_string(), "ACPI\\AMDI0010".to_string()]);
        assert_eq!(company("Intel Corporation"), "intel");
        assert_eq!(company("MediaTek, Inc."), company("Mediatek Inc."));
        assert_eq!(company("Realtek Semiconductor Corp."), "realtek");
    }

    fn intel_row(guid: &str, date: &str, ver: &str) -> Row {
        Row {
            guid: guid.into(),
            title: format!("Intel Net Driver Update ({ver})"),
            products: "Windows 11 Client, version 24H2 and later, Servicing Drivers".into(),
            class: "Drivers (Networking)".into(),
            date: date.into(),
            version: ver.into(),
            size: 1,
        }
    }

    #[test]
    fn cut_off_id_lists_and_other_makers_only() {
        let os = win(26300, "26h2");
        // an Intel AX200 on a board, Intel's own driver matched by the board-specific ID
        let ids = ["pci\\ven_8086&dev_2723&subsys_00848086&rev_1a", "pci\\ven_8086&dev_2723&subsys_00848086", "pci\\ven_8086&dev_2723&rev_1a", "pci\\ven_8086&dev_2723"];
        let mut wifi = dev(&ids, cur("23.150.0.4", "2025-06-11", "pci\\ven_8086&dev_2723&subsys_00848086", "oem7.inf"));
        wifi.cur.as_mut().unwrap().provider = "Intel".into();
        // the catalog shows only the first 300 of the package's IDs, none of them this card's
        let cut: Vec<String> = (0..300).map(|i| format!("pci\\ven_8086&dev_7740&subsys_{i:04x}8086")).collect();
        let detail = |hw: Vec<String>| move |_: &str| Some(Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "Wi-Fi".into(), version: String::new(), date: String::new(), hwids: hw.clone() });
        let rows = vec![intel_row("a", "2026-02-11", "24.20.2.1")];
        // found by searching the card's board-specific ID: it lists that ID
        let hits = HashMap::from([("a".to_string(), 1usize)]);
        let (p, lag) = choose(&wifi, &rows, &hits, &detail(cut.clone()), &os);
        let p = p.expect("a pick");
        assert_eq!((p.kind, p.hwid.as_str(), p.det.version.as_str()), ("newer", ids[1], "24.20.2.1"));
        assert!(lag.is_none());
        // not found that way: unknown, so nothing (and no "other makers only" claim)
        assert_eq!(choose(&wifi, &rows, &HashMap::new(), &detail(cut), &os).0.map(|p| p.kind), None);
        // a complete list for another maker's card: nothing to install, but the lag is reported
        let (p, lag) = choose(&wifi, &rows, &hits, &detail(vec!["pci\\ven_8086&dev_2723&subsys_00a08086".into()]), &os);
        assert!(p.is_none());
        let lag = lag.expect("a lag note");
        assert_eq!((lag.version.as_str(), lag.date.as_str(), lag.provider.as_str()), ("24.20.2.1", "2026-02-11", "Intel"));
    }

    #[test]
    fn cut_off_searches_and_narrowing_words() {
        let page = r#"<span id="ctl00_catalogBody_searchString">x</span><div id="ctl00_catalogBody_moreResults" class="moreReults" role="status"><span id="ctl00_catalogBody_textMoreResults">Your search resulted in over 1000 matching updates.</span></div>"#;
        assert!(truncated(page));
        let gone = r#"<div id="ctl00_catalogBody_thanksNoUpdate" class="textTopTitlePadding"><span id="ctl00_catalogBody_textNoUpdate">The update requested could not be found.</span></div>"#;
        assert!(detail_complete(gone) && withdrawn(gone) && !detail_complete("<html>Too many search requests</html>"));
        assert!(parse_detail(gone).hwids.is_empty());
        assert!(!truncated(r#"<span id="ctl00_catalogBody_searchString">x</span><div id="numberOfUpdates">1 - 4 of 4 (page 1 of 1)</div>"#));
        let terms = |b: u32| narrow_terms(&win(b, ""));
        assert_eq!(terms(26340), ["25H2", "24H2"]);
        assert_eq!(terms(26200), ["25H2", "24H2"]);
        assert_eq!(terms(26100), ["24H2", "23H2"]);
        assert_eq!(terms(22631), ["23H2", "22H2"]);
        assert_eq!(terms(22000), ["21H2"]);
        assert_eq!(terms(28000), ["26H1", "25H2"]);
        assert_eq!(terms(19045), ["Vibranium", "1809"]);
        assert_eq!(terms(17763), ["1809"]);
    }

    /// Intel Wi-Fi 24.90.0.3 in the catalog: four updates, same title, size and products, each with
    /// its own slice of 893 hardware IDs; only the third lists this laptop's Killer AX1675x.
    #[test]
    fn packages_split_into_slices_of_ids() {
        let os = win(26340, "25h2");
        let ids = ["pci\\ven_8086&dev_2725&subsys_16741a56&rev_1a", "pci\\ven_8086&dev_2725&subsys_16741a56", "pci\\ven_8086&dev_2725&rev_1a", "pci\\ven_8086&dev_2725"];
        let mut wifi = dev(&ids, cur("24.40.0.4", "2026-04-12", "pci\\ven_8086&dev_2725&subsys_16741a56", "oem41.inf"));
        wifi.cur.as_mut().unwrap().provider = "Intel".into();
        let slice = |n: usize, k: usize| -> Vec<String> { (0..n).map(|i| format!("pci\\ven_8086&dev_7af0&subsys_{:04x}{:04x}", k, i)).collect() };
        let mut third = slice(236, 3);
        third.push(ids[1].into());
        let lists: HashMap<String, Vec<String>> = HashMap::from([("s1".into(), slice(56, 1)), ("s2".into(), slice(300, 2)), ("s3".into(), third), ("s4".into(), slice(300, 4))]);
        let looked = std::cell::RefCell::new(Vec::new());
        let detail = |g: &str| {
            looked.borrow_mut().push(g.to_string());
            Some(Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "Wi-Fi".into(), version: "24.90.0.3".into(), date: "2026-10-25".into(), hwids: lists.get(g).cloned().unwrap_or_default() })
        };
        let rows: Vec<Row> = ["s1", "s2", "s3", "s4"].iter().map(|g| intel_row(g, "2026-10-24", "24.90.0.3")).collect();
        // found by the chip ID only: the updates are looked at one by one until one lists the card
        let (p, lag) = choose(&wifi, &rows, &HashMap::new(), &detail, &os);
        let p = p.expect("a pick");
        assert_eq!((p.kind, p.row.guid.as_str(), p.hwid.as_str()), ("newer", "s3", ids[1]));
        assert!(lag.is_none());
        assert_eq!(*looked.borrow(), ["s1", "s2", "s3"]);
        // the board-specific search found the third: it is the first one looked at
        looked.borrow_mut().clear();
        let (p, _) = choose(&wifi, &rows, &HashMap::from([("s3".to_string(), 1usize)]), &detail, &os);
        assert_eq!(p.map(|p| p.row.guid), Some("s3".to_string()));
        assert_eq!(*looked.borrow(), ["s3"]);
        // more slices than are looked at, none listing the card so far: no "other makers only" claim
        let many: Vec<Row> = (1..=6).map(|i| intel_row(&format!("t{i}"), "2026-10-24", "24.90.0.3")).collect();
        let other = |_: &str| Some(Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "Wi-Fi".into(), version: "24.90.0.3".into(), date: "2026-10-25".into(), hwids: slice(10, 9).into_iter().chain([format!("x{}", looked.borrow().len())]).collect() });
        looked.borrow_mut().clear();
        let (p, lag) = choose(&wifi, &many, &HashMap::new(), &|g: &str| { looked.borrow_mut().push(g.into()); other(g) }, &os);
        assert!(p.is_none() && lag.is_none());
        assert_eq!(looked.borrow().len(), SIBLINGS);
        // copies of one list for other Windows versions: one look, and then it is "other makers only"
        let copies: Vec<Row> = ["22H2", "24H2", "25H2"].iter().enumerate().map(|(i, v)| Row { products: format!("Windows 11 Client, version {v} and later, Servicing Drivers"), ..intel_row(&format!("c{i}"), "2026-10-24", "24.90.0.3") }).collect();
        looked.borrow_mut().clear();
        let same = |g: &str| { looked.borrow_mut().push(g.into()); Some(Detail { arch: "AMD64".into(), provider: "Intel".into(), model: "Wi-Fi".into(), version: "24.90.0.3".into(), date: "2026-10-25".into(), hwids: slice(10, 9) }) };
        let (p, lag) = choose(&wifi, &copies, &HashMap::new(), &same, &os);
        assert!(p.is_none());
        assert_eq!(lag.map(|l| l.version), Some("24.90.0.3".to_string()));
        assert_eq!(looked.borrow().len(), 1);
    }

    #[test]
    fn inf_driver_version() {
        assert_eq!(inf_version("[Version]\r\nSignature=\"$WINDOWS NT$\"\r\nDriverVer = 01/21/2026,3.1.0.1647 ; comment\r\n"), "3.1.0.1647");
    }

    /// Read-only: why each device of this PC gets (or doesn't get) a catalog driver: what it runs now,
    /// the newest catalog packages for its IDs and where each one drops out
    /// (cargo test --lib live_catalog_explain -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_catalog_explain() {
        let os = os();
        let client = Http::new().unwrap();
        let stop = Gate::default();
        // RIGWISE_EXPLAIN_SKIP: devices to skip (to continue after the catalog throttled a run),
        // RIGWISE_EXPLAIN_TOP: candidates per device (default 4); one request a second
        let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (skip, top) = (env("RIGWISE_EXPLAIN_SKIP", 0), env("RIGWISE_EXPLAIN_TOP", 4));
        let pace = || std::thread::sleep(Duration::from_millis(1000));
        // RIGWISE_EXPLAIN_ONLY: only devices whose instance ID contains this text
        let only = std::env::var("RIGWISE_EXPLAIN_ONLY").unwrap_or_default().to_uppercase();
        // RIGWISE_EXPLAIN_AS="24.40.0.4,2026-04-12": pretend the devices run this driver version (date)
        let pretend = std::env::var("RIGWISE_EXPLAIN_AS").unwrap_or_default();
        for mut d in devices().unwrap().into_iter().filter(|d| d.instance.contains(&only)).skip(skip) {
            if let (Some((v, date)), Some(c)) = (pretend.split_once(','), d.cur.as_mut()) {
                (c.version, c.date) = (v.into(), date.into());
            }
            let c = d.cur.as_ref();
            println!("== {} [{}] class {} problem {}", d.name, d.instance, d.class, d.problem);
            println!("   ids {:?}", d.ids.iter().take(6).collect::<Vec<_>>());
            if let Some(c) = c {
                let rank = d.ids.iter().position(|i| *i == c.matching);
                println!("   now {} {} ({}) inf {} matching {} (rank {:?})", c.provider, c.version, c.date, c.inf, c.matching, rank);
            }
            let mut rows = vec![];
            let mut board = HashMap::new();
            for q in queries(&d) {
                // as `scan`: a cut-off search again with this Windows version, the one before only if that finds nothing
                let terms = narrow_terms(&os);
                let mut more = vec![q.clone()];
                let mut k = 0;
                while k < more.len() {
                    let x = more[k].clone();
                    k += 1;
                    pace();
                    let h = get(&client, &format!("{SEARCH}{}", drivers::url_encode(&x)), search_complete, &stop).unwrap_or_default();
                    let r = parse_rows(&h);
                    let newest = r.iter().map(|r| r.date.as_str()).max().unwrap_or("");
                    println!("   query {x}: {} rows{}, newest {newest}", r.len(), if truncated(&h) { " (cut off at 1000)" } else { "" });
                    if (k == 1 && truncated(&h)) || (k == 2 && r.is_empty()) {
                        if let Some(t) = terms.get(k - 1) {
                            more.push(format!("{q} {t}"));
                        }
                    }
                    if let Some(k) = d.ids.iter().position(|id| id.eq_ignore_ascii_case(&q)).filter(|_| q.contains("SUBSYS_")) {
                        for x in &r {
                            board.entry(x.guid.clone()).or_insert(k);
                        }
                    }
                    rows.extend(r);
                }
            }
            if !stop.stopped() {
                let (p, lag) = choose(&d, &rows, &board, &|g: &str| { pace(); get(&client, &format!("{DETAIL}{g}"), detail_complete, &stop).ok().map(|h| parse_detail(&h)) }, &os);
                println!("   => {}", p.map(|p| format!("{} {} ({}) {} via {}", p.kind, p.det.version, p.det.date, p.row.guid, p.hwid)).unwrap_or_else(|| "nothing to offer".into()));
                if let Some(l) = lag {
                    println!("   => newer for other makers only: {} {} ({})", l.provider, l.version, l.date);
                }
            }
            let mut seen = HashSet::new();
            let mut cands: Vec<&Row> = rows.iter().filter(|r| r.class.to_lowercase().starts_with("drivers") && seen.insert((r.title.clone(), r.size))).collect();
            cands.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| ver_cmp(&b.version, &a.version)));
            for r in cands.iter().take(top) {
                let fits = product_fits(&r.products, &os);
                pace();
                let det = get(&client, &format!("{DETAIL}{}", r.guid), detail_complete, &stop).ok().map(|h| parse_detail(&h));
                let rank = det.as_ref().and_then(|x| d.ids.iter().position(|id| x.hwids.contains(id)));
                let v = rank.map(|k| format!("{:?}", verdict(&d, k, &r.version, &r.date))).unwrap_or_else(|| "lists none of the device's IDs".into());
                println!("   - {} | {} ({}) | fits {} | {} | {}", r.title, r.version, r.date, fits, r.products, v);
                if rank.is_none() {
                    if let Some(x) = &det {
                        println!("       its ids: {:?}", x.hwids.iter().filter(|h| h.contains(&base_id(&d.ids[0]))).take(4).collect::<Vec<_>>());
                    }
                }
            }
            if stop.stopped() {
                println!("throttled, stopping");
                break;
            }
        }
    }

    /// Read-only: the BIOS lookup alone, one search and up to 6 detail pages, plus one search for the
    /// MSI laptop firmware the tests use (cargo test --lib live_catalog_firmware -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_catalog_firmware() {
        let client = Http::new().unwrap();
        let gate = Gate::default();
        let detail = |guid: &str| -> Option<Detail> { get(&client, &format!("{DETAIL}{guid}"), detail_complete, &gate).ok().map(|h| parse_detail(&h)).filter(|d| !d.hwids.is_empty()) };
        println!("ESRT {:?}", crate::bios::esrt_system());
        println!("{:#?}", firmware_offer(&client, &gate, &detail, &os()));
        let (rows, _) = search(&client, "1822d7f8-3d5a-40c2-b6fe-2f53ac7d1d66", &gate).unwrap();
        println!("MSI MS-15M4 firmware rows by GUID: {}", rows.len());
        assert!(rows.iter().any(|r| r.guid == "44fc82e6-3da9-4805-9878-f8be0211781f"));
    }

    /// Read-only: what Windows ranks first among the drivers on this PC for each device the catalog
    /// scan looks at, and which device would get a "switch to the better driver on this PC" offer.
    #[test]
    #[ignore]
    fn live_store_drivers() {
        let t = std::time::Instant::now();
        let devs = devices().unwrap();
        for d in &devs {
            let Some(store) = store_drivers(&d.instance, &d.ids) else {
                println!("{} ({}): no list", d.name, d.instance);
                continue;
            };
            let best = store.iter().min_by(|a, b| win_cmp(a, b));
            let cur = d.cur.as_ref().map(|c| format!("{} {} [{}]", c.inf, c.version, c.date)).unwrap_or_default();
            println!("{} [{}] | runs {} | {} drivers, best {:?}", d.name, d.class, cur, store.len(), best.map(|b| format!("{} ({}) {} {} [{}] rank {:08X} pos {}", b.inf, inf_class(&b.inf).unwrap_or_default(), b.provider, b.version, b.date, b.rank, b.pos)));
            if let Some(s) = d.cur.as_ref().and_then(|c| switch_to(&store, c)) {
                println!("   -> switch to {} {} {} [{}]", s.inf, s.provider, s.version, s.date);
            }
            if d.name.contains("High Definition Audio") {
                for s in &store {
                    println!("   {} {} {} [{}] rank {:08X} pos {}", s.inf, s.provider, s.version, s.date, s.rank, s.pos);
                }
            }
        }
        println!("{} devices in {:?}", devs.len(), t.elapsed());
    }

    /// Read-only: looks this PC's devices up in the catalog (cargo test --lib live_catalog -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_catalog() {
        let t = std::time::Instant::now();
        let r = scan(&[], &Reporter::silent("catdrv"));
        println!("devices {} failed {} error {:?} in {:.1}s", r.devices, r.failed, r.error, t.elapsed().as_secs_f64());
        println!("CATALOG_JSON {}", serde_json::to_string(&r).unwrap_or_default());
        let t = std::time::Instant::now();
        let again = scan(&[], &Reporter::silent("catdrv"));
        println!("second scan (cached): {} drivers, failed {} in {:.1}s", again.drivers.len(), again.failed, t.elapsed().as_secs_f64());
        for d in &r.drivers {
            println!("{} | {} | {} {} ({}) {} | hwid {} | {}", d.kind, d.category, d.provider, d.version, d.date, d.size_text, d.hwid, d.guid);
            for x in &d.devices {
                println!("    {} [{}] now: {}", x.name, x.instance, x.current);
            }
        }
    }

    /// Looks into packages for real, past the cache: RIGWISE_PEEK="<guid>;<guid>". Downloads them (up
    /// to `PEEK_MAX` in a scan), installs nothing, leaves nothing behind.
    #[test]
    #[ignore]
    fn live_peek() {
        let c = drivers::http().unwrap();
        for guid in std::env::var("RIGWISE_PEEK").expect("RIGWISE_PEEK").split(';') {
            let known = cache().lock().unwrap().peeks.remove(guid);
            let t = std::time::Instant::now();
            println!("{guid}: {:?} in {:.1}s (remembered: {:?})", peek_package(&c, guid, false), t.elapsed().as_secs_f64(), known.map(|k| k.1));
        }
    }

    /// Download and check every package the scan finds, without installing anything
    /// (cargo test --lib live_catalog_prepare -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_catalog_prepare() {
        let rep = Reporter::silent("catdrv");
        let s = crate::settings::load();
        for d in scan(&[], &rep).drivers {
            let mut r = ItemResult { id: d.guid.clone(), name: d.model.clone(), ..Default::default() };
            let got = prepare(&d, &s, &rep, &mut r);
            println!("{} {} -> {}", d.model, d.version, if got.is_some() { "ready to install" } else { "refused" });
            for c in &r.checks {
                println!("    {c}");
            }
            if !r.message.is_empty() {
                println!("    message: {}", r.message);
            }
            if let Some((dir, files)) = got {
                let mut infs = Vec::new();
                inf_files(&files, &mut infs);
                for p in &infs {
                    println!("    {} DriverVer {}", p.file_name().unwrap().to_string_lossy(), inf_version(&read_inf(p)));
                }
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
}
