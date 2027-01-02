//! Drivers: Windows Update (Microsoft-certified drivers for every device class — network,
//! Wi-Fi, Bluetooth, audio, chipset, Intel ME, USB, storage, firmware, graphics), NVIDIA's own
//! driver service for GeForce/RTX cards, and an inventory of the important devices by category.

use serde::Serialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::apps::ItemResult;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::system::{self, var_str, wmi_date, wmi_rows, Gpu, ProblemDevice};
use crate::intelcat;
use crate::vendortools;
use crate::util::{self, fmt_size, log, sub_dir};
use crate::trust;
use crate::verify::{self, SigState};
use crate::wu::{self, WinUpdate};

#[derive(Serialize, Clone, Debug, Default)]
pub struct DriverUpdate {
    pub id: String,
    pub title: String,
    pub maker: String,
    pub class: String,
    pub category: String,
    pub date: String,
    pub size: u64,
    pub size_text: String,
    /// every device it is for already runs a newer driver (`current`, for display): Windows Update
    /// ranks a package that names this exact PC above the chip maker's newer one, so after a
    /// driver from the chip maker's own tool or site it keeps offering the older one. Installing
    /// it would downgrade: not ticked, not counted.
    pub older: bool,
    pub current: String,
    /// the device it is for isn't in the PC now (unplugged, or switched off in the BIOS): its name.
    /// Windows Update offers drivers for devices it only has a record of. Not ticked, not counted.
    pub absent: String,
    /// the maker's own newer driver for every device it is for, offered on this page too ("" = none):
    /// AMD's Adrenalin package beside Windows Update's AMD display driver. Not ticked, not counted.
    pub instead: String,
    pub instead_date: String,
    /// the hardware ID it is offered for (lower case), for the catalog scan
    #[serde(skip)]
    pub hwid: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct GpuStatus {
    pub name: String,
    pub vendor: String,
    pub installed: String,
    pub latest: String,
    pub update_available: bool,
    pub download_url: String,
    pub details_url: String,
    pub release_date: String,
    pub driver_name: String,
    pub note: String,
    /// the maker's newest version couldn't be read this time (NVIDIA's service, AMD's page, Intel's
    /// catalog): "no newer driver" is then not known
    pub lookup_failed: bool,
    /// the Intel or AMD offer RigWise can install for this card (`Offer.instance` / `Offer.id`), for the
    /// button on the card itself; "" = none
    pub install: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Device {
    pub name: String,
    pub provider: String,
    pub version: String,
    pub date: String,
    pub years: u32,
    pub inbox: bool,
    /// brand from the USB vendor id, "" if unknown
    pub vendor: String,
    /// "VID:PID" for USB/Bluetooth devices
    pub ids: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DeviceGroup {
    pub key: String,
    pub name: String,
    pub hint: String,
    pub devices: Vec<Device>,
    pub updates: usize,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct VendorLink {
    pub label: String,
    pub reason: String,
    pub url: String,
    /// A vendor tool that checks for the newest drivers itself (vendortools.rs), or "".
    pub tool: String,
    /// The tool is installed; `version` when Apps & features lists one.
    pub installed: bool,
    pub version: String,
    pub can_open: bool,
    pub can_install: bool,
    /// model to type into the site's search box ("" = none)
    pub search: String,
    /// Newer drivers for this maker's devices (Intel: from its own driver catalog, `intelcat`).
    pub found: Vec<VendorFound>,
    /// What that lookup says ("" = no lookup).
    pub checked: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct VendorFound {
    /// "Intel(R) UHD Graphics：32.0.101.7092 → 32.0.101.7095"
    pub text: String,
    /// package name and release date
    pub package: String,
    /// the maker's download page for it
    pub url: String,
    /// the device's PnP instance id (Intel: the install button sends it)
    pub id: String,
    /// RigWise can download and install it itself
    pub can_install: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DriverScan {
    pub wu_drivers: Vec<DriverUpdate>,
    pub wu_error: String,
    /// Windows Update answered, but part of its search failed: its lists may be short
    pub wu_partial: bool,
    pub system_updates: Vec<WinUpdate>,
    /// installed updates that take effect after the next restart
    pub pending_restart: Vec<String>,
    pub gpus: Vec<GpuStatus>,
    pub problem_devices: Vec<ProblemDevice>,
    pub groups: Vec<DeviceGroup>,
    /// per-device "where and what to download" for third-party drivers and apps
    pub guides: Vec<crate::guide::DeviceGuide>,
    pub vendor_links: Vec<VendorLink>,
    pub board: String,
    /// newer drivers in Intel's own catalog (the install command takes them from here, never
    /// from what the window sends)
    pub intel_offers: Vec<intelcat::Offer>,
    /// a newer AMD chipset package from amd.com (amddrv.rs), same rule
    pub amd_offers: Vec<crate::amddrv::Offer>,
    /// the BIOS card (bios.rs)
    pub bios: Option<crate::bios::BiosStatus>,
    /// the hardware read's BIOS part judged again, when this scan learnt the running BIOS's AGESA
    /// from the maker's notes (`bios::refresh_noted`); the window replaces its copy with it
    pub firmware: Option<crate::bios::Firmware>,
    /// the makers' lookups that failed this time (Windows Update's search is `wu_error`): the
    /// overview mustn't say "all drivers are current" while one of them is missing
    pub incomplete: Vec<String>,
    /// Windows' hardware queries (WMI) failed, so the graphics cards or devices above are missing,
    /// not absent: named in `incomplete` too
    pub devices_unread: bool,
    /// What is missing is missing because of the connection (or Windows Update answered only in
    /// part): the window looks again by itself in a few minutes. The 8700G's makers' sites and
    /// Windows Update stayed unread until somebody pressed the button (2026-12-23).
    pub again: bool,
    /// what the makers' cards offer, by device: the Update Catalog's answer comes later and is held
    /// against it (`mark_catalog`)
    #[serde(skip)]
    pub(crate) maker_new: Vec<MakerNew>,
}

// ------------------------------------------------------------------ device categories

pub const GROUPS: &[(&str, &str, &str)] = &[
    ("gpu", tk!("显卡（独显 / 核显）"), tk!("显卡驱动看上面的“显卡”卡片；核显驱动由 Windows 更新或 Intel/AMD 官方工具提供")),
    ("ethernet", tk!("有线网卡"), tk!("Intel/Realtek 网卡驱动：Windows 更新有认证版，最新版在主板官网或芯片厂商官网")),
    ("wifi", tk!("无线网卡"), tk!("无线网卡和蓝牙通常是同一块卡，驱动要一起更新")),
    ("bluetooth", tk!("蓝牙（含已配对的耳机、手柄）"), tk!("蓝牙耳机、手柄等配对设备用 Windows 自带驱动；蓝牙芯片驱动随无线网卡一起更新")),
    ("audio", tk!("声卡 / 耳机 / USB 音频"), tk!("耳机和 USB 声卡大多免驱；主板声卡驱动建议用主板官网的版本（带音效软件）")),
    ("chipset", tk!("芯片组 / 主板设备"), tk!("芯片组驱动以主板官网或 Intel/AMD 官网为准")),
    ("me", tk!("Intel 管理引擎（ME）"), tk!("ME 驱动和固件请用主板/整机官网的版本，固件要和 BIOS 配套")),
    ("usb", tk!("USB / 雷电控制器"), tk!("USB 3.x/USB4/雷电控制器：Windows 自带驱动即可；雷电固件在主板/整机官网")),
    ("storage", tk!("存储控制器（NVMe / SATA / RAID）"), tk!("NVMe 用 Windows 自带的 stornvme 驱动通常最稳；Intel VMD/RST、AMD RAID 用主板官网的驱动")),
    ("disk", tk!("硬盘 / SSD / U 盘 / 移动硬盘"), tk!("硬盘本身用 Windows 自带驱动；要关心的是固件和健康，见“硬盘健康”页")),
    ("usbdev", tk!("USB 外接设备（硬盘盒 / Hub / 读卡器等）"), tk!("U 盘、硬盘盒、Hub 都用 Windows 自带驱动；硬盘盒芯片（ASMedia/JMicron/Realtek）的固件在硬盘盒品牌官网")),
    ("hid", tk!("鼠标 / 键盘 / 手柄 / 游戏外设"), tk!("基础功能用 Windows 自带驱动；宏、灯光、DPI、固件需要品牌软件（见下方链接）")),
    ("power", tk!("电源 / UPS / 电池"), tk!("带 USB 接口的电源（如海盗船/华硕雷神）和 UPS 的监控需要品牌软件")),
    ("monitor", tk!("显示器"), tk!("显示器一般不需要驱动；色彩配置文件（ICC）在显示器官网")),
    ("camera", tk!("摄像头"), ""),
    ("firmware", tk!("固件（BIOS / UEFI）"), tk!("BIOS 只建议从主板/整机官网更新，更新时别断电")),
    ("other", tk!("其他（指纹 / 读卡器 / 传感器等）"), ""),
];

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

/// The group of the device a Windows Update driver is offered for. Windows Update gives many drivers
/// the class "OtherHardware": on the BD790i (2026-12-18) Intel's Bluetooth driver 24.90.0.3 and
/// ASUS's mouse driver landed in 其他 and made that group say "2 个更新" beside the PSP and the TPM.
/// The hardware ID the offer is for names the device itself; the class decides only when no present
/// device has that ID.
fn wu_group(x: &wu::DriverUpdate, raw: &[crate::guide::RawDevice]) -> &'static str {
    let hw = x.hwid.to_uppercase();
    let dev = if hw.is_empty() { None } else { raw.iter().find(|d| hwid_matches(&d.dev_id, &hw)) };
    dev.and_then(|d| category(&d.class, &d.name))
        .or_else(|| category(&x.class, &x.title))
        // Windows Update's own classes: "Video" for display drivers; an audio effect (APO) is
        // "OtherHardware" with a software-component ID (9800X3D, 2026-12-20: Microsoft's Voice
        // Clarity APO, SWC\VEN_MSFT&AUDIO_EFFECTPACK_VOICECLARITY)
        .or_else(|| x.class.eq_ignore_ascii_case("video").then_some("gpu"))
        .or_else(|| has(&format!("{} {}", x.title, x.hwid).to_lowercase(), &["audioprocessingobject", "audio_effect"]).then_some("audio"))
        .unwrap_or("other")
}

impl DriverUpdate {
    /// Worth installing: ticked by default and counted (firmware is judged apart by the window).
    pub fn counts(&self) -> bool {
        !self.older && self.absent.is_empty() && self.instead.is_empty()
    }
}

/// The maker's own newer driver for one device, offered on the driver page beside Windows Update's:
/// a graphics card's (NVIDIA, Adrenalin, Intel) or a device in Intel's catalog.
#[derive(Clone, Debug, Default)]
pub(crate) struct MakerNew {
    /// PnP instance id, upper case
    instance: String,
    version: String,
    /// release date, YYYY-MM-DD (another form never matches)
    date: String,
}

/// The device a Windows Update offer is for, when that device isn't in the PC now: no present
/// device has the offer's hardware ID among its hardware and compatible IDs, and one Windows only
/// has a record of does. None when a present device has it, and when no device has it at all.
fn absent_device<'a>(hwid: &str, known: &'a [system::KnownDevice]) -> Option<&'a system::KnownDevice> {
    let h = hwid.to_lowercase();
    if h.is_empty() || known.iter().any(|d| d.present && d.ids.contains(&h)) {
        return None;
    }
    known.iter().find(|d| !d.present && d.ids.contains(&h))
}

/// The maker's own driver that makes a Windows Update offer needless: every present device the
/// offer is for gets a newer driver from its maker on this page, released on or after the offer's
/// INF date, and the offer is of the device's own setup class (a component or extension package
/// adds to the device's driver; the maker's package doesn't necessarily replace it). AMD dates its
/// driver days before the release (26.12.1: driver 2026-12-12, amd.com 2026-12-16), so Windows
/// Update's copy of the same release counts as not newer. On the 9800X3D (2026-12-20) Windows
/// Update offered AMD's display driver 32.0.31044.16 (735 MB) for the RX 9070 XT, ticked, while
/// the AMD card above it offered Adrenalin 26.12.1 for the same card.
fn maker_instead<'a>(o: &wu::DriverUpdate, known: &[system::KnownDevice], maker: &'a [MakerNew]) -> Option<&'a MakerNew> {
    let (h, cls) = (o.hwid.to_lowercase(), o.class.to_lowercase());
    let offer = ymd(&o.date)?;
    if h.is_empty() || cls.is_empty() {
        return None;
    }
    let mut first = None;
    for d in known.iter().filter(|d| d.present && d.ids.contains(&h)) {
        match crate::catdrv::offer_class(&cls, &d.class) {
            crate::catdrv::OfferClass::Same => {}
            crate::catdrv::OfferClass::Unknown if !crate::catdrv::adds_to_a_driver(&o.title) => {}
            _ => return None,
        }
        let m = maker.iter().find(|m| m.instance == d.id && ymd(&m.date).is_some_and(|r| r >= offer))?;
        first.get_or_insert(m);
    }
    first
}

/// The same for the Update Catalog's packages: one whose every device gets a driver from its maker's
/// card on this page, released on or after the package, stays listed but starts unticked and isn't
/// counted. For an Arc B580 the page offered Intel's 32.0.101.9261 of 2026-12-11 and, ticked below it,
/// the catalog's 32.0.101.8509 of February, and the owner took RigWise's offer for an old one (9950X /
/// COLORFUL X870E, 2026-12-25). A driver that is on the PC already ("store") is never ticked and downloads
/// nothing: left alone.
/// The display audio beside a card is a device of its own, which Intel's catalog doesn't name (646 IDs, all of
/// them graphics), but Intel's graphics package brings its driver too: after 9261 both audio devices there ran
/// 9261. Its package in the catalog is the whole graphics package once more: on an i3-12100 with an Arc A770 on
/// a slow line (2026-12-31) 691 MB, ticked below Intel's own offer, held everything else up for hours. So when every
/// Intel graphics in the PC has a driver of Intel's on this page that isn't older, it counts as covered.
pub(crate) fn mark_catalog(scan: &mut crate::catdrv::CatalogScan, maker: &[MakerNew], gpus: &[GpuStatus]) {
    for x in scan.drivers.iter_mut().filter(|x| x.kind != "store" && !x.devices.is_empty()) {
        let Some(package) = ymd(&x.date) else { continue };
        let newer = |d: &crate::catdrv::CatDevice| maker.iter().find(|m| m.instance.eq_ignore_ascii_case(&d.instance) && ymd(&m.date).is_some_and(|r| r >= package));
        let mut intel = gpus.iter().filter(|g| g.vendor == "intel").peekable();
        let first = intel.peek().map(|g| (g.latest.clone(), g.release_date.clone()));
        let graphics = first.filter(|_| intel.all(|g| g.update_available && ymd(&g.release_date).is_some_and(|r| r >= package)));
        // (version, date) of the maker's driver that covers a device
        let covered = |d: &crate::catdrv::CatDevice| {
            newer(d).map(|m| (m.version.clone(), m.date.clone())).or_else(|| graphics.clone().filter(|_| intel_display_audio(&d.instance)))
        };
        let all: Option<Vec<(String, String)>> = x.devices.iter().map(covered).collect();
        if let Some((version, date)) = all.and_then(|v| v.into_iter().next()) {
            log(&format!("  the catalog's {} {} ({}) for {}: the maker's {version} ({date}) is offered for it too", x.model, x.version, x.date, x.devices[0].name));
            (x.instead, x.instead_date) = (version, date);
        }
    }
    let drivers = &scan.drivers;
    scan.lagging.retain(|l| !answered(l, drivers, maker));
}

/// The sound a graphics chip of Intel's sends to the monitor: Intel makes no other HD Audio codecs.
fn intel_display_audio(instance: &str) -> bool {
    let i = instance.to_uppercase();
    i.starts_with("HDAUDIO\\") && i.contains("VEN_8086&")
}

/// "The chip maker has a newer one, but not for this PC" is no news about a device this page has a driver for
/// that is at least as new: the maker's own on its card, or a package of the same maker in the list right above.
/// That one goes by the device's name, because the user sees nothing else: on the COLORFUL X870E (2026-12-25)
/// the page said that Intel's 8509 for “HD Audio Driver for Display Audio” can't be installed here and offered
/// 8509 for a device of that very name (its parent, on the same INF), and that the B580's newest is 8132 below a card with Intel's 9261.
fn answered(l: &crate::catdrv::CatLag, drivers: &[crate::catdrv::CatalogDriver], maker: &[MakerNew]) -> bool {
    let (word, said) = (|s: &str| s.split_whitespace().next().unwrap_or("").to_lowercase(), ymd(&l.date));
    said.is_some_and(|said| maker.iter().any(|m| m.instance.eq_ignore_ascii_case(&l.instance) && ymd(&m.date).is_some_and(|r| r >= said)))
        || drivers.iter().any(|x| {
            word(&x.provider) == word(&l.provider)
                && crate::catdrv::ver_cmp(&x.version, &l.version) != std::cmp::Ordering::Less
                && x.devices.iter().any(|d| d.instance.eq_ignore_ascii_case(&l.instance) || d.name == l.name)
        })
}

fn ymd(s: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

/// Device instance `dev_id` ("USB\VID_8087&PID_0032\5&…", upper case) has hardware ID `hwid` (upper
/// case): same bus, and the "&" parts of one are all in the other ("PCI\VEN_8086&DEV_15F3&REV_03"
/// against an instance that also names SUBSYS_…).
fn hwid_matches(dev_id: &str, hwid: &str) -> bool {
    let split = |s: &str| -> Option<(String, Vec<String>)> {
        let mut p = s.split('\\');
        let (bus, id) = (p.next()?, p.next()?);
        (!bus.is_empty() && !id.is_empty()).then(|| (bus.to_string(), id.split('&').map(str::to_string).collect()))
    };
    let (Some((b1, a)), Some((b2, b))) = (split(dev_id), split(hwid)) else { return false };
    b1 == b2 && (a.iter().all(|x| b.contains(x)) || b.iter().all(|x| a.contains(x)))
}

/// Which group a device (or a Windows Update driver) belongs to. None = not worth showing.
pub fn category(class: &str, name: &str) -> Option<&'static str> {
    let c = class.to_lowercase();
    let n = name.to_lowercase();
    if has(&n, &["management engine", "mei driver", "heci", "管理引擎"]) { // i18n-ignore
        return Some("me");
    }
    if has(&n, &["wan miniport", "hyper-v", "virtual", "vpn", "tap-", "loopback", "kernel debug", "wintun", "wireguard", "teredo", "6to4", "isatap", "vmware", "virtualbox", "remote ndis"]) {
        return None;
    }
    match c.as_str() {
        "display" => Some("gpu"),
        "net" => {
            if has(&n, &["bluetooth"]) {
                Some("bluetooth")
            } else if has(&n, &["wi-fi", "wifi", "wireless", "wlan", "802.11", "无线"]) { // i18n-ignore
                Some("wifi")
            } else {
                Some("ethernet")
            }
        }
        "bluetooth" => Some("bluetooth"),
        "media" => Some("audio"),
        "usb" => {
            if has(&n, &["host controller", "xhci", "usb4", "主机控制器", "router", "thunderbolt"]) { // i18n-ignore
                Some("usb")
            } else {
                Some("usbdev")
            }
        }
        "usbdevice" | "wpd" | "portabledevice" => Some("usbdev"),
        "system" => {
            if has(&n, &["thunderbolt"]) {
                Some("usb")
            } else {
                Some("chipset")
            }
        }
        "hdc" | "scsiadapter" => Some("storage"),
        "diskdrive" => Some("disk"),
        "mouse" | "keyboard" | "xnacomposite" | "xboxcomposite" | "hidclass" => {
            if has(&n, &["ups", "battery", "power supply", "psu", "电源", "电池"]) { // i18n-ignore
                Some("power")
            } else {
                Some("hid")
            }
        }
        "battery" => Some("power"),
        "monitor" => Some("monitor"),
        "firmware" => Some("firmware"),
        "camera" | "image" => Some("camera"),
        "biometric" | "smartcardreader" | "sensor" | "sdhost" | "securitydevices" => Some("other"),
        _ => None,
    }
}

pub(crate) fn group_name(key: &str) -> String {
    GROUPS.iter().find(|(k, _, _)| *k == key).map(|(_, v, _)| crate::i18n::t(v)).unwrap_or_else(|| tr!("其他设备"))
}

/// SMBIOS BIOS release date ("11/29/2025", the registry copy Windows keeps) as YYYY-MM-DD.
fn bios_date(s: &str) -> Option<String> {
    crate::known::bios_date(s).map(|(y, m, d)| format!("{y:04}-{m:02}-{d:02}"))
}

/// The BIOS's own version and date for the firmware device that is the BIOS: ESRT type 1 ("system
/// firmware"). Its driver is only the capsule INF the board maker shipped once, so its version and
/// date say nothing about the BIOS flashed since. ROG STRIX Z690-A GAMING WIFI D4 (2026-12-17): ASUS
/// INF 10.1.2.1720 of 2022-08-12, while ESRT reports 0x4505 = BIOS 4505 of 11/29/2025.
fn system_firmware(dev_id: &str) -> Option<(String, String)> {
    use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};
    let guid = dev_id.strip_prefix("UEFI\\RES_")?.split('\\').next()?;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let esrt = hk.open_subkey(format!(r"HARDWARE\UEFI\ESRT\{guid}")).ok()?;
    if esrt.get_value::<u32, _>("Type").ok()? != 1 {
        return None;
    }
    let bios = hk.open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS").ok()?;
    let v: String = bios.get_value("BIOSVersion").ok()?;
    let d: String = bios.get_value("BIOSReleaseDate").ok()?;
    Some((v.trim().to_string(), bios_date(&d)?)).filter(|(v, _)| !v.is_empty())
}

/// A service's ImagePath as a file: "\\SystemRoot\\…", "System32\\…" (relative to the Windows
/// folder), "\\??\\C:\\…", or empty (a kernel driver then defaults to System32\\drivers\\<name>.sys).
fn image_file(image: &str, service: &str) -> PathBuf {
    let root = util::env("SystemRoot");
    let root = if root.is_empty() { r"C:\Windows".to_string() } else { root };
    let img = image.trim().trim_matches('"');
    let img = img.strip_prefix(r"\??\").unwrap_or(img);
    let low = img.to_lowercase();
    if img.is_empty() {
        PathBuf::from(&root).join("System32").join("drivers").join(format!("{service}.sys"))
    } else if let Some(rest) = low.strip_prefix(r"\systemroot\") {
        PathBuf::from(&root).join(&img[img.len() - rest.len()..])
    } else if low.starts_with(r"system32\") {
        PathBuf::from(&root).join(img)
    } else {
        PathBuf::from(util::expand_env(img))
    }
}

/// The device runs Windows' own driver file although its INF comes from someone else: the package
/// only names the device (ROG STRIX Z690-A D4: an Alcor Micro INF of 2013 for a "Generic USB Hub" that
/// runs Microsoft's UsbHub3.sys). Its date then says nothing about the code in use.
fn runs_windows_driver(dev_id: &str) -> bool {
    use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(dev) = hk.open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\{dev_id}")) else { return false };
    let Ok(service) = dev.get_value::<String, _>("Service") else { return false };
    let image: String = hk.open_subkey(format!(r"SYSTEM\CurrentControlSet\Services\{service}")).and_then(|k| k.get_value("ImagePath")).unwrap_or_default();
    let file = image_file(&image, &service);
    file.is_file() && crate::startup::company(&file.to_string_lossy()).to_lowercase().contains("microsoft")
}

fn years_since(date: &str) -> u32 {
    let Ok(d) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else { return 0 };
    let days = (chrono::Local::now().date_naive() - d).num_days();
    if days > 0 { (days / 365) as u32 } else { 0 }
}

/// USB vendor IDs → brand (so "USB Composite Device" can say whose it is). Names with Chinese are
/// marked for translation: show them through `i18n::t`.
const USB_VENDORS: &[(&str, &str)] = &[
    ("046D", tk!("Logitech 罗技")), ("1532", tk!("Razer 雷蛇")), ("1B1C", tk!("Corsair 海盗船")), ("1038", tk!("SteelSeries 赛睿")),
    ("0951", "Kingston/HyperX"), ("03F0", "HP/HyperX"), ("0B05", tk!("ASUS 华硕")), ("1462", tk!("MSI 微星")),
    ("048D", tk!("ITE（主板 RGB/EC 芯片）")), ("26CE", tk!("ASRock 华擎")), ("1E71", "NZXT"), ("0FD9", "Elgato"),
    ("045E", tk!("Microsoft 微软")), ("054C", tk!("Sony 索尼")), ("057E", tk!("Nintendo 任天堂")), ("28DE", "Valve"),
    ("2DC8", tk!("8BitDo 八位堂")), ("3434", "Keychron"), ("258A", tk!("SINO WEALTH（外设主控）")), ("093A", tk!("PixArt（鼠标传感器）")),
    ("04D9", tk!("Holtek（键盘主控）")), ("0C45", "Microdia"), ("1050", "Yubico"), ("05AC", "Apple"),
    ("0A12", tk!("CSR（蓝牙适配器）")), ("8087", tk!("Intel 英特尔")), ("0CF3", "Qualcomm Atheros"), ("13D3", tk!("IMC Networks（网卡/蓝牙）")),
    ("2357", "TP-Link"), ("0BDA", tk!("Realtek 瑞昱")), ("1A86", tk!("沁恒 CH340（串口）")), ("10C4", tk!("Silicon Labs（串口）")),
    ("0403", tk!("FTDI（串口）")), ("067B", tk!("Prolific（串口）")), ("0483", "STMicroelectronics"), ("2E8A", "Raspberry Pi"),
    ("174C", tk!("ASMedia（硬盘盒/Hub 芯片）")), ("152D", tk!("JMicron（硬盘盒芯片）")), ("2109", tk!("VIA Labs（Hub 芯片）")), ("05E3", tk!("Genesys Logic（Hub/读卡器）")),
    ("04E8", tk!("Samsung 三星")), ("0781", tk!("SanDisk 闪迪")), ("1058", tk!("Western Digital 西数")), ("0BC2", tk!("Seagate 希捷")),
    ("8564", tk!("Transcend 创见")), ("090C", tk!("Silicon Motion 慧荣")), ("13FE", tk!("Phison 群联")), ("0480", tk!("Toshiba 东芝")),
    ("125F", tk!("ADATA 威刚")), ("058F", tk!("Alcor（Hub/读卡器/U 盘）")), ("0764", tk!("CyberPower（UPS）")), ("051D", tk!("APC（UPS）")),
    ("06DA", tk!("Phoenixtec（UPS）")), ("0665", tk!("UPS 通用控制器")), ("1395", "Sennheiser/EPOS"), ("0D8C", tk!("C-Media（USB 声卡芯片）")),
    ("1235", "Focusrite"), ("0582", "Roland"), ("1397", "Behringer"), ("0B0E", "Jabra"), ("047F", "Plantronics/Poly"),
    ("1E7D", "ROCCAT"), ("1BCF", tk!("Sunplus（摄像头/外设）")), ("0C76", tk!("JMTek（音频）")), ("30FA", tk!("通用外设")),
    ("373B", "Wooting"), ("3554", tk!("Compx（无线外设）")), ("1D57", tk!("Xenta（无线接收器）")), ("2F68", "Hoksi"),
];

pub fn usb_vendor(vid: &str) -> Option<&'static str> {
    USB_VENDORS.iter().find(|(v, _)| v.eq_ignore_ascii_case(vid)).map(|(_, n)| *n)
}

/// The vendor in a Bluetooth device's id: (who assigned the number: 2 = the USB vendor list, 1 =
/// Bluetooth's own; the number). A classic device writes both with 4 digits ("VID&0002046D_PID&B023"),
/// one connected over Bluetooth LE the first with 2 ("BTHLEDEVICE\{…}_DEV_VID&02046D_PID&B034": MX
/// Master 3S paired without a receiver). `id` in upper case.
pub(crate) fn bluetooth_vid(id: &str) -> Option<(u32, String)> {
    let h: String = id[id.find("VID&")? + 4..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    match h.len() {
        6 | 8 => Some((u32::from_str_radix(&h[..h.len() - 4], 16).ok()?, h[h.len() - 4..].to_string())),
        4 => Some((2, h)),
        _ => None,
    }
}

/// (VID, PID) from a PnP device id: "USB\VID_046D&PID_C52B\..." or Bluetooth (`bluetooth_vid`).
pub(crate) fn usb_ids(dev_id: &str) -> Option<(String, String)> {
    let u = dev_id.to_uppercase();
    let hex = |s: &str, n: usize| -> Option<String> {
        let h: String = s.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        (h.len() >= n).then(|| h)
    };
    if let Some(i) = u.find("VID_") {
        let vid = hex(&u[i + 4..], 4)?[..4].to_string();
        let pid = u.find("PID_").and_then(|j| hex(&u[j + 4..], 4)).map(|p| p[..4].to_string()).unwrap_or_default();
        return Some((vid, pid));
    }
    if let Some((_, vid)) = bluetooth_vid(&u) {
        let pid = u.find("PID&").and_then(|j| hex(&u[j + 4..], 4)).map(|p| p[..4].to_string()).unwrap_or_default();
        return Some((vid, pid));
    }
    None
}

const GENERIC: &[&str] = &[
    "hid-compliant", "usb input device", "usb composite device", "hid keyboard device", "符合 hid 标准", "usb 输入设备", // i18n-ignore
    "usb 复合设备", "hid 键盘设备", "generic usb hub", "通用 usb 集线器", "usb root hub", "usb 根集线器", // i18n-ignore
    "usb mass storage device", "usb 大容量存储设备", "usb attached scsi", "generic pnp monitor", "通用即插即用监视器", // i18n-ignore
    "standard ps/2", "hid-compliant mouse", "usb audio device", "usb 音频设备", "usb device", "usb 设备", // i18n-ignore
];

/// The device list guide.rs works from, for its live tests.
#[cfg(test)]
pub(crate) fn raw_devices_for_guide() -> Vec<crate::guide::RawDevice> {
    inventory(&crate::system::wmi().unwrap()).4
}

pub(crate) fn is_generic(name: &str) -> bool {
    let n = name.to_lowercase();
    GENERIC.iter().any(|g| n.contains(g))
}

/// The device groups, PCI vendor IDs, USB vendor IDs, USB vendor IDs of storage bridges (devices
/// on Windows' USB mass-storage drivers, usbstor.inf / uaspstor.inf) and the raw device list.
#[allow(clippy::type_complexity)]
fn inventory(w: &wmi::WMIConnection) -> (Vec<DeviceGroup>, Vec<String>, Vec<String>, Vec<String>, Vec<crate::guide::RawDevice>) {
    let rows = wmi_rows(
        w,
        "SELECT DeviceClass, DeviceName, FriendlyName, DriverProviderName, DriverVersion, DriverDate, DeviceID, InfName, Signer FROM Win32_PnPSignedDriver",
    );
    let mut groups: Vec<DeviceGroup> = GROUPS
        .iter()
        .map(|(k, v, h)| DeviceGroup { key: k.to_string(), name: crate::i18n::t(v), hint: crate::i18n::t(h), devices: vec![], updates: 0 })
        .collect();
    let mut pci = Vec::new();
    let mut usb = Vec::new();
    let mut bridges = Vec::new();
    let mut raw = Vec::new();
    for r in &rows {
        let friendly = var_str(r.get("FriendlyName"));
        let dname = var_str(r.get("DeviceName"));
        let name = if !friendly.is_empty() && (dname.is_empty() || is_generic(&dname) || dname == "Disk drive" || dname == "磁盘驱动器") { friendly } else { dname }; // i18n-ignore
        let class = var_str(r.get("DeviceClass"));
        let provider = var_str(r.get("DriverProviderName"));
        let dev_id = var_str(r.get("DeviceID")).to_uppercase();
        if name.is_empty() {
            continue;
        }
        // the device advice (guide.rs) keeps the provider test; the list below also counts drivers
        // signed as part of Windows, whatever provider their INF names
        let raw_inbox = is_inbox(&provider);
        let inbox = raw_inbox || windows_signed(&var_str(r.get("Signer")));
        let mut date = wmi_date(&var_str(r.get("DriverDate")));
        // Intel marks INF-only chipset drivers 1968-07-18 on purpose; inbox drivers carry 2006-06-21
        if date.as_str() < "2000" {
            date.clear();
        }
        raw.push(crate::guide::RawDevice {
            name: name.clone(),
            class: class.to_uppercase(),
            dev_id: dev_id.clone(),
            provider: provider.clone(),
            version: var_str(r.get("DriverVersion")),
            date: date.clone(),
            inbox: raw_inbox,
        });
        if dev_id.starts_with("PCI\\") {
            if let Some(v) = dev_id.split(['\\', '&']).find_map(|p| p.strip_prefix("VEN_")) {
                pci.push(v.chars().take(4).collect::<String>());
            }
        }
        let ids = usb_ids(&dev_id);
        if let Some((v, _)) = &ids {
            usb.push(v.clone());
            if storage_bridge(&var_str(r.get("InfName"))) {
                bridges.push(v.clone());
            }
        }
        let Some(cat) = category(&class, &name) else { continue };
        if cat == "chipset" && inbox {
            continue;
        }
        // root hubs and ACPI-only HID collections are noise
        let low = name.to_lowercase();
        if cat == "usbdev" && (low.contains("root hub") || low.contains("根集线器")) { // i18n-ignore
            continue;
        }
        if cat == "hid" && ids.is_none() && is_generic(&name) {
            continue;
        }
        // control interfaces of devices that are already listed (RGB, macro keys, ...)
        if cat == "hid" && has(&low, &["vendor-defined", "consumer control", "system controller", "供应商定义", "使用者控制", "系统控制器"]) { // i18n-ignore
            continue;
        }
        // Windows' own Bluetooth plumbing
        if cat == "bluetooth" && inbox && has(&low, &["enumerator", "rfcomm", "personal area network", "枚举器", "个人区域网"]) { // i18n-ignore
            continue;
        }
        if cat == "monitor" && is_generic(&name) && ids.is_none() {
            // keep one generic monitor line at most
            if groups.iter().any(|g| g.key == "monitor" && !g.devices.is_empty()) {
                continue;
            }
        }
        let vendor = ids.as_ref().and_then(|(v, _)| usb_vendor(v)).map(crate::i18n::t).unwrap_or_default();
        let id_text = ids.as_ref().map(|(v, p)| if p.is_empty() { v.clone() } else { format!("{v}:{p}") }).unwrap_or_default();
        let (version, date) = system_firmware(&dev_id).unwrap_or_else(|| (var_str(r.get("DriverVersion")), date));
        let age = if inbox { 0 } else { years_since(&date) };
        let dev = Device {
            years: if age >= 3 && runs_windows_driver(&dev_id) { 0 } else { age },
            name,
            provider,
            version,
            date,
            inbox,
            vendor,
            ids: id_text,
        };
        let Some(g) = groups.iter_mut().find(|g| g.key == cat) else { continue };
        // one line per physical USB/HID device: keep the most descriptive name
        if !dev.ids.is_empty() && matches!(cat, "hid" | "usbdev" | "audio" | "power" | "camera" | "bluetooth") {
            if let Some(old) = g.devices.iter_mut().find(|d| d.ids == dev.ids) {
                if is_generic(&old.name) && !is_generic(&dev.name) {
                    *old = dev;
                }
                continue;
            }
        }
        if !g.devices.iter().any(|d| d.name == dev.name && d.version == dev.version && d.ids == dev.ids) {
            g.devices.push(dev);
        }
    }
    // the same physical device often shows up several times (composite device + input interface):
    // keep the named one, and keep generic ones only once (in the USB group)
    let named: Vec<String> = groups.iter().flat_map(|g| g.devices.iter()).filter(|d| !d.ids.is_empty() && !is_generic(&d.name)).map(|d| d.ids.clone()).collect();
    let usb_ids_listed: Vec<String> = groups.iter().filter(|g| g.key == "usbdev").flat_map(|g| g.devices.iter()).map(|d| d.ids.clone()).collect();
    for g in groups.iter_mut() {
        let key = g.key.clone();
        g.devices.retain(|d| {
            if d.ids.is_empty() || !is_generic(&d.name) {
                return true;
            }
            !(named.contains(&d.ids) || (key == "hid" && usb_ids_listed.contains(&d.ids)))
        });
    }
    for g in groups.iter_mut() {
        for d in g.devices.iter_mut() {
            if d.date == "2006-06-21" {
                d.years = 0;
            }
            if is_generic(&d.name) && !d.vendor.is_empty() {
                // brand without the note in brackets: "ITE（主板 RGB/EC 芯片）" -> "ITE"
                let brand = d.vendor.split(['（', '(']).next().unwrap_or(&d.vendor).trim(); // i18n-ignore
                d.name = tr!("{brand} 设备（{name}）", brand, name = d.name);
            }
        }
        g.devices.sort_by(|a, b| a.inbox.cmp(&b.inbox).then(a.name.cmp(&b.name)));
    }
    pci.sort();
    pci.dedup();
    usb.sort();
    usb.dedup();
    (groups, pci, usb, bridges, raw)
}

/// The driver comes with Windows. Provider names as Windows shows them, in English or the display language.
/// Signed as part of Windows itself (a vendor's WHQL driver is signed by "Microsoft Windows Hardware
/// Compatibility Publisher"). Catches inbox drivers whose INF names another provider: on the
/// 13900KS, intelpmt.inf ("Intel(R) Platform Monitoring Technology Driver", 10.0.26100.9818,
/// provider "Intel(R) Platform Monitoring Technology Device") was listed as a vendor driver.
fn windows_signed(signer: &str) -> bool {
    signer == "Microsoft Windows" // i18n-ignore (certificate name)
}

fn is_inbox(provider: &str) -> bool {
    provider.starts_with("Microsoft") || provider.starts_with("(Standard") || provider.starts_with("微软") || provider.starts_with("(标准") // i18n-ignore
}

/// Board names firmware leaves unset.
pub(crate) fn placeholder_name(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l.is_empty() || ["to be filled", "default string", "system product name", "base board product name", "not applicable", "n/a"].iter().any(|p| l.starts_with(p))
}

/// Brand PCs (Dell, Lenovo, HP): their sites look up the system model, not the board inside.
/// The same makers `board_link` sends to a search by system model.
pub(crate) fn brand_pc_maker(board_maker: &str, model_maker: &str) -> bool {
    let b = format!("{board_maker} {model_maker}").to_lowercase();
    !b.contains("asus") && !b.contains("micro-star") && !b.contains("msi") && !b.contains("gigabyte") && !b.contains("asrock") && !b.contains("biostar")
        && (b.contains("dell") || b.contains("lenovo") || b.contains("hp") || b.contains("hewlett"))
}

/// The board or PC maker's driver download site: (label, url, model to type into the site's
/// search box: the system model for brand PCs, the board product otherwise; "" when the url
/// already opens that model's own page). Global sites, not a region's: the window's language says
/// nothing about where the user lives, and the global pages have a language switch.
pub(crate) fn board_link(board_maker: &str, model_maker: &str, board_product: &str, system_model: &str) -> Option<(String, String, String)> {
    let b = format!("{board_maker} {model_maker}").to_lowercase();
    let site = |label: String, url: &str, brand_pc: bool| Some((label, url.to_string(), if brand_pc { system_model } else { board_product }.to_string()));
    if b.contains("asus") {
        // the board's (or ASUS laptop's) own download page by the board product Windows reports:
        // "ROG STRIX Z690-A GAMING WIFI D4" and the 5980HX laptop's "G513QY" open their pages
        // (checked 2026-12-17); a name ASUS doesn't know opens an empty page with "Find Another Model"
        let label = tr!("华硕官网驱动下载（或用 ASUS DriverHub）");
        if placeholder_name(board_product) {
            return site(label, "https://www.asus.com/support/download-center/", false);
        }
        Some((label, format!("https://www.asus.com/supportonly/{}/helpdesk_download/", url_encode(board_product.trim())), String::new()))
    } else if b.contains("micro-star") || b.contains("msi") {
        let label = tr!("微星官网驱动下载（或用 MSI Center）");
        match msi_page(board_product) {
            Some(url) => Some((label, url, String::new())),
            None => site(label, "https://www.msi.com/support/download", false),
        }
    } else if b.contains("gigabyte") {
        site(tr!("技嘉官网驱动下载"), "https://www.gigabyte.com/Support", false)
    } else if b.contains("asrock") {
        site(tr!("华擎官网驱动下载"), "https://www.asrock.com/support/index.asp", false)
    } else if b.contains("biostar") {
        site(tr!("映泰官网驱动下载"), "https://www.biostar.com.tw/app/en/support/download.php", false)
    } else if b.contains("colorful") {
        // one page for drivers, BIOS and manuals, with a search box and a model list; it adds the
        // board revision ("iGame X870E ULTRA-S V14") to the name Windows reports (checked 2026-12-24)
        site(tr!("七彩虹官网驱动和 BIOS 下载"), "https://www.colorfulgroup.com/home/download", false)
    } else if b.contains("meigao") || b.contains("minisforum") || b.contains("micro computer (hk)") {
        // Minisforum (铭凡): the board names the company that makes it (Meigao Innovation Technology
        // (Shen Zhen)) and the system Minisforum's Hong Kong company ("Micro Computer (HK) Tech
        // Limited", model "DeskMini Series"). Its "Drivers & Downloads" page lists files by product
        // name, while the board product is the project code, so the code becomes the name
        Some((tr!("铭凡官网驱动和 BIOS 下载"), "https://www.minisforum.com/pages/product-info".to_string(), minisforum_model(board_product)))
    } else if b.contains("dell") {
        site(tr!("Dell 官网驱动（或用 SupportAssist）"), "https://www.dell.com/support/home/", true)
    } else if b.contains("lenovo") {
        site(tr!("联想官网驱动（或用 Lenovo Vantage）"), "https://pcsupport.lenovo.com/", true)
    } else if b.contains("hp") || b.contains("hewlett") {
        site(tr!("惠普官网驱动（或用 HP Support Assistant）"), "https://support.hp.com/drivers", true)
    } else {
        None
    }
}

/// MSI's page with one board's BIOS and drivers, by the name its firmware reports:
/// "B850MPOWER (MS-7E83)" → https://www.msi.com/Motherboard/B850MPOWER/support, which opens on the
/// BIOS list with the drivers a tab further. Spaces become hyphens there. Six boards from 2014 to 2025
/// opened under their own name in a browser (2027-01-01); a name MSI doesn't list gets a 404 page with
/// a link to its support portal. Only names with a board's code (MS-7xxx) and plain characters count:
/// a laptop reports just its code ("MS-15M4"), and how MSI writes a "/" or "+" in an address isn't
/// known. RigWise can't try the address itself: the site answers programs with "Access Denied".
pub(crate) fn msi_page(product: &str) -> Option<String> {
    let (name, code) = product.trim().strip_suffix(')')?.rsplit_once('(')?;
    let board = code.len() == 7 && code.get(..4).is_some_and(|c| c.eq_ignore_ascii_case("MS-7")) && code.bytes().skip(4).all(|c| c.is_ascii_hexdigit());
    let plain = name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b' ' || c == b'-');
    let words: Vec<&str> = name.split_whitespace().collect();
    if !board || !plain || words.is_empty() || placeholder_name(name) || words[0].to_ascii_uppercase().starts_with("MS-") {
        return None;
    }
    Some(format!("https://www.msi.com/Motherboard/{}/support", words.join("-")))
}

/// The product name Minisforum's download page uses for a board that reports its project code:
/// the BD790i reports "DRFXI" (Minisforum BD790i, 2026-12-18; its BIOS files are named
/// DRFXI_<version>_<date>, one BIOS for DRFXI and DRFXL). Other codes stay as they are.
fn minisforum_model(board_product: &str) -> String {
    match board_product.trim().to_ascii_uppercase().as_str() {
        "DRFXI" => "BD790i".to_string(),
        _ => board_product.trim().to_string(),
    }
}

/// Windows' own USB mass-storage drivers: what an enclosure's bridge chip runs on. A USB hub chip
/// of the same maker doesn't count: the 13900KS's board has an ASMedia ASM1074 hub (VID 174C,
/// usbhub3.inf) and no enclosure, and got the enclosure-firmware card.
fn storage_bridge(inf: &str) -> bool {
    inf.eq_ignore_ascii_case("usbstor.inf") || inf.eq_ignore_ascii_case("uaspstor.inf")
}

/// A maker's own driver tool as a card: opened when it is there, else its page, and for Intel's an
/// install button (vendortools.rs).
fn tool_card(tool: &str, st: vendortools::ToolState, label: String, found: String, missing: String, url: &str) -> VendorLink {
    let have = st.installed.is_some() || st.can_open;
    VendorLink {
        label,
        reason: if have { found } else { missing },
        url: url.into(),
        tool: tool.into(),
        installed: have,
        version: st.installed.unwrap_or_default(),
        can_open: st.can_open,
        can_install: !have && vendortools::can_install(tool),
        ..Default::default()
    }
}

/// The card for Intel's drivers, if it is of any use here. `intel_pc` = Intel's processor or graphics:
/// such a PC gets Intel's own tool, and so does one where that tool is installed. Any other PC gets a
/// card only for devices that Intel's catalog lists, by name, and isn't told to install the tool, since
/// RigWise compares them itself. Until 0.8.28 any Intel chip was enough: the 7700X, whose only one is
/// its board's I225-V network port (not in that catalog), read "Intel hardware found (chipset /
/// graphics / Wi-Fi …)" with buttons to install the tool and to open Intel's site (the owner,
/// 2026-12-23).
fn intel_card(intel_pc: bool, st: vendortools::ToolState, c: &intelcat::Check) -> Option<VendorLink> {
    const PAGE: &str = "https://www.intel.cn/content/www/cn/zh/support/detect.html";
    let tool = intel_pc || st.installed.is_some() || st.can_open;
    // Intel software alone (a utility on an AMD PC) gets the card only when there is a newer one
    if !tool && c.devices.is_empty() && c.offers.is_empty() {
        return None;
    }
    let mut l = if tool {
        tool_card(
            vendortools::INTEL_DSA,
            st,
            tr!("Intel 驱动与支持助理"),
            tr!("检测到 Intel 硬件。机灵按 Intel 官方驱动目录（这个工具用的同一份）比对版本，有新版时点“安装”：机灵从 Intel 官网下载，核对校验值和 Intel 的数字签名后安装：显卡驱动直接装好，其他的会打开 Intel 的安装程序。也可以打开这个工具"),
            tr!("检测到 Intel 硬件。机灵按 Intel 官方驱动目录（这个工具用的同一份）比对版本，有新版时点“安装”：机灵从 Intel 官网下载，核对校验值和 Intel 的数字签名后安装：显卡驱动直接装好，其他的会打开 Intel 的安装程序。也可以装上这个工具：从 winget 官方源安装，机灵会核对哈希和 Intel 的数字签名"),
            PAGE,
        )
    } else if c.devices.is_empty() {
        VendorLink {
            label: tr!("Intel 软件"),
            reason: tr!("这台电脑装了 Intel 的软件：{software}。机灵按 Intel 官方驱动目录比对版本，有新版就列在这里", software = c.software.join(&tr!("、"))),
            ..Default::default()
        }
    } else {
        VendorLink {
            label: tr!("Intel 设备驱动"),
            reason: tr!("这台电脑有 Intel 的设备：{devices}。机灵按 Intel 官方驱动目录比对它们的驱动，有新版就列在这里，不用另外装 Intel 的工具", devices = c.devices.join(&tr!("、"))),
            // only when RigWise couldn't compare them itself
            url: if c.error.is_empty() { String::new() } else { PAGE.into() },
            ..Default::default()
        }
    };
    (l.checked, l.found) = intel_found(c, tool);
    Some(l)
}

/// Official vendor tools / support pages for the newest drivers that Windows Update may not carry yet.
/// `covered` = keys of the device guides; their generic links are left out. `intel` = the
/// comparison with Intel's own driver catalog (`intelcat`), when this PC has Intel devices; `intel_pc`:
/// `intel_card`.
#[allow(clippy::too_many_arguments)]
fn vendor_links(
    board: Option<(String, String, String)>,
    pci: &[String],
    usb: &[String],
    bridges: &[String],
    covered: &[String],
    intel: Option<&intelcat::Check>,
    intel_pc: bool,
    amd: Option<&crate::amddrv::Check>,
    gfx: Option<&crate::amddrv::GfxCheck>,
) -> Vec<VendorLink> {
    let mut v = Vec::new();
    if let Some((label, url, model)) = board {
        v.push(VendorLink {
            label,
            reason: tr!("芯片组、声卡、有线/无线网卡、蓝牙和 BIOS 的最新版通常先出现在主板/整机厂商官网"),
            url: url.into(),
            tool: String::new(),
            installed: false,
            version: String::new(),
            can_open: false,
            can_install: false,
            search: model,
            ..Default::default()
        });
    }
    let covers = |k: &str| covered.iter().any(|c| c == k || c.starts_with(&format!("{k}:")));
    let link = |label: String, reason: String, url: &str| VendorLink {
        label,
        reason,
        url: url.into(),
        tool: String::new(),
        installed: false,
        version: String::new(),
        can_open: false,
        can_install: false,
        search: String::new(),
        ..Default::default()
    };
    // AMD checks for its newest drivers in its own tool only; Intel's tool reads a catalog RigWise reads too (intelcat)
    let apps = if intel.is_some() || pci.iter().any(|x| x == "1022" || x == "1002") { crate::apps::installed_apps() } else { Vec::new() };
    v.extend(intel.and_then(|c| intel_card(intel_pc, vendortools::state(vendortools::INTEL_DSA, &apps), c)));
    if pci.iter().any(|x| x == "1022" || x == "1002") || amd.is_some() || gfx.is_some() {
        let mut l = tool_card(
            vendortools::AMD_SOFTWARE,
            vendortools::state(vendortools::AMD_SOFTWARE, &apps),
            tr!("AMD Software（Adrenalin）"),
            tr!("检测到 AMD 平台或显卡。AMD 的最新驱动由这个官方软件检查：打开后在里面检查更新"),
            tr!("检测到 AMD 平台或显卡。AMD 不公开“最新驱动”查询，也不在 winget 里：在 AMD 官网下载“自动检测并安装”工具，它会检查芯片组和显卡驱动"),
            "https://www.amd.com/zh-cn/support/download/drivers.html",
        );
        if gfx.is_some() {
            // only a tool that 打开 can start is one to open
            l.reason = if l.can_open {
                tr!("检测到 AMD 显卡。机灵按 AMD 官网的驱动页面比对显卡驱动（DIY 主板还有芯片组驱动），有新版时点“安装”：机灵从 AMD 官网下载，核对 AMD 的数字签名并做病毒扫描，然后打开 AMD 的安装程序。也可以打开这个工具检查")
            } else {
                tr!("检测到 AMD 显卡。机灵按 AMD 官网的驱动页面比对显卡驱动（DIY 主板还有芯片组驱动），有新版时点“安装”：机灵从 AMD 官网下载，核对 AMD 的数字签名并做病毒扫描，然后打开 AMD 的安装程序")
            };
        } else if let Some(c) = amd.filter(|_| !l.installed && !pci.iter().any(|x| x == "1002")) {
            // An AMD processor on a DIY board without AMD graphics (9800X3D with its iGPU off and an
            // RTX 5070 Ti, 2026-12-20): RigWise compares the chipset package itself, and AMD
            // Software is the graphics suite, which the startup page already calls useless here.
            // So no "AMD Software · not installed" card telling the user to fetch AMD's detect tool.
            l.label = tr!("AMD 芯片组驱动");
            l.tool = String::new();
            l.installed = false;
            l.can_install = false;
            l.reason = tr!("检测到 AMD 平台，没有 AMD 显卡。机灵按 AMD 官网的芯片组页面比对芯片组驱动，有新版时点“安装”：机灵从 AMD 官网下载，核对 AMD 的数字签名并做病毒扫描，然后打开 AMD 的安装程序。不用装 AMD Software（Adrenalin）：它管的是 AMD 显卡");
            if let Some((name, socket)) = crate::guide::amd_chipset_of(&c.chipset) {
                l.url = crate::guide::amd_chipset_page(name, socket);
            }
        }
        // the chipset page and the graphics pages, one line each (the window breaks at "\n")
        let mut lines = Vec::new();
        if let Some(c) = amd {
            let (line, found) = amd_found(c);
            lines.push(line);
            l.found.extend(found);
        }
        if let Some(c) = gfx {
            let (line, found) = gfx_found(c);
            lines.push(line);
            l.found.extend(found);
        }
        l.checked = lines.into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n");
        v.push(l);
    }
    if (pci.iter().any(|x| x == "10EC") || usb.iter().any(|x| x == "0BDA")) && !covers("realtek") {
        v.push(link(tr!("Realtek 官方下载"), tr!("检测到 Realtek 网卡/声卡/USB 芯片。声卡建议优先用主板官网的版本"), "https://www.realtek.com/Download/Overview?menu_id=297"));
    }
    let has_usb = |id: &str| usb.iter().any(|x| x.eq_ignore_ascii_case(id)) && !covers(&format!("usb:{id}"));
    if has_usb("046D") {
        v.push(link(tr!("罗技 G HUB / Logi Options+"), tr!("检测到罗技外设：按键、DPI、灯光和固件更新用罗技官方软件"), "https://support.logi.com/"));
    }
    if has_usb("1532") {
        v.push(link(tr!("雷蛇 Synapse"), tr!("检测到雷蛇外设：灯光、宏和固件更新用 Razer Synapse"), "https://mysupport.razer.com/"));
    }
    if has_usb("1B1C") {
        v.push(link(tr!("海盗船 iCUE"), tr!("检测到海盗船设备（外设/内存/电源/水冷）：灯光、风扇和固件用 iCUE"), "https://www.corsair.com/us/en/s/downloads"));
    }
    if has_usb("1038") {
        v.push(link(tr!("赛睿 SteelSeries GG"), tr!("检测到赛睿外设：设置和固件用 SteelSeries GG"), "https://steelseries.com/gg"));
    }
    if has_usb("1E71") {
        v.push(link("NZXT CAM".into(), tr!("检测到 NZXT 设备（水冷/灯光/风扇控制器）"), "https://nzxt.com/software/cam"));
    }
    if bridges.iter().any(|v| v == "174C" || v == "152D") {
        v.push(link(tr!("硬盘盒芯片固件"), tr!("检测到 ASMedia/JMicron 硬盘盒芯片。固件请到硬盘盒品牌官网找；没有掉盘/断流等问题不建议刷"), ""));
    }
    v
}

// ------------------------------------------------------------------ NVIDIA

pub(crate) fn url_encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Redirects as reqwest follows them (at most 10), except from HTTPS to plain HTTP: only the final
/// address is checked against a maker's domains, and a plain-HTTP step in between could be sent
/// anywhere on the way, e.g. to another (older) installer the same maker signed.
pub(crate) fn https_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|a| {
        if a.previous().len() >= 10 {
            a.error("too many redirects")
        } else if a.url().scheme() != "https" && a.previous().iter().any(|u| u.scheme() == "https") {
            a.error("redirected from HTTPS to plain HTTP")
        } else {
            a.follow()
        }
    })
}

fn http_builder() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .redirect(https_redirects())
        .user_agent(concat!("RigWise/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .connect_timeout(Duration::from_secs(20))
        // counts for the answer's first bytes and then for every read, never for a whole download
        // (reqwest's blocking client; test `a_stalled_download_ends`). It was an hour, which a server
        // that stopped sending could hold the only job slot for.
        .timeout(Duration::from_secs(120))
}

pub(crate) fn http() -> Result<reqwest::blocking::Client, String> {
    http_builder().build().map_err(|e| e.to_string())
}

/// How many requests failed because of the connection since RigWise started. Compared before and
/// after a piece of work: a failure that came with one is worth another try later, one without (a
/// changed page, a refused file) isn't.
static NETWORK_ERRORS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn network_errors() -> u32 {
    NETWORK_ERRORS.load(std::sync::atomic::Ordering::Relaxed)
}

/// `step`, tried again after each of `pauses` (seconds) as long as the connection is what ended it;
/// `waiting` hears why and how long.
pub(crate) fn again<T>(pauses: &[u64], step: impl Fn() -> Result<T, String>, waiting: impl Fn(&str, u64)) -> Result<T, String> {
    let mut pauses = pauses.iter();
    loop {
        let net = network_errors();
        let e = match step() {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        if network_errors() == net {
            return Err(e); // not the connection's fault: another try gets the same answer
        }
        let Some(&n) = pauses.next() else { return Err(e) };
        waiting(&e, n);
        std::thread::sleep(Duration::from_secs(n));
    }
}

/// How long to wait before a download the connection ended is tried again (seconds).
pub(crate) const RETRY_AFTER: [u64; 3] = [3, 8, 20];

/// One step of a driver's download, tried again when the connection ended it.
pub(crate) fn patiently<T>(item: &str, rep: &Reporter, step: impl Fn() -> Result<T, String>) -> Result<T, String> {
    again(&RETRY_AFTER, step, |e, n| rep.send(item, "download", &tr!("{e}。{n} 秒后自动再试…", e, n)))
}

/// Shown on a driver that is downloaded while others still are.
pub(crate) fn ready_message() -> String {
    tr!("已下载并通过检查，等待安装")
}

/// The internet connection while drivers go in. A network adapter's new driver drops it for a few
/// seconds (MediaTek MT7925 Wi-Fi, COLORFUL X870E, 2026-12-25: 4 s), and what follows found no
/// network: the next driver's download failed, the rescan couldn't read the newest BIOS.
pub(crate) struct Connection {
    up: bool,
}

impl Connection {
    pub(crate) fn now() -> Self {
        Connection { up: microsoft_answers() }
    }

    /// After an install: wait until the connection is back, at most 30 s. Not when there was none
    /// before, and not again once it stayed away.
    pub(crate) fn wait(&mut self, rep: &Reporter) {
        self.up = self.up
            && back_within(Duration::from_secs(30), Duration::from_secs(1), microsoft_answers, || {
                rep.send("network", "check", &tr!("装驱动时网络断开了，正在等它重新连上…"))
            });
    }
}

/// Whether `up` says yes within `limit`, asked every `pause`; `lost` is called once when it doesn't at first.
fn back_within(limit: Duration, pause: Duration, up: impl Fn() -> bool, lost: impl FnOnce()) -> bool {
    if up() {
        return true;
    }
    lost();
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        std::thread::sleep(pause);
        if up() {
            log(&format!("connection back after {:.1} s", start.elapsed().as_secs_f64()));
            return true;
        }
    }
    log(&format!("connection not back after {} s", limit.as_secs()));
    false
}

/// Whether Microsoft's catalog server takes a connection right now (its name is looked up too).
/// False behind a proxy that is the only way out: then nothing is waited for.
fn microsoft_answers() -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    ("www.catalog.update.microsoft.com", 443).to_socket_addrs().is_ok_and(|mut a| a.any(|x| TcpStream::connect_timeout(&x, Duration::from_secs(3)).is_ok()))
}

/// What the network did, said in the user's language; the original goes to the log.
pub(crate) fn network_error(original: &str, said: String) -> String {
    NETWORK_ERRORS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    log(&format!("network error: {original}"));
    said
}

/// The connection ended while a file was coming in.
pub(crate) fn read_error(e: std::io::Error) -> String {
    network_error(&e.to_string(), tr!("下载中断：传到一半连接断了，网络可能不稳定"))
}

/// A failed request in words, down to the cause: reqwest's own text stops at "error sending request
/// for url (…)" and doesn't say whether the name, the connection or the certificate failed (a look-up
/// at ASUS on the 13900KS, 2026-12-23). The address is left out: the caller names the site. What the
/// network itself did is said in the user's language (the original goes to the log); a refused
/// certificate and the like keep their own words.
pub(crate) fn web_error(e: reqwest::Error) -> String {
    use std::io::ErrorKind as K;
    let e = e.without_url();
    let mut text = e.to_string();
    let mut io = None;
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        io = c.downcast_ref::<std::io::Error>().map(|x| x.kind()).or(io);
        let t = c.to_string();
        if !text.contains(&t) {
            text = format!("{text}: {t}");
        }
        cause = c.source();
    }
    let network = if text.contains("dns error") {
        tr!("找不到这个网站的地址（DNS 没有回应），网络可能不稳定")
    } else if e.is_timeout() || io == Some(K::TimedOut) {
        tr!("等了很久都没有回应，网络可能不稳定")
    } else if matches!(io, Some(K::ConnectionRefused | K::ConnectionReset | K::ConnectionAborted | K::HostUnreachable | K::NetworkUnreachable | K::NetworkDown | K::UnexpectedEof | K::BrokenPipe))
        || text.contains("connection closed before message completed")
    {
        tr!("连接被断开或者被拒绝，网络可能不稳定，也可能被防火墙或代理拦住了")
    } else {
        return text;
    };
    network_error(&text, network)
}

/// Like `http`, but every request on a new connection: the Update Catalog's servers refuse "too
/// many search requests" one by one, and a refused page asked again on the same kept-open
/// connection came back refused (see `catdrv::get`).
pub(crate) fn http_unpooled() -> Result<reqwest::blocking::Client, String> {
    http_builder().pool_max_idle_per_host(0).build().map_err(|e| e.to_string())
}

fn ver_tuple(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0)).collect()
}

fn nvidia_status(g: &Gpu, os_build: &str, studio: bool) -> GpuStatus {
    let mut st = GpuStatus {
        name: g.name.clone(),
        vendor: g.vendor.clone(),
        installed: g.friendly_version.clone(),
        latest: String::new(),
        update_available: false,
        download_url: String::new(),
        details_url: String::new(),
        release_date: String::new(),
        driver_name: String::new(),
        note: String::new(),
        lookup_failed: true, // until NVIDIA's answer is read
        install: String::new(),
    };
    let q = serde_json::json!({
        "dIDa": [format!("{}_10DE", g.device_id)],
        "osC": "10.0", "osB": os_build, "is6": "1", "lg": "1033", "iLp": "1", "prvMd": "0",
        "gcV": "3.28.0.417", "gIsB": "0", "dch": "1",
        "upCRD": if studio { "1" } else { "0" }, "isCRD": if studio { "1" } else { "0" }
    });
    let url = format!(
        "https://gfwsl.geforce.com/nvidia_web_services/controller.gfeclientcontent.NG.php/com.nvidia.services.GFEClientContent_NG.getDispDrvrByDevid/{}",
        url_encode(&q.to_string())
    );
    let resp = http().and_then(|c| {
        c.get(&url)
            .timeout(Duration::from_secs(30))
            .send()
            .and_then(|r| r.json::<serde_json::Value>())
            .map_err(|e| tr!("连不上 NVIDIA 官方驱动服务：{e}", e = web_error(e)))
    });
    match resp {
        Ok(v) => {
            let a = &v["DriverAttributes"];
            let latest = a["Version"].as_str().unwrap_or("").trim().to_string();
            if latest.is_empty() {
                st.note = tr!("NVIDIA 没有返回这张显卡的驱动信息");
                return st;
            }
            if !is_nvidia_version(&latest) {
                st.note = tr!("NVIDIA 返回的版本号格式不对（{latest}），先不提供更新", latest);
                return st;
            }
            st.latest = latest.clone();
            st.lookup_failed = false;
            st.download_url = a["DownloadURLAdmin"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| a["DownloadURL"].as_str())
                .unwrap_or("")
                .to_string();
            st.details_url = a["DetailsURL"].as_str().unwrap_or("").to_string();
            st.release_date = nvidia_date(a["ReleaseDateTime"].as_str().unwrap_or(""));
            st.driver_name = a["Name"].as_str().unwrap_or("").to_string();
            (st.update_available, st.note) = nvidia_verdict(&st.installed, &g.driver_version, &latest);
        }
        Err(e) => st.note = e,
    }
    st
}

/// Whether NVIDIA's newest driver is offered for a card, and what the card says about it.
/// `running` is the version as Windows states it.
fn nvidia_verdict(installed: &str, running: &str, latest: &str) -> (bool, String) {
    if installed.is_empty() && intelcat::basic_display(running.trim()) {
        // a fresh Windows, or after a driver clean-up tool: there is no NVIDIA driver to compare with
        return (true, tr!("这张显卡还没装 NVIDIA 驱动，现在用的是 Windows 自带的基本显示驱动。官方最新是 {latest}", latest));
    }
    if installed.is_empty() {
        // without the running version nothing can be compared (0.8.18 review: it said "latest")
        return (false, tr!("读不到现在装的驱动版本，没法和 NVIDIA 官方的 {latest} 比较", latest));
    }
    if ver_tuple(latest) > ver_tuple(installed) {
        return (true, tr!("NVIDIA 官方有新驱动 {latest}", latest));
    }
    (false, tr!("已经是 NVIDIA 官方最新驱动"))
}

/// NVIDIA's release date as YYYY-MM-DD: it writes "Tue Dec 02, 2025", sometimes URL-encoded. In
/// another form it is shown as it is and compared with nothing (`ymd`).
fn nvidia_date(s: &str) -> String {
    let s = s.replace("%20", " ").replace("%2C", ",").replace("%2c", ",");
    let s = s.trim();
    if let Some(d) = ymd(s) {
        return d.to_string();
    }
    let head = s.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
    let day = head.split_once(' ').map_or("", |(_, d)| d);
    chrono::NaiveDate::parse_from_str(day, "%b %d, %Y").map(|d| d.to_string()).unwrap_or_else(|_| s.chars().take(20).collect())
}

/// Windows Update's drivers ticked for installing that an install just made (NVIDIA's own driver)
/// left older than what their devices run now: id → the driver running. `scan` judged them against
/// the driver before that install, and Windows Update may still offer a package that names this
/// exact PC, which would go over the newer driver.
pub fn overtaken(list: &[DriverUpdate], ids: &[String]) -> Vec<(String, String, String)> {
    let todo: Vec<&DriverUpdate> = list.iter().filter(|d| !d.older && ids.contains(&d.id)).collect();
    let offers: Vec<crate::catdrv::Offered> =
        todo.iter().map(|d| crate::catdrv::Offered { hwid: d.hwid.clone(), title: d.title.clone(), date: d.date.clone(), class: d.class.clone(), model: String::new() }).collect();
    todo.iter().zip(crate::catdrv::newer_running(&offers)).filter_map(|(d, now)| now.map(|n| (d.id.clone(), d.title.clone(), n))).collect()
}

/// The makers' lookups that failed this scan, by name, for the overview.
fn incomplete_lookups(gpus: &[GpuStatus], intel: Option<&intelcat::Check>, amd: Option<&crate::amddrv::Check>, gfx: Option<&crate::amddrv::GfxCheck>, bios: Option<&crate::bios::BiosStatus>) -> Vec<String> {
    let mut v = Vec::new();
    if gpus.iter().any(|g| g.vendor == "nvidia" && g.lookup_failed) {
        v.push(tr!("NVIDIA 官网"));
    }
    if intel.is_some_and(|c| !c.error.is_empty()) {
        v.push(tr!("Intel 官方驱动目录"));
    }
    if amd.is_some_and(|c| !c.error.is_empty()) || gfx.is_some_and(|c| c.gpus.iter().any(|x| !x.error.is_empty())) {
        v.push(tr!("AMD 官网"));
    }
    if let Some(b) = bios.filter(|b| b.lookup_failed) {
        v.push(b.site_name());
    }
    v
}

/// The AMD card's status line and row from the chipset page (amddrv.rs).
fn amd_found(c: &crate::amddrv::Check) -> (String, Vec<VendorFound>) {
    let chipset = &c.chipset;
    if !c.error.is_empty() {
        return (tr!("这次没能读取 AMD 官网的 {chipset} 芯片组驱动页面：{e}", chipset, e = c.error), Vec::new());
    }
    match &c.offer {
        Some(o) => {
            let (current, version) = (&o.current, &o.version);
            let text = if current.is_empty() {
                tr!("AMD {chipset} 芯片组驱动：还没装 → {version}", chipset, version)
            } else {
                tr!("AMD {chipset} 芯片组驱动：{current} → {version}", chipset, current, version)
            };
            let package = if o.date.is_empty() { "AMD Chipset Software".to_string() } else { format!("AMD Chipset Software · {}", o.date) }; // i18n-ignore (product name)
            (tr!("按 AMD 官网的 {chipset} 芯片组页面比对，有新版：", chipset), vec![VendorFound { text, package, url: o.page.clone(), id: o.id.clone(), can_install: o.can_install }])
        }
        None => (tr!("按 AMD 官网的 {chipset} 芯片组页面比对过，芯片组驱动已经是最新（{v}）", chipset, v = c.latest), Vec::new()),
    }
}

/// The AMD card's graphics lines and row from the GPUs' pages (amddrv.rs): one line per GPU that is
/// current or couldn't be compared, then the newer driver with its install button.
fn gfx_found(c: &crate::amddrv::GfxCheck) -> (String, Vec<VendorFound>) {
    let mut lines = Vec::new();
    for x in &c.gpus {
        let (gpu, v) = (&x.name, &x.latest);
        if !x.error.is_empty() {
            lines.push(tr!("这次没能从 AMD 官网读到 {gpu} 的驱动版本：{e}", gpu, e = x.error));
        } else if x.current.is_empty() {
            lines.push(tr!("{gpu} 的驱动里没有 AMD Software 的版本号（可能是 Windows 更新装的），没法和 AMD 官网的 Adrenalin {v} 比对", gpu, v));
        } else if x.unsure {
            lines.push(tr!("{gpu} 现在的驱动 {current} 和 AMD 官网的 Adrenalin {v} 比不出新旧，请自己对照", gpu, current = x.current, v));
        } else if !x.newer {
            lines.push(tr!("按 AMD 官网的驱动页面比对过，{gpu} 的驱动已经是最新（Adrenalin {v}）", gpu, v));
        }
    }
    let package = |date: &str, size_mb: u64| {
        let mut p = "AMD Software: Adrenalin Edition".to_string(); // i18n-ignore (product name)
        if !date.is_empty() {
            p += &format!(" · {date}");
        }
        if size_mb > 0 {
            p += &format!(" · {size_mb} MB");
        }
        p
    };
    let row = |device: String, current: &str, version: &str, date: &str, size_mb: u64, url: &str, id: &str, can_install: bool| VendorFound {
        text: tr!("{device}：{current} → {version}", device, current = format!("Adrenalin {current}"), version = format!("Adrenalin {version}")),
        package: package(date, size_mb),
        url: url.into(),
        id: id.into(),
        can_install,
    };
    let mut found = Vec::new();
    if let Some(o) = &c.offer {
        lines.push(tr!("按 AMD 官网的驱动页面比对，显卡驱动有新版："));
        found.push(row(o.devices.join(&tr!("、")), &o.current, &o.version, &o.date, o.size_mb, &o.page, &o.id, o.can_install));
    } else if !c.note.is_empty() {
        lines.push(c.note.clone());
        for x in c.gpus.iter().filter(|x| x.newer) {
            found.push(row(x.name.clone(), &x.current, &x.latest, &x.date, x.size_mb, &x.page, "", false));
        }
    }
    (lines.join("\n"), found)
}

/// An AMD GPU against its page on amd.com (amddrv.rs): the newest WHQL Adrenalin there and, when
/// it is newer, where to install it. When the page couldn't be read, Windows Update, AMD Software
/// and AMD's site as before.
fn amd_gpu_status(g: &Gpu, gfx: Option<&crate::amddrv::GfxCheck>) -> GpuStatus {
    let mut st = other_gpu_status(g, None);
    let Some(x) = gfx.and_then(|c| c.gpus.iter().find(|x| x.pnp == g.pnp)) else { return st };
    if !x.error.is_empty() {
        st.note = tr!("这次没能从 AMD 官网读到这块显卡的驱动版本（{e}）。Windows 更新会提供微软认证的驱动；也可以打开 AMD Software 检查更新，或者点“官方页面”从 AMD 下载", e = x.error);
        st.lookup_failed = true;
        return st;
    }
    let offer = gfx.and_then(|c| c.offer.as_ref());
    st.latest = format!("Adrenalin {}", x.latest);
    st.release_date = x.date.clone();
    st.details_url = x.page.clone();
    st.update_available = x.newer;
    st.install = offer.filter(|o| x.newer && o.can_install).map(|o| o.id.clone()).unwrap_or_default();
    st.note = if x.newer {
        match offer {
            Some(o) if o.can_install => tr!("AMD 官网有新版：点“安装”，机灵从 AMD 官网下载、核对后打开 AMD 的安装程序"),
            _ => match gfx.map(|c| c.note.as_str()).filter(|n| !n.is_empty()) {
                Some(n) => n.to_string(),
                None => tr!("AMD 官网有新版：用 AMD Software 安装，或者点“官方页面”从 AMD 下载"),
            },
        }
    } else if x.current.is_empty() {
        tr!("这块显卡的驱动里没有 AMD Software 的版本号（可能是 Windows 更新装的），机灵没法和 AMD 官网比对")
    } else if x.unsure {
        tr!("现在的驱动 {current} 和 AMD 官网的 Adrenalin {v} 比不出新旧：点“官方页面”自己对照", current = x.current, v = x.latest)
    } else {
        tr!("已经是 AMD 官网上最新的 WHQL 驱动")
    };
    st
}

/// The Intel card's status line and rows from the catalog comparison. `by_name`: the line says which
/// devices were compared, because the catalog lists only some of an Intel PC's (13900KS: Wi-Fi and
/// Bluetooth; not its network port, chipset or Management Engine).
fn intel_found(c: &intelcat::Check, by_name: bool) -> (String, Vec<VendorFound>) {
    if !c.error.is_empty() {
        return (tr!("这次没能读取 Intel 官方驱动目录：{e}", e = c.error), Vec::new());
    }
    let found: Vec<VendorFound> = c
        .offers
        .iter()
        .map(|o| {
            let (device, current, version) = (&o.device, &o.current, &o.version);
            VendorFound {
                text: if current.is_empty() { tr!("{device}：还没装驱动 → {version}", device, version) } else { tr!("{device}：{current} → {version}", device, current, version) },
                package: if o.date.is_empty() { o.package.clone() } else { format!("{} · {}", o.package, o.date) },
                url: o.url.clone(),
                id: o.instance.clone(),
                can_install: o.can_install,
            }
        })
        .collect();
    let date = &c.data_date;
    let checked = if !found.is_empty() {
        tr!("按 Intel 官方驱动目录（{date} 版）比对，这些有新版：", date)
    } else if c.devices.is_empty() && c.software.is_empty() {
        tr!("Intel 官方驱动目录（{date} 版）里没有这台电脑的设备，没有可以比对的", date)
    } else if by_name {
        let names: Vec<&str> = c.devices.iter().chain(&c.software).map(String::as_str).collect();
        tr!("按 Intel 官方驱动目录（{date} 版）比对过 {devices}，没有比现在用的更新的驱动", date, devices = names.join(&tr!("、")))
    } else {
        tr!("按 Intel 官方驱动目录（{date} 版）比对过，没有比现在用的更新的驱动", date)
    };
    (checked, found)
}

/// `intel` = the comparison with Intel's driver catalog: a newer driver it lists for this Intel
/// GPU shows as the latest version, with Intel's download page.
fn other_gpu_status(g: &Gpu, intel: Option<&intelcat::Check>) -> GpuStatus {
    let (mut note, mut page) = match g.vendor.as_str() {
        "amd" => (tr!("AMD 显卡：Windows 更新会提供微软认证的驱动；最新版用 AMD 官方的 Adrenalin 软件获取"), "https://www.amd.com/zh-cn/support/download/drivers.html".to_string()),
        "intel" => (tr!("Intel 显卡/核显：Windows 更新会提供微软认证的驱动；最新版用 Intel 驱动与支持助理获取"), "https://www.intel.cn/content/www/cn/zh/support/detect.html".to_string()),
        _ => (tr!("这块显示设备的驱动由 Windows 更新负责"), String::new()),
    };
    let (mut latest, mut date, mut update_available, mut install) = (String::new(), g.driver_date.clone(), false, String::new());
    if let Some(c) = intel.filter(|c| g.vendor == "intel" && c.error.is_empty()) {
        let pnp = g.pnp.to_uppercase();
        match c.offers.iter().find(|o| !pnp.is_empty() && o.instance == pnp) {
            Some(o) => {
                (latest, date, update_available, page) = (o.version.clone(), o.date.clone(), true, o.url.clone());
                note = if o.can_install {
                    install = o.instance.clone();
                    if o.silent {
                        tr!("Intel 官方驱动目录里有新版：点“安装”，机灵从 Intel 官网下载、核对后直接安装，不会弹出 Intel 的窗口")
                    } else {
                        tr!("Intel 官方驱动目录里有新版：点“安装”，机灵从 Intel 官网下载、核对后打开 Intel 的安装程序")
                    }
                } else {
                    tr!("Intel 官方驱动目录里有新版：用 Intel 驱动与支持助理安装，或者点“官方页面”从 Intel 下载安装")
                };
            }
            None => note = tr!("Intel 官方驱动目录（{date} 版）里没有比这个更新的版本", date = c.data_date),
        }
    }
    GpuStatus {
        name: g.name.clone(),
        vendor: g.vendor.clone(),
        installed: if g.friendly_version.is_empty() { g.driver_version.clone() } else { format!("{} · {}", g.friendly_version, g.driver_version) },
        latest,
        update_available,
        download_url: String::new(),
        details_url: page,
        release_date: date,
        driver_name: String::new(),
        note,
        lookup_failed: g.vendor == "intel" && intel.is_some_and(|c| !c.error.is_empty()),
        install,
    }
}

pub fn scan(s: &Settings) -> DriverScan {
    let net = network_errors();
    // Windows Update's online search is most of the scan (9.0 of 11.1 s on the 13900KS, 2026-12-17)
    // and needs nothing from the rest: start it first on its own thread (COM is set up per thread)
    let wu_job = std::thread::spawn(wu::scan);
    let mut out = DriverScan::default();
    // one request to the maker's site: alongside the Windows Update search, not after it
    let bios = std::thread::spawn(crate::bios::check);
    let (mut pci, mut usb, mut bridges) = (Vec::new(), Vec::new(), Vec::new());
    let (mut board_maker, mut model_maker, mut board_product, mut system_model, mut cpu) = Default::default();
    let mut raw = Vec::new();
    let mut build = String::new();
    let mut intel = None;
    let mut amd_gfx = None;
    let mut maker_new: Vec<MakerNew> = vec![];
    let w = system::wmi();
    if let Err(e) = &w {
        log(&e);
        out.devices_unread = true;
    }
    if let Ok(w) = w {
        let gpus = system::gpus_numbered(&w);
        // a PC without a graphics card answers with an empty list, a broken query with an error
        out.devices_unread = gpus.is_empty() && system::wmi_query(&w, "SELECT Name FROM Win32_VideoController").is_err();
        build = system::os_build();
        match system::problem_devices(&w) {
            Ok(v) => out.problem_devices = v,
            Err(_) => out.devices_unread = true,
        }
        let (groups, p, u, b, r) = inventory(&w);
        out.groups = groups;
        pci = p;
        usb = u;
        bridges = b;
        raw = r;
        // every PC has devices
        out.devices_unread |= raw.is_empty();
        if pci.iter().any(|x| x == "8086") || usb.iter().any(|x| x.eq_ignore_ascii_case("8087")) {
            intel = Some(intelcat::check(&raw, build.parse().unwrap_or(0)));
        }
        if let Some(r) = wmi_rows(&w, "SELECT Manufacturer, Product FROM Win32_BaseBoard").into_iter().next() {
            board_maker = var_str(r.get("Manufacturer"));
            board_product = var_str(r.get("Product"));
            out.board = format!("{} {}", board_maker, board_product).trim().to_string();
        }
        if let Some(r) = wmi_rows(&w, "SELECT Manufacturer, Model FROM Win32_ComputerSystem").into_iter().next() {
            model_maker = var_str(r.get("Manufacturer"));
            system_model = var_str(r.get("Model"));
        }
        if let Some(r) = wmi_rows(&w, "SELECT Name FROM Win32_Processor").into_iter().next() {
            cpu = var_str(r.get("Name")).trim().to_string();
        }
        // integrated Radeon graphics are looked up on the processor's page
        amd_gfx = crate::amddrv::check_gfx(&gpus, &cpu, build.parse::<u32>().map(|b| b >= 22000).unwrap_or(true));
        for g in &gpus {
            let st = match g.vendor.as_str() {
                "nvidia" => nvidia_status(g, &build, s.nvidia_studio),
                "amd" => amd_gpu_status(g, amd_gfx.as_ref()),
                _ => other_gpu_status(g, intel.as_ref()),
            };
            if st.update_available && !g.pnp.is_empty() {
                maker_new.push(MakerNew { instance: g.pnp.to_uppercase(), version: st.latest.clone(), date: st.release_date.clone() });
            }
            out.gpus.push(st);
        }
    }
    for o in intel.iter().flat_map(|c| &c.offers) {
        maker_new.push(MakerNew { instance: o.instance.to_uppercase(), version: o.version.clone(), date: o.date.clone() });
    }
    let board = board_link(&board_maker, &model_maker, &board_product, &system_model);
    let apps = crate::apps::installed_apps();
    let amd = crate::amddrv::check(&board_product, &cpu, &raw, &apps);
    out.guides = crate::guide::build(&crate::guide::Ctx {
        devs: &raw,
        apps: &apps,
        board: board.clone().map(|(label, url, model)| crate::guide::Board { label, url, model }),
        board_product,
        cpu,
        win11: build.parse::<u32>().map(|b| b >= 22000).unwrap_or(true),
        razer: crate::razer::read(&apps),
    });
    let covered: Vec<String> = out.guides.iter().map(|g| g.key.clone()).collect();
    let intel_pc = crate::msr::ident().0 == crate::msr::Vendor::Intel || out.gpus.iter().any(|g| g.vendor == "intel");
    out.vendor_links = vendor_links(board, &pci, &usb, &bridges, &covered, intel.as_ref(), intel_pc, amd.as_ref(), amd_gfx.as_ref());
    out.bios = bios.join().ok();
    out.incomplete = incomplete_lookups(&out.gpus, intel.as_ref(), amd.as_ref(), amd_gfx.as_ref(), out.bios.as_ref());
    if out.devices_unread {
        out.incomplete.insert(0, tr!("设备列表"));
    }
    out.incomplete.extend(out.guides.iter().filter_map(|g| g.suite.as_ref()).flat_map(|s| s.unread.clone()));
    out.intel_offers = intel.map(|c| c.offers).unwrap_or_default();
    out.amd_offers = amd.and_then(|c| c.offer).into_iter().chain(amd_gfx.and_then(|c| c.offer)).collect();
    out.pending_restart = wu::pending_restart();
    for t in crate::wufix::pending_restart_titles() {
        if !out.pending_restart.contains(&t) {
            out.pending_restart.push(t);
        }
    }
    let mut wu_keys: Vec<&'static str> = vec![];
    match wu_job.join().unwrap_or_else(|_| Err(tr!("Windows 更新出错 {code}", code = "-"))) {
        Ok((d, sys, whole)) => {
            out.wu_partial = !whole;
            let offers: Vec<crate::catdrv::Offered> = d.iter().map(crate::catdrv::Offered::of).collect();
            let running = crate::catdrv::newer_running(&offers);
            let known = if d.is_empty() { vec![] } else { system::known_devices() };
            let absent: Vec<Option<&system::KnownDevice>> = d.iter().map(|x| absent_device(&x.hwid, &known)).collect();
            // an absent device's group comes from its own record, as a present one's from the device
            wu_keys = d.iter().zip(&absent).map(|(x, a)| a.and_then(|a| category(&a.class, &a.name)).unwrap_or_else(|| wu_group(x, &raw))).collect();
            out.wu_drivers = d
                .into_iter()
                .zip(running)
                .zip(absent)
                .zip(&wu_keys)
                .map(|(((x, current), absent), key)| {
                    if let Some(c) = &current {
                        log(&format!("  Windows Update offers {} for {} ({}) but the device runs {c}: marked as older", x.title, x.hwid, x.date));
                    }
                    let instead = if current.is_none() && absent.is_none() { maker_instead(&x, &known, &maker_new) } else { None };
                    if let Some(a) = absent {
                        log(&format!("  Windows Update offers {} for {} ({}), a device that isn't in the PC now: {} ({})", x.title, x.hwid, x.date, a.name, a.id));
                    }
                    if let Some(m) = instead {
                        log(&format!("  Windows Update offers {} for {} ({}); the maker's {} ({}) is offered for it too", x.title, x.hwid, x.date, m.version, m.date));
                    }
                    DriverUpdate {
                        category: group_name(key),
                        id: x.id,
                        title: x.title,
                        maker: x.maker,
                        class: x.class,
                        date: x.date,
                        size: x.size,
                        size_text: x.size_text,
                        older: current.is_some(),
                        current: current.unwrap_or_default(),
                        absent: absent.map(|a| if a.name.is_empty() { a.id.clone() } else { a.name.clone() }).unwrap_or_default(),
                        instead: instead.map(|m| m.version.clone()).unwrap_or_default(),
                        instead_date: instead.map(|m| m.date.clone()).unwrap_or_default(),
                        hwid: x.hwid,
                    }
                })
                .collect();
            out.system_updates = sys;
        }
        Err(e) => {
            log(&e);
            out.wu_error = e;
        }
    }
    // count updates per group so the inventory can say "1 个更新"
    for (_, key) in out.wu_drivers.iter().zip(&wu_keys).filter(|(d, _)| d.counts()) {
        if let Some(g) = out.groups.iter_mut().find(|g| g.key == *key) {
            g.updates += 1;
        }
    }
    out.groups.retain(|g| !g.devices.is_empty() || g.updates > 0);
    out.maker_new = maker_new;
    out.again = out.wu_partial || wu::is_offline(&out.wu_error) || (!out.incomplete.is_empty() && network_errors() != net);
    let (drivers, updates, gpus, groups) = (out.wu_drivers.len(), out.system_updates.len(), out.gpus.len(), out.groups.len());
    log(&tr!("驱动扫描：Windows 更新驱动 {drivers} 个，系统更新 {updates} 个，显卡 {gpus} 块，设备分组 {groups} 个", drivers, updates, gpus, groups));
    out
}

/// The window repeats a scan by itself (`again`) to add what the connection lost the last time. When
/// it is worse this time, Windows Update's part or the makers' part stays as the scan before it (`old`,
/// at most 16 minutes old) knew it: an update that was found mustn't go away again, nor come back
/// with the tick the user took off.
pub fn keep_found(new: &mut DriverScan, old: &DriverScan) {
    // nothing to keep from a scan that never ran
    if old.gpus.is_empty() && old.groups.is_empty() {
        return;
    }
    let wu = |s: &DriverScan| if !s.wu_error.is_empty() { 0 } else if s.wu_partial { 1 } else { 2 };
    if wu(old) > wu(new) {
        log("  Windows Update's part is kept from the scan before");
        new.wu_drivers = old.wu_drivers.clone();
        new.system_updates = old.system_updates.clone();
        new.wu_error = old.wu_error.clone();
        new.wu_partial = old.wu_partial;
        // each group counts its Windows Update drivers
        new.groups = old.groups.clone();
    }
    let missing = |a: &DriverScan, b: &DriverScan| a.incomplete.iter().filter(|x| !b.incomplete.contains(x)).count();
    let offers = |s: &DriverScan| s.gpus.iter().filter(|g| g.update_available).count() + s.intel_offers.len() + s.amd_offers.len();
    let (lost, gained) = (missing(new, old), missing(old, new));
    if lost > gained || (lost > 0 && lost == gained && offers(old) > offers(new)) {
        log(&format!("  the makers' part is kept from the scan before: this time {} not read", new.incomplete.join(", ")));
        new.gpus = old.gpus.clone();
        new.maker_new = old.maker_new.clone();
        new.vendor_links = old.vendor_links.clone();
        new.intel_offers = old.intel_offers.clone();
        new.amd_offers = old.amd_offers.clone();
        new.bios = old.bios.clone();
        new.incomplete = old.incomplete.clone();
    }
    new.again &= wu(new) < 2 || !new.incomplete.is_empty();
}

// ------------------------------------------------------------------ install: NVIDIA

/// Is `url` an https address whose host is one of `domains` or a sub-domain of one?
/// The URL is parsed properly, so "https://evil.com?.nvidia.com/x" or
/// "https://nvidia.com@evil.com/x" are not mistaken for nvidia.com.
pub(crate) fn https_host_in(url: &str, domains: &[&str]) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else { return false };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    domains.iter().any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

/// The host part of a URL, for messages.
pub(crate) fn url_host(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.to_string())).unwrap_or_default()
}

pub(crate) fn download(url: &str, dest: &Path, item: &str, rep: &Reporter) -> Result<u64, String> {
    download_from(url, dest, item, rep, None, None)
}

/// Download, but only from an address `allowed` accepts — checked again on the final address
/// after any redirects, before a single byte is written.
pub(crate) fn download_checked(url: &str, dest: &Path, item: &str, rep: &Reporter, allowed: fn(&str) -> bool) -> Result<u64, String> {
    download_from(url, dest, item, rep, Some(allowed), None)
}

/// `download_checked` with a Referer header: AMD's download server sends a request without one
/// from www.amd.com to an "incomplete download" page instead of the file.
pub(crate) fn download_checked_ref(url: &str, dest: &Path, item: &str, rep: &Reporter, allowed: fn(&str) -> bool, referer: &str) -> Result<u64, String> {
    download_from(url, dest, item, rep, Some(allowed), Some(referer))
}

/// What a download says while it runs.
pub(crate) enum Says<'a> {
    /// Bytes so far and in all (0: the server didn't say), bytes a second of late, seconds without any.
    Got { got: u64, total: u64, speed: u64, quiet: u64 },
    /// The connection ended it: why, and in how many seconds it goes on.
    Again(&'a str, u64),
}

/// One file to download.
pub(crate) struct Get<'a> {
    pub url: &'a str,
    pub dest: &'a Path,
    /// the only addresses it may come from, also after every redirect
    pub allowed: Option<fn(&str) -> bool>,
    pub referer: Option<&'a str>,
    /// more bytes than this are refused
    pub max: u64,
    /// seconds to wait before each new try after the connection ended it; new bytes start the list again
    pub pauses: &'a [u64],
}

/// Why a download ended early.
enum Cut {
    /// another try gets the same answer
    No(String),
    /// the connection's fault
    Net(String),
    Stopped,
}

/// How far a download is, for the next try.
#[derive(Default)]
struct Part {
    got: u64,
    total: u64,
    /// the server's ETag or date of the file: with it the rest can be asked for, "" = only all of it
    tag: String,
    file: Option<fs::File>,
    /// how often the server gave the rest
    joined: u32,
}

/// The first lines of an answer.
struct Head {
    status: reqwest::StatusCode,
    url: String,
    length: u64,
    range: String,
    tag: String,
}

enum Msg {
    Head(Head),
    Data(Vec<u8>),
    End,
    /// what the user reads, and whether the connection did it
    Failed(String, bool),
}

/// Download a file. When the connection ends it half-way, the rest is asked for (`Range`), if the server still has
/// the same file. On an i3-12100 on a slow line (2026-12-31) 691 MB came at 29 KB/s: a file that starts from nothing
/// after every break never arrives there. `stop` is asked four times a second, also while nothing comes.
/// Err: what the user reads; None in it = `stop` ended it.
pub(crate) fn fetch(g: &Get, says: &mut dyn FnMut(Says), stop: &dyn Fn() -> bool) -> Result<u64, Option<String>> {
    if let Some(ok) = g.allowed {
        if !ok(g.url) {
            return Err(Some(tr!("下载地址（{host}）不是官方网站，已拒绝", host = url_host(g.url))));
        }
    }
    let client = http().map_err(Some)?;
    let mut part = Part::default();
    let (mut best, mut tries) = (0u64, 0usize);
    loop {
        let e = match fetch_part(&client, g, &mut part, says, stop) {
            Ok(()) => {
                if part.joined > 0 {
                    log(&format!("download of {}: whole, {} bytes, gone on {} times", url_host(g.url), part.got, part.joined));
                }
                return Ok(part.got);
            }
            Err(Cut::Stopped) => return Err(None),
            Err(Cut::No(e)) => return Err(Some(e)),
            Err(Cut::Net(e)) => e,
        };
        // further than ever before: a server that always breaks at the same place ends the tries
        if part.got > best + (256 << 10) {
            (best, tries) = (part.got, 0);
        }
        let Some(&n) = g.pauses.get(tries) else { return Err(Some(e)) };
        tries += 1;
        log(&format!("download of {}: ended at {} of {} bytes, again in {n} s", url_host(g.url), part.got, part.total));
        says(Says::Again(&e, n));
        let end = std::time::Instant::now() + Duration::from_secs(n);
        while std::time::Instant::now() < end {
            if stop() {
                return Err(None);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// One connection of `fetch`. The reading has a thread of its own: a read can wait two minutes for a server that
/// went quiet, and 跳过 must not.
fn fetch_part(client: &reqwest::blocking::Client, g: &Get, part: &mut Part, says: &mut dyn FnMut(Says), stop: &dyn Fn() -> bool) -> Result<(), Cut> {
    use reqwest::header;
    use std::time::Instant;
    let rest = part.got > 0 && !part.tag.is_empty() && part.file.is_some();
    let mut req = client.get(g.url);
    if let Some(r) = g.referer {
        req = req.header(header::REFERER, r);
    }
    if rest {
        req = req.header(header::RANGE, format!("bytes={}-", part.got)).header(header::IF_RANGE, &part.tag);
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(8);
    std::thread::spawn(move || {
        let net = network_errors();
        let mut resp = match req.send() {
            Ok(r) => r,
            Err(e) => {
                let said = tr!("下载失败：{e}", e = web_error(e));
                let _ = tx.send(Msg::Failed(said, network_errors() != net));
                return;
            }
        };
        let text = |h: header::HeaderName| resp.headers().get(h).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        // a weak ETag names no exact bytes
        let etag = Some(text(header::ETAG)).filter(|t| !t.starts_with("W/") && !t.is_empty());
        let head = Head {
            status: resp.status(),
            url: resp.url().to_string(),
            length: resp.content_length().unwrap_or(0),
            range: text(header::CONTENT_RANGE),
            tag: etag.unwrap_or_else(|| text(header::LAST_MODIFIED)),
        };
        if tx.send(Msg::Head(head)).is_err() {
            return;
        }
        loop {
            let mut buf = vec![0u8; 64 << 10];
            let m = match resp.read(&mut buf) {
                Ok(0) => Msg::End,
                Ok(n) => {
                    buf.truncate(n);
                    Msg::Data(buf)
                }
                Err(e) => Msg::Failed(read_error(e), true),
            };
            let last = !matches!(m, Msg::Data(_));
            if tx.send(m).is_err() || last {
                return;
            }
        }
    });
    let (mut last, mut said) = (Instant::now(), Instant::now());
    let mut late = std::collections::VecDeque::from([(last, part.got)]);
    let mut open = false;
    loop {
        if stop() {
            return Err(Cut::Stopped);
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Msg::Head(h)) => {
                if g.allowed.is_some_and(|ok| !ok(&h.url)) {
                    return Err(Cut::No(tr!("下载地址被跳转到了非官方网站（{host}），已停止下载", host = url_host(&h.url))));
                }
                let the_rest = rest && h.status.as_u16() == 206 && h.range == format!("bytes {}-{}/{}", part.got, part.total.saturating_sub(1), part.total);
                if !the_rest {
                    if rest && matches!(h.status.as_u16(), 206 | 416) {
                        part.tag.clear(); // another part than the one asked for: all of it next time
                        return Err(Cut::Net(network_error(&format!("asked for the rest from {}, got {} {}", part.got, h.status, h.range), tr!("下载不完整，请重试"))));
                    }
                    if !h.status.is_success() {
                        return Err(Cut::No(tr!("下载失败：服务器返回 {status}", status = h.status)));
                    }
                    let f = fs::File::create(g.dest).map_err(|e| Cut::No(tr!("无法写入文件：{e}", e)))?;
                    *part = Part { got: 0, total: h.length, tag: h.tag, file: Some(f), joined: 0 };
                } else {
                    part.joined += 1;
                }
                open = true;
                last = Instant::now();
                late = std::collections::VecDeque::from([(last, part.got)]);
            }
            Ok(Msg::Data(b)) => {
                part.got += b.len() as u64;
                if part.got > g.max {
                    return Err(Cut::No(tr!("安装包大得不正常（{size}），已停止", size = fmt_size(part.got))));
                }
                let Some(f) = part.file.as_mut() else { return Err(Cut::No(tr!("内部错误"))) };
                f.write_all(&b).map_err(|e| Cut::No(tr!("无法写入文件：{e}", e)))?;
                last = Instant::now();
            }
            Ok(Msg::End) if part.total > 0 && part.got != part.total => {
                return Err(Cut::Net(network_error(&format!("{} of {} bytes", part.got, part.total), tr!("下载不完整，请重试"))));
            }
            Ok(Msg::End) => {
                if let Some(f) = part.file.take() {
                    f.sync_all().map_err(|e| Cut::No(tr!("无法写入文件：{e}", e)))?;
                }
                return Ok(());
            }
            Ok(Msg::Failed(e, net)) => return Err(if net { Cut::Net(e) } else { Cut::No(e) }),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(Cut::No(tr!("内部错误"))),
        }
        if open && said.elapsed() > Duration::from_millis(400) {
            said = Instant::now();
            // of late: over the last ten seconds, since a line that changes makes the average of an hour useless
            late.push_back((said, part.got));
            while late.len() > 2 && late[1].0.elapsed() > Duration::from_secs(10) {
                late.pop_front();
            }
            let speed = (part.got - late[0].1) as f64 / late[0].0.elapsed().as_secs_f64().max(0.1);
            says(Says::Got { got: part.got, total: part.total, speed: speed as u64, quiet: last.elapsed().as_secs() });
        }
    }
}

/// How far a download is, in words.
fn download_text(got: u64, total: u64, speed: u64, quiet: u64) -> String {
    let (got_s, total_s, speed_s) = (fmt_size(got), fmt_size(total), fmt_size(speed));
    let left = total.saturating_sub(got) / speed.max(1);
    if quiet >= 10 || speed == 0 {
        tr!("正在下载 {got} / {total}，{n} 秒没有收到数据了，还在等…", got = got_s, total = total_s, n = quiet)
    } else if left >= 2 * 3600 {
        tr!("正在下载 {got} / {total}（{speed}/秒，还要约 {n} 小时）", got = got_s, total = total_s, speed = speed_s, n = (left + 1800) / 3600)
    } else if left >= 60 {
        tr!("正在下载 {got} / {total}（{speed}/秒，还要约 {n} 分钟）", got = got_s, total = total_s, speed = speed_s, n = left / 60 + 1)
    } else {
        tr!("正在下载 {got} / {total}（{speed}/秒，还要约 {n} 秒）", got = got_s, total = total_s, speed = speed_s, n = left)
    }
}

/// The download the user may skip: its item, and whether they did.
static SKIP: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);
static SKIPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn skip() -> std::sync::MutexGuard<'static, Option<(String, bool)>> {
    SKIP.lock().unwrap_or_else(|e| e.into_inner())
}

/// 跳过 on the download of `item`. False when it isn't downloading (any more).
pub(crate) fn skip_download(item: &str) -> bool {
    match skip().as_mut() {
        Some((i, asked)) if i == item => {
            *asked = true;
            true
        }
        _ => false,
    }
}

/// Whether the last download ended because the user skipped it; asking forgets it.
pub(crate) fn take_skipped() -> bool {
    SKIPPED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

fn download_from(url: &str, dest: &Path, item: &str, rep: &Reporter, allowed: Option<fn(&str) -> bool>, referer: Option<&str>) -> Result<u64, String> {
    // a look into a small package during a scan tries again by itself, and nobody sees it to skip it
    let quiet = rep.is_silent();
    if !quiet {
        *skip() = Some((item.to_string(), false));
    }
    let asked = || !quiet && matches!(&*skip(), Some((i, true)) if i == item);
    let g = Get { url, dest, allowed, referer, max: u64::MAX, pauses: if quiet { &[] } else { &RETRY_AFTER } };
    let got = fetch(
        &g,
        &mut |s| match s {
            Says::Got { got, total, speed, quiet } if total > 0 => rep.percent(item, "download", &download_text(got, total, speed, quiet), got as f64 * 100.0 / total as f64),
            Says::Got { .. } => {}
            Says::Again(e, n) => rep.send(item, "download", &tr!("{e}。{n} 秒后自动再试…", e, n)),
        },
        &asked,
    );
    // asked for right at the end counts too: the window has said that it's skipped
    let skipped = !quiet && skip().take().is_some_and(|x| x.1);
    let got = if skipped { Err(None) } else { got };
    if got.is_err() {
        let _ = fs::remove_file(dest);
    }
    got.map_err(|e| {
        e.unwrap_or_else(|| {
            SKIPPED.store(true, std::sync::atomic::Ordering::SeqCst);
            tr!("已停止，没有安装")
        })
    })
}

fn is_nvidia_url(url: &str) -> bool {
    https_host_in(url, &["nvidia.com"])
}

/// The certificate name NVIDIA signs its driver packages with (compared exactly).
const NVIDIA_SIGNER: &str = "NVIDIA Corporation";

/// NVIDIA's friendly driver version, exactly "ddd.dd" (e.g. "560.94"). The version comes from the
/// internet and ends up in folder names we delete, so nothing else is accepted.
fn is_nvidia_version(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 6 && b[3] == b'.' && b[..3].iter().chain(&b[4..]).all(|c| c.is_ascii_digit())
}

/// NVIDIA's package, downloaded and checked: it only has to be run.
pub struct ReadyNvidia {
    st: GpuStatus,
    /// its result so far: the checks it passed
    r: ItemResult,
    dir: PathBuf,
    file: PathBuf,
}

/// Download and check NVIDIA's driver for `st`, for `install_nvidia`. Changes nothing on the system.
/// Err = refused or failed, with the reason.
pub fn get_nvidia(st: &GpuStatus, s: &Settings, rep: &Reporter) -> Result<ReadyNvidia, ItemResult> {
    let item = "nvidia";
    let mut r = ItemResult {
        id: item.into(),
        name: tr!("{name} 驱动 {version}", name = st.name, version = st.latest),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    };
    if !is_nvidia_version(&st.latest) {
        r.message = tr!("NVIDIA 返回的版本号格式不对（{latest}），为安全起见没有下载", latest = st.latest);
        rep.send(item, "error", &r.message);
        return Err(r);
    }
    if !is_nvidia_url(&st.download_url) {
        r.message = tr!("下载地址不是 NVIDIA 官方网站，已拒绝");
        rep.send(item, "error", &r.message);
        return Err(r);
    }
    // the elevated app runs this file: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        r.message = tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序");
        rep.send(item, "error", &r.message);
        return Err(r);
    }
    let dir = sub_dir("downloads").join(format!("nvidia_{}", st.latest));
    let _ = fs::create_dir_all(&dir);
    let fname = reqwest::Url::parse(&st.download_url)
        .ok()
        .and_then(|u| u.path_segments().and_then(|p| p.last().map(|x| x.to_string())))
        .filter(|x| !x.is_empty())
        .unwrap_or_else(|| "nvidia-driver.exe".into());
    let file = dir.join(util::safe_name(&fname));
    rep.send(item, "download", &tr!("正在从 NVIDIA 官网下载 {version}（约 1 GB）…", version = st.latest));
    if !trust::kept(&file, item) {
        if let Err(e) = download_checked(&st.download_url, &file, item, rep, is_nvidia_url) {
            r.message = e;
            rep.send(item, "error", &r.message);
            let _ = fs::remove_dir_all(&dir);
            return Err(r);
        }
    }
    r.checks.push(tr!("✔ 从 NVIDIA 官方服务器下载：{host}", host = url_host(&st.download_url)));

    rep.send(item, "verify", &tr!("正在检查数字签名和病毒扫描…"));
    let sig = verify::authenticode(&file);
    if sig.state != SigState::Valid || sig.signer != NVIDIA_SIGNER {
        r.message = tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail);
        rep.send(item, "error", &r.message);
        let _ = fs::remove_dir_all(&dir);
        return Err(r);
    }
    r.checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if s.defender_scan {
        rep.send(item, "verify", &verify::scan_message(&file));
        match trust::scanned(&file, item, "") {
            Ok(line) => r.checks.push(line),
            Err(stopped) => {
                // held: the file stays for the answer (about 1 GB); the junk page counts it until then
                if matches!(stopped, trust::Stop::No(_)) {
                    let _ = fs::remove_dir_all(&dir);
                }
                stopped.put(&mut r, item, rep);
                return Err(r);
            }
        }
    }
    rep.send(item, "ready", &ready_message());
    Ok(ReadyNvidia { st: st.clone(), r, dir, file })
}

/// Run the package `get_nvidia` left ready.
pub fn install_nvidia(ready: ReadyNvidia, s: &Settings, rep: &Reporter) -> ItemResult {
    let ReadyNvidia { st, mut r, dir, file } = ready;
    let item = "nvidia";
    rep.send(item, "install", &tr!("正在安装显卡驱动（通常 3–8 分钟，请勿关机）：屏幕黑几秒、远程连接断开，都属于正常现象…"));
    // NVIDIA's self-extractor unpacks into %SystemDrive%\NVIDIA\DisplayDriver\<version>, and a
    // folder made under C:\ lets every signed-in user change what is in it: a normal-rights program
    // could swap setup.exe or a DLL between unpacking and the elevated run. So that folder is made
    // admin-only first (one that isn't is moved aside and deleted: it only holds old unpacked
    // drivers), and TEMP / TMP point into the admin-only downloads folder.
    let unpack = PathBuf::from(format!("{}\\NVIDIA", util::system_drive()));
    if let Err(e) = util::secure_scratch(&unpack) {
        r.message = tr!("没能把 NVIDIA 的解压文件夹 {dir} 设成只有管理员能改，为了安全没有安装：{e}", dir = unpack.display(), e);
        rep.send(item, "error", &r.message);
        let _ = fs::remove_dir_all(&dir);
        return r;
    }
    let temp = util::installer_temp(&dir.join("tmp"));
    let mut cmd = Command::new(&file);
    cmd.args(["-s", "-noreboot", "-noeula"]).env("TEMP", &temp).env("TMP", &temp);
    // our elevated window's WebView2 folder setting must not leak into the installer
    cmd.env_remove("WEBVIEW2_USER_DATA_FOLDER");
    // NVML and NVAPI stay closed until the new version is confirmed below: Windows may switch the
    // card to the new driver a little after the installer exits, and a monitor sample in between
    // would load the old driver's copy again (0.8.18 review)
    let swap = crate::nvml::close_for_driver_swap();
    let o = util::run_cmd(cmd, Duration::from_secs(45 * 60));
    if !matches!(&o, Ok(o) if o.timed_out) {
        let _ = fs::remove_dir_all(&temp);
    }
    let (mut ok, reboot, msg) = match o {
        Ok(o) if o.timed_out => (false, false, tr!("安装 45 分钟没结束，已停止")),
        Ok(o) => match o.code {
            Some(0) => (true, false, tr!("安装程序已完成")),
            Some(1) | Some(3010) => (true, true, tr!("安装完成，需要重启电脑")),
            Some(c) => (false, false, tr!("NVIDIA 安装程序返回错误代码 {c}", c)),
            None => (false, false, tr!("安装程序异常退出")),
        },
        Err(e) => (false, false, e),
    };
    let mut msg = msg;
    r.reboot = reboot;
    if ok {
        rep.send(item, "check", &tr!("正在确认新驱动版本…"));
        // the card restarts with the new driver before the installer exits; give Windows a moment.
        // Every NVIDIA card counts, each by its own reading (0.8.18 review: only the first card
        // WMI listed was read): one NVIDIA driver serves them all.
        // Windows' own version when the card has no NVIDIA one (its basic display driver, still)
        let version = |g: system::Gpu| if g.friendly_version.is_empty() { (g.name, g.driver_version) } else { (g.name, g.friendly_version) };
        let read = || system::wmi().ok().map(|w| system::gpus_numbered(&w)).unwrap_or_default().into_iter().filter(|x| x.vendor == "nvidia").map(version).collect::<Vec<_>>();
        let mut cards = Vec::new();
        for _ in 0..6 {
            std::thread::sleep(Duration::from_secs(5));
            cards = read();
            if !cards.is_empty() && cards.iter().all(|(_, v)| *v == st.latest) {
                break;
            }
        }
        let behind: Vec<&(String, String)> = cards.iter().filter(|(_, v)| *v != st.latest).collect();
        let now = match behind.first() {
            Some((_, v)) => v.clone(),
            None if cards.is_empty() => String::new(),
            None => st.latest.clone(),
        };
        if !cards.is_empty() && behind.is_empty() {
            r.verified = true;
            r.checks.push(if cards.len() > 1 { tr!("✔ 已确认：{n} 张 NVIDIA 显卡的驱动现在都是 {now}", n = cards.len(), now) } else { tr!("✔ 已确认：显卡驱动现在是 {now}", now) });
        } else if !behind.is_empty() && behind.len() < cards.len() {
            r.checks.push(tr!("ℹ {cards} 读到的还是 {now}", cards = behind.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(&tr!("、")), now));
            if reboot || system::reboot_pending() {
                r.reboot = true;
            } else {
                ok = false;
                msg = tr!("安装程序结束了，但不是每张 NVIDIA 显卡都换上了 {v}", v = st.latest);
            }
        } else if reboot || system::reboot_pending() {
            r.checks.push(tr!("ℹ 现在读到的版本是 {now}，重启后再确认", now));
            r.reboot = true;
        } else {
            // exit 0 alone is not proof: the card still runs the old driver and nothing waits for a restart
            ok = false;
            msg = tr!("安装程序结束了，但显卡还在用 {now}，没能确认装上了 {v}", now, v = st.latest);
        }
    }
    let reopen = swap.reopen_note();
    drop(swap);
    if s.delete_installers {
        let _ = fs::remove_dir_all(&dir);
        // st.latest was checked to be exactly "ddd.dd" at the top
        let extracted = PathBuf::from(format!("{}\\NVIDIA\\DisplayDriver\\{}", util::system_drive(), st.latest));
        let _ = fs::remove_dir_all(&extracted);
        r.checks.push(tr!("✔ 安装包和解压出来的临时文件已删除"));
    }
    if let Some(note) = reopen.filter(|_| ok) {
        r.checks.push(note);
    }
    r.ok = ok;
    r.message = if ok { if r.verified { tr!("显卡驱动已更新到 {v}", v = st.latest) } else { msg } } else { tr!("安装失败：{msg}", msg) };
    if r.reboot && ok {
        system::mark_reboot_needed(&tr!("NVIDIA 显卡驱动更新"));
    }
    rep.send(item, if ok { "done" } else { "error" }, &r.message);
    r
}

#[cfg(test)]
mod tests {
    /// An automatic repeat on a worse connection takes nothing away, and one on a better connection
    /// replaces what was missing.
    #[test]
    fn a_repeat_keeps_what_was_found() {
        let gpu = |update_available: bool| GpuStatus { name: "RTX 5070".into(), vendor: "nvidia".into(), update_available, lookup_failed: !update_available, ..Default::default() };
        let wu = |id: &str| DriverUpdate { id: id.into(), ..Default::default() };
        let group = |updates: usize| DeviceGroup { key: "wifi".into(), updates, ..Default::default() };
        let ids = |s: &DriverScan| s.wu_drivers.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
        let nvidia = || vec!["NVIDIA".to_string()];
        // the first scan: Windows Update answered, NVIDIA's site didn't
        let first = DriverScan { wu_drivers: vec![wu("a")], gpus: vec![gpu(false)], groups: vec![group(1)], incomplete: nvidia(), again: true, ..Default::default() };
        // nothing answers the second time
        let mut s = DriverScan { wu_error: "offline".into(), gpus: vec![gpu(false)], groups: vec![group(0)], incomplete: nvidia(), again: true, ..Default::default() };
        keep_found(&mut s, &first);
        assert_eq!((ids(&s), s.wu_error.as_str(), s.groups[0].updates, s.again), (vec!["a".to_string()], "", 1, true));
        // the third time NVIDIA answers and Windows Update doesn't: both are known now
        let mut t = DriverScan { wu_error: "offline".into(), gpus: vec![gpu(true)], groups: vec![group(0)], again: true, ..Default::default() };
        keep_found(&mut t, &s);
        assert_eq!((ids(&t), t.gpus[0].update_available, t.again), (vec!["a".to_string()], true, false));
        // then NVIDIA is lost again while Windows Update has something new
        let mut u = DriverScan { wu_drivers: vec![wu("b")], gpus: vec![gpu(false)], groups: vec![group(1)], incomplete: nvidia(), again: true, ..Default::default() };
        keep_found(&mut u, &t);
        assert_eq!((ids(&u), u.gpus[0].update_available, u.incomplete.is_empty(), u.again), (vec!["b".to_string()], true, true, false));
        // a whole search takes the place of a partial one, not the other way round
        let part = DriverScan { wu_partial: true, ..first.clone() };
        let mut v = DriverScan { groups: vec![group(0)], gpus: vec![gpu(true)], ..Default::default() };
        keep_found(&mut v, &part);
        assert!(v.wu_drivers.is_empty() && !v.wu_partial && !v.again);
        // one maker for another: the side with the update to install stays
        let mut w = DriverScan { gpus: vec![gpu(false)], incomplete: nvidia(), ..Default::default() };
        keep_found(&mut w, &DriverScan { gpus: vec![gpu(true)], incomplete: vec!["AMD".into()], ..Default::default() });
        assert!(w.gpus[0].update_available && w.incomplete == ["AMD"]);
        // no scan before it
        let mut x = DriverScan { wu_error: "offline".into(), again: true, ..Default::default() };
        keep_found(&mut x, &DriverScan::default());
        assert!(x.wu_error == "offline" && x.again);
    }

    /// A failed request names its cause, and leaves the address to the caller.
    #[test]
    fn a_failed_request_names_its_cause() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/SAMPLE", l.local_addr().unwrap());
        // answers every connection by closing it
        std::thread::spawn(move || l.incoming().for_each(drop));
        let e = http().unwrap().get(&url).send().unwrap_err();
        let (short, long) = (e.to_string(), web_error(e));
        assert!(short.contains("SAMPLE") && !long.contains("SAMPLE") && !long.contains("127.0.0.1"), "{long}");
        // closed before it answered, or reset, whichever Windows reports
        let cut = tr!("连接被断开或者被拒绝，网络可能不稳定，也可能被防火墙或代理拦住了");
        assert!(long == cut || long.matches(": ").count() >= 1 && long.starts_with("error sending request"), "{long}");
        // nobody listens on this port any more
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(web_error(http().unwrap().get(format!("http://127.0.0.1:{port}/")).send().unwrap_err()), cut);
        // a name that can't exist (RFC 2606)
        let e = web_error(http().unwrap().get("http://rigwise.invalid/").send().unwrap_err());
        assert_eq!(e, tr!("找不到这个网站的地址（DNS 没有回应），网络可能不稳定"));
        // connected, but no answer in time
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let e = http().unwrap().get(format!("http://{}/", l.local_addr().unwrap())).timeout(Duration::from_millis(300)).send().unwrap_err();
        assert_eq!(web_error(e), tr!("等了很久都没有回应，网络可能不稳定"));
    }

    /// A maker's site that gave no answer is named, the BIOS list included.
    #[test]
    fn failed_lookups_are_named() {
        let bios = |lookup_failed, site| crate::bios::BiosStatus { lookup_failed, site: Some(site), ..Default::default() };
        use crate::bios::Site::{Asus, Colorful};
        assert!(incomplete_lookups(&[], None, None, None, Some(&bios(false, Asus))).is_empty());
        assert!(incomplete_lookups(&[], None, None, None, None).is_empty());
        let names = [Asus, Colorful].map(|s| incomplete_lookups(&[], None, None, None, Some(&bios(true, s))));
        assert!(names.iter().all(|n| n.len() == 1 && n[0].contains("BIOS")) && names[0] != names[1], "{names:?}");
    }

    /// A server on this PC that answers one connection after the other: what each is sent, and the requests it got.
    fn server(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let mut asked = vec![];
            for a in answers {
                let (mut c, _) = l.accept().unwrap();
                let mut b = [0u8; 2048];
                let n = c.read(&mut b).unwrap_or(0);
                asked.push(String::from_utf8_lossy(&b[..n]).to_lowercase());
                let _ = c.write_all(a.as_bytes());
            }
            asked
        });
        (url, t)
    }

    /// Runs `fetch` against `answers`: its result, the file, the waits it told of, the requests.
    fn fetched(name: &str, answers: &[(&str, &str)], pauses: &[u64], max: u64) -> (Result<u64, Option<String>>, String, usize, Vec<String>) {
        let all = answers.iter().map(|(head, body)| format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n{body}")).collect();
        let (url, t) = server(all);
        let dir = std::env::temp_dir().join(format!("rigwise-fetch-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("driver.cab");
        let mut waits = 0;
        let g = Get { url: &url, dest: &file, allowed: None, referer: None, max, pauses };
        let r = fetch(&g, &mut |s| waits += usize::from(matches!(s, Says::Again(..))), &|| false);
        let content = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_dir_all(&dir);
        (r, content, waits, t.join().unwrap())
    }

    /// A download that the connection ends half-way goes on where it was, and arrives whole.
    #[test]
    fn a_dropped_download_goes_on() {
        let half = ("200 OK\r\nETag: \"a\"\r\nContent-Length: 10", "01234");
        let (r, text, waits, asked) = fetched("rest", &[half, ("206 Partial Content\r\nETag: \"a\"\r\nContent-Range: bytes 5-9/10\r\nContent-Length: 5", "56789")], &[0], 99);
        assert_eq!((r, text.as_str(), waits), (Ok(10), "0123456789", 1));
        assert!(!asked[0].contains("range:") && asked[1].contains("range: bytes=5-") && asked[1].contains("if-range: \"a\""), "{asked:?}");
        // the server has another file by now, and sends all of it
        let (r, text, ..) = fetched("new", &[half, ("200 OK\r\nETag: \"b\"\r\nContent-Length: 10", "abcdefghij")], &[0], 99);
        assert_eq!((r, text.as_str()), (Ok(10), "abcdefghij"));
        // it names no version of the file: all of it again, never two halves of two files
        let (r, text, _, asked) = fetched("none", &[("200 OK\r\nContent-Length: 10", "01234"), ("200 OK\r\nContent-Length: 10", "abcdefghij")], &[0], 99);
        assert_eq!((r, text.as_str(), asked[1].contains("range:")), (Ok(10), "abcdefghij", false));
        // another part than the one asked for isn't joined on
        let (r, text, waits, asked) =
            fetched("other", &[half, ("206 Partial Content\r\nContent-Range: bytes 0-4/10\r\nContent-Length: 5", "XXXXX"), ("200 OK\r\nContent-Length: 10", "0123456789")], &[0, 0], 99);
        assert_eq!((r, text.as_str(), waits, asked[2].contains("range:")), (Ok(10), "0123456789", 2, false));
    }

    /// Whether a real server gives the rest of a file: RIGWISE_URL (or the Update Catalog package RIGWISE_GUID) is cut off after RIGWISE_CUT KB
    /// (1024) and taken up again.
    #[test]
    #[ignore]
    fn live_goes_on() {
        let url = std::env::var("RIGWISE_URL").or_else(|_| std::env::var("RIGWISE_GUID").map(|g| crate::catdrv::download_urls(&http().unwrap(), &g).unwrap().remove(0))).expect("RIGWISE_URL or RIGWISE_GUID");
        let file = std::env::temp_dir().join(format!("rigwise-goes-on-{}", std::process::id()));
        let g = Get { url: &url, dest: &file, allowed: None, referer: None, max: u64::MAX, pauses: &[] };
        let (client, mut part) = (http().unwrap(), Part::default());
        let after = std::env::var("RIGWISE_CUT").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(1024) << 10;
        assert!(matches!(fetch_part(&client, &g, &mut part, &mut |_| {}, &|| fs::metadata(&file).is_ok_and(|m| m.len() > after)), Err(Cut::Stopped)), "too small, or refused");
        let cut = part.got;
        let r = fetch_part(&client, &g, &mut part, &mut |_| {}, &|| false);
        println!("cut at {cut} of {} (tag {}), gone on {}, ok {}, {} bytes, SHA-1 {}, {}", part.total, part.tag, part.joined, r.is_ok(), part.got, verify::sha1_file(&file).unwrap_or_default(), url.rsplit('/').next().unwrap());
        println!("SHA-256 {}", verify::sha256_file(&file).unwrap_or_default());
        let _ = fs::remove_file(&file);
        assert!(r.is_ok() && part.joined == 1);
    }

    #[test]
    fn a_download_gives_up() {
        let half = ("200 OK\r\nContent-Length: 10", "01234");
        let (r, _, waits, _) = fetched("ends", &[half, half], &[0], 99);
        assert!(matches!(r, Err(Some(_))) && waits == 1);
        // a refusal isn't the connection's fault, and a file larger than allowed isn't taken
        let (r, _, waits, _) = fetched("no", &[("404 Not Found\r\nContent-Length: 0", "")], &[0], 99);
        assert!(matches!(r, Err(Some(e)) if e.contains("404")) && waits == 0);
        assert!(fetched("big", &[("200 OK\r\nContent-Length: 10", "0123456789")], &[], 9).0.is_err());
    }

    /// 跳过 ends a download while its server says nothing, long before a read gives up.
    #[test]
    fn a_silent_download_can_be_skipped() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let (end, wait) = std::sync::mpsc::channel::<()>();
        let t = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut c, _) = l.accept().unwrap();
            let _ = c.read(&mut [0u8; 2048]);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n01234");
            let _ = wait.recv_timeout(Duration::from_secs(20));
        });
        let file = std::env::temp_dir().join(format!("rigwise-skip-{}", std::process::id()));
        let start = std::time::Instant::now();
        let mut heard = 0;
        let g = Get { url: &url, dest: &file, allowed: None, referer: None, max: 99, pauses: &[0] };
        let r = fetch(&g, &mut |s| heard = if let Says::Got { got, .. } = s { got } else { 0 }, &|| start.elapsed() > Duration::from_secs(1));
        assert!(r == Err(None) && heard == 5 && start.elapsed() < Duration::from_secs(5), "{r:?} {heard} {:?}", start.elapsed());
        let _ = (end.send(()), t.join(), fs::remove_file(&file));
        // only the download that runs can be skipped
        assert!(!skip_download("nothing runs"));
    }

    #[test]
    fn a_download_in_words() {
        let mb = 1u64 << 20;
        let at = |speed: u64, quiet: u64| download_text(180 * mb, 691 * mb, speed, quiet);
        assert!(at(29 << 10, 0).contains('5') && !at(29 << 10, 0).contains("300"), "{}", at(29 << 10, 0));
        assert!(at(mb, 0).contains('9') && at(20 * mb, 0).contains("25") && at(0, 12).contains("12") && at(mb, 15).contains("15"));
    }

    /// After an install RigWise goes on at once with a connection, waits for one that comes back, and
    /// gives up on one that doesn't.
    #[test]
    fn the_connection_is_waited_for() {
        let tick = Duration::from_millis(1);
        // (the probe says yes from this call on, the limit) -> (back, said that it's waiting)
        let run = |from: u32, limit: Duration| {
            let (n, lost) = (std::cell::Cell::new(0), std::cell::Cell::new(false));
            let up = || {
                n.set(n.get() + 1);
                n.get() >= from
            };
            (back_within(limit, tick, up, || lost.set(true)), lost.get())
        };
        assert_eq!(run(1, Duration::ZERO), (true, false));
        assert_eq!(run(4, Duration::from_secs(20)), (true, true));
        assert_eq!(run(u32::MAX, Duration::from_millis(20)), (false, true));
        // no connection before the first install: nothing to wait for
        let mut none = Connection { up: false };
        let t = std::time::Instant::now();
        none.wait(&Reporter::silent("test"));
        assert!(!none.up && t.elapsed() < Duration::from_secs(1));
    }

    /// The time limit counts per read: a slow download goes on, one that stopped sending ends.
    #[test]
    fn a_stalled_download_ends() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        std::thread::spawn(move || {
            // first a slow one: 12 bytes, 150 ms apart; then one that stops half-way
            let mut open = vec![];
            for (bytes, sent) in [(12, 12), (12, 6)] {
                let (mut s, _) = l.accept().unwrap();
                let _ = s.read(&mut [0u8; 2048]);
                s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {bytes}\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
                for _ in 0..sent {
                    std::thread::sleep(Duration::from_millis(150));
                    s.write_all(b"x").unwrap();
                }
                open.push(s);
            }
            std::thread::sleep(Duration::from_secs(20));
        });
        let limit = Duration::from_millis(900);
        let c = http_builder().timeout(limit).build().unwrap();
        let mut got = vec![];
        c.get(&url).send().unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got.len(), 12, "a download longer than the limit that keeps sending");
        let t = std::time::Instant::now();
        got.clear();
        assert!(c.get(&url).send().unwrap().read_to_end(&mut got).is_err());
        assert!(got.len() == 6 && t.elapsed() < Duration::from_secs(8), "{} bytes, {:?}", got.len(), t.elapsed());
    }

    #[test]
    fn wu_driver_finds_its_device() {
        use super::hwid_matches;
        let bt = r"USB\VID_8087&PID_0032\5&2B6C4A3F&0&10";
        assert!(hwid_matches(bt, r"USB\VID_8087&PID_0032"));
        assert!(hwid_matches(bt, r"USB\VID_8087&PID_0032&REV_0000"));
        assert!(!hwid_matches(bt, r"USB\VID_8087&PID_0033"));
        assert!(!hwid_matches(bt, r"HID\VID_8087&PID_0032"));
        let nic = r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\6&1A2B3C&0&0010";
        assert!(hwid_matches(nic, r"PCI\VEN_8086&DEV_15F3&REV_03"));
        assert!(hwid_matches(nic, r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043"));
        assert!(!hwid_matches(nic, r"PCI\VEN_8086&DEV_15F3&REV_02"));
        assert!(!hwid_matches("ROOT", r"PCI\VEN_8086"));
    }

    /// cargo test --lib live_driver_scan_total -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_driver_scan_total() {
        let n: usize = std::env::var("RIGWISE_LIVE_SAMPLES").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        for _ in 0..n {
            let t = std::time::Instant::now();
            let r = super::scan(&crate::settings::Settings::default());
            println!("scan {:>6} ms (wu drivers {}, system {}, error {:?})", t.elapsed().as_millis(), r.wu_drivers.len(), r.system_updates.len(), r.wu_error);
            for d in &r.wu_drivers {
                println!("  {} [{}] older: {} {}", d.title, d.class, d.older, d.current);
            }
            println!("  vendor links: {:?}", r.vendor_links.iter().map(|l| l.label.as_str()).collect::<Vec<_>>());
        }
    }

    /// Times each step of the driver scan (read-only; Windows Update and NVIDIA are asked online):
    /// cargo test --lib live_driver_scan_timing -- --ignored --nocapture
    /// (RIGWISE_PRINT_GROUPS=1 also lists every device of the driver page's groups)
    #[test]
    #[ignore]
    fn live_driver_scan_timing() {
        use std::time::Instant;
        let lap = |name: &str, t: Instant| println!("{name:<18} {:>6} ms", t.elapsed().as_millis());
        let t = Instant::now();
        let w = crate::system::wmi().unwrap();
        lap("wmi connect", t);
        let t = Instant::now();
        let gpus = crate::system::gpus_numbered(&w);
        lap("gpus", t);
        let build = crate::system::os_build();
        let t = Instant::now();
        for g in gpus.iter().filter(|g| g.vendor == "nvidia") {
            let _ = super::nvidia_status(g, &build, false);
        }
        lap("nvidia_status", t);
        let t = Instant::now();
        let _ = crate::system::problem_devices(&w);
        lap("problem_devices", t);
        let t = Instant::now();
        let inv = super::inventory(&w);
        lap("inventory", t);
        if std::env::var("RIGWISE_PRINT_GROUPS").is_ok() {
            for g in &inv.0 {
                println!("== {} ({})", g.name, g.key);
                for d in &g.devices {
                    println!("   {} | {} {} {} | {} y | inbox {} | {} {}", d.name, d.provider, d.version, d.date, d.years, d.inbox, d.vendor, d.ids);
                }
            }
        }
        let t = Instant::now();
        let _ = crate::apps::installed_apps();
        lap("installed_apps", t);
        let t = Instant::now();
        let _ = crate::wu::pending_restart();
        let _ = crate::wufix::pending_restart_titles();
        lap("pending_restart", t);
        let t = Instant::now();
        let r = crate::wu::scan();
        lap("wu::scan", t);
        if let Ok((d, ..)) = &r {
            let offers: Vec<crate::catdrv::Offered> = d.iter().map(crate::catdrv::Offered::of).collect();
            let t = Instant::now();
            let _ = crate::catdrv::newer_running(&offers);
            lap("newer_running", t);
        }
        let t = Instant::now();
        let r = super::scan(&crate::settings::Settings::default());
        lap("scan() total", t);
        println!("wu drivers {} / system updates {} / pending restart {} / groups {} / error {:?}", r.wu_drivers.len(), r.system_updates.len(), r.pending_restart.len(), r.groups.len(), r.wu_error);
    }

    use super::*;

    #[test]
    fn signed_as_part_of_windows() {
        assert!(super::windows_signed("Microsoft Windows"));
        assert!(!super::windows_signed("Microsoft Windows Hardware Compatibility Publisher") && !super::windows_signed(""));
    }

    #[test]
    fn enclosure_card_needs_a_storage_bridge() {
        let card = |usb: &[&str], bridges: &[&str]| {
            let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            super::vendor_links(None, &[], &s(usb), &s(bridges), &[], None, false, None, None).iter().any(|l| l.url.is_empty())
        };
        // the 13900KS: ASMedia's ASM1074 USB hub on the board, no enclosure
        assert!(!card(&["174C"], &[]));
        // a JMicron or ASMedia bridge on usbstor / uaspstor
        assert!(card(&["152D"], &["152D"]) && card(&["174C"], &["174C"]));
        assert!(super::storage_bridge("UASPStor.inf") && super::storage_bridge("usbstor.inf") && !super::storage_bridge("usbhub3.inf"));
    }

    fn dev(id: &str, class: &str, ids: &[&str], present: bool) -> system::KnownDevice {
        system::KnownDevice { id: id.into(), name: format!("{class} device"), class: class.into(), ids: ids.iter().map(|s| s.to_string()).collect(), present, infs: vec![], previous: String::new() }
    }

    fn wu_offer(hwid: &str, class: &str, date: &str) -> wu::DriverUpdate {
        wu::DriverUpdate { id: "x".into(), title: "AMD - Display - 32.0.31044.16".into(), maker: "AMD".into(), class: class.into(), date: date.into(), size: 0, size_text: String::new(), hwid: hwid.into(), model: String::new() }
    }

    // the 9800X3D / X870E Taichi OCF (2026-12-20): the processor's Radeon graphics switched off in
    // the BIOS, the RX 9070 XT in the slot
    fn taichi() -> Vec<system::KnownDevice> {
        vec![
            dev(r"PCI\VEN_1002&DEV_13C0&SUBSYS_364E1849&REV_CB\4&16012499&0&0041", "Display", &[r"pci\ven_1002&dev_13c0&subsys_364e1849&rev_cb", r"pci\ven_1002&dev_13c0&subsys_364e1849", r"pci\ven_1002&dev_13c0&cc_030000", r"pci\ven_1002&cc_0300"], false),
            dev(r"PCI\VEN_1002&DEV_7550&SUBSYS_89001ED3&REV_C0\6&1066783E&0&00000009", "Display", &[r"pci\ven_1002&dev_7550&subsys_89001ed3&rev_c0", r"pci\ven_1002&dev_7550&subsys_89001ed3", r"pci\ven_1002&cc_0300"], true),
        ]
    }

    #[test]
    fn offer_for_a_device_not_in_the_pc() {
        let k = taichi();
        assert_eq!(absent_device(r"PCI\VEN_1002&DEV_13C0&SUBSYS_364E1849&REV_CB", &k).map(|d| d.present), Some(false));
        // the card in the slot, an ID both share and an ID no device has are not absent
        assert!(absent_device(r"pci\ven_1002&dev_7550&subsys_89001ed3", &k).is_none());
        assert!(absent_device(r"pci\ven_1002&cc_0300", &k).is_none());
        assert!(absent_device(r"pci\ven_1002&dev_1586", &k).is_none());
        assert!(absent_device("", &k).is_none());
    }

    #[test]
    fn windows_update_classes_without_a_present_device() {
        let mut apo = wu_offer(r"swc\ven_msft&audio_effectpack_voiceclarity", "OtherHardware", "2026-10-16");
        apo.title = "Microsoft Corporation AudioProcessingObject Driver Update (1.0.4.55794)".into();
        assert_eq!(wu_group(&apo, &[]), "audio");
        assert_eq!(wu_group(&wu_offer(r"pci\ven_1002&dev_13c0", "Video", "2026-09-18"), &[]), "gpu");
        let mut other = wu_offer(r"acpi\amdi0030", "OtherHardware", "2026-09-18");
        other.title = "Advanced Micro Devices, Inc. System Driver Update".into();
        assert_eq!(wu_group(&other, &[]), "other");
    }

    /// The Arc B580's page on the COLORFUL X870E (2026-12-25).
    #[test]
    fn maker_driver_instead_of_the_catalogs() {
        use crate::catdrv::{CatDevice, CatalogDriver, CatalogScan};
        let (card, audio) = (r"PCI\VEN_8086&DEV_E20B&SUBSYS_60201849&REV_00\1", r"HDAUDIO\FUNC_01&VEN_8086&DEV_281D\2");
        let intel = [MakerNew { instance: card.into(), version: "32.0.101.9261".into(), date: "2026-12-11".into() }];
        let offer = |date: &str, kind: &'static str, on: &[&str]| CatalogDriver {
            guid: "g".into(), title: String::new(), provider: "Intel".into(), model: "m".into(), version: "32.0.101.8509".into(), date: date.into(), size: 1, size_text: String::new(),
            category: String::new(), kind, devices: on.iter().map(|i| CatDevice { instance: i.to_string(), name: "d".into(), current: String::new() }).collect(),
            hwid: String::new(), instead: String::new(), instead_date: String::new(), optional: false,
        };
        let marked_with = |o: CatalogDriver, maker: &[MakerNew], gpus: &[GpuStatus]| {
            let mut s = CatalogScan { drivers: vec![o], ..Default::default() };
            mark_catalog(&mut s, maker, gpus);
            (s.drivers[0].instead.clone(), s.drivers[0].instead_date.clone())
        };
        let marked = |o: CatalogDriver, maker: &[MakerNew]| marked_with(o, maker, &[]);
        let yes = ("32.0.101.9261".to_string(), "2026-12-11".to_string());
        assert_eq!(marked(offer("2026-02-05", "newer", &[card]), &intel), yes);
        // a card without a driver, and an instance written in another case
        assert_eq!(marked(offer("2026-12-11", "missing", &[&card.to_lowercase()]), &intel), yes);
        let no = (String::new(), String::new());
        // the display audio comes with the graphics driver, when every Intel graphics here has one that isn't older
        let gpu = |vendor: &str, update: bool, latest: &str, date: &str| GpuStatus {
            vendor: vendor.into(), update_available: update, latest: latest.into(), release_date: date.into(), ..Default::default()
        };
        let (arc, uhd) = (gpu("intel", true, "32.0.101.9261", "2026-12-11"), gpu("intel", true, "32.0.101.7095", "2026-12-04"));
        let sound = |gpus: &[GpuStatus]| marked_with(offer("2026-02-05", "newer", &[audio]), &intel, gpus);
        assert_eq!((sound(&[arc.clone()]), sound(&[arc.clone(), uhd.clone()]), sound(&[gpu("nvidia", false, "", ""), arc.clone()])), (yes.clone(), yes.clone(), yes.clone()));
        assert_eq!(marked_with(offer("2026-02-05", "newer", &[card, audio]), &intel, &[arc.clone()]), yes);
        // not without a graphics offer, beside a graphics without one or with an older one, or for a Realtek
        assert_eq!((sound(&[]), sound(&[arc.clone(), gpu("intel", false, "", "")]), sound(&[gpu("intel", true, "32.0.101.8000", "2026-01-05")])), (no.clone(), no.clone(), no.clone()));
        assert_eq!(marked_with(offer("2026-02-05", "newer", &[r"HDAUDIO\FUNC_01&VEN_10EC&DEV_0897\2"]), &intel, &[arc]), no);
        // a newer package
        assert_eq!(marked(offer("2026-12-20", "newer", &[card]), &intel), no);
        // no date, a driver already on the PC, no offer from the maker
        assert_eq!(marked(offer("", "newer", &[card]), &intel), no);
        assert_eq!(marked(offer("2026-02-05", "store", &[card]), &intel), no);
        assert_eq!(marked(offer("2026-02-05", "newer", &[card]), &[]), no);
    }

    /// What that page said under the list, in the same scan.
    #[test]
    fn a_newer_driver_elsewhere_is_no_news_beside_one_offered_here() {
        use crate::catdrv::{CatDevice, CatLag, CatalogDriver, CatalogScan};
        let (card, audio, child) = (r"PCI\VEN_8086&DEV_E20B&SUBSYS_60201849&REV_00\1", "HDAUDIO\\FUNC_01&VEN_8086&DEV_281E\\2", "HDAUDIO\\SUBFUNC_01&VEN_8086&DEV_281E&NID_0001\\3");
        let lag = |on: &str, name: &str, provider: &str, version: &str, date: &str| CatLag {
            instance: on.into(), name: name.into(), current: "32.0.101.6252".into(), provider: provider.into(), version: version.into(), date: date.into(),
        };
        let left = |l: CatLag, offered: &str, maker: &[MakerNew]| {
            let x = CatalogDriver {
                guid: "g".into(), title: String::new(), provider: "Intel Corporation".into(), model: "m".into(), version: offered.into(), date: "2026-02-05".into(), size: 1, size_text: String::new(),
                category: String::new(), kind: "newer", devices: vec![CatDevice { instance: audio.into(), name: "HD Audio Driver for Display Audio".into(), current: String::new() }],
                hwid: String::new(), instead: String::new(), instead_date: String::new(), optional: false,
            };
            let mut s = CatalogScan { drivers: vec![x], lagging: vec![l], ..Default::default() };
            mark_catalog(&mut s, maker, &[]);
            s.lagging.len()
        };
        let intel = [MakerNew { instance: card.into(), version: "32.0.101.9261".into(), date: "2026-12-11".into() }];
        let b580 = || lag(&card.to_lowercase(), "Intel(R) Arc(TM) B580 Graphics", "Intel Corporation", "32.0.101.8132", "2025-09-19");
        let sound = |v: &str| lag(child, "HD Audio Driver for Display Audio", "Intel Corporation", v, "2026-02-05");
        // the card has Intel's 9261 above; without that offer, or with an older one, the line stays
        assert_eq!((left(b580(), "32.0.101.8509", &intel), left(b580(), "32.0.101.8509", &[])), (0, 1));
        assert_eq!(left(lag(card, "Arc", "Intel Corporation", "33.0", "2026-12-20"), "32.0.101.8509", &intel), 1);
        // another device of the same name, whose package of the same version is in the list
        assert_eq!((left(sound("32.0.101.8509"), "32.0.101.8509", &[]), left(sound("32.0.101.8600"), "32.0.101.8509", &[])), (0, 1));
        // what that list is for: MediaTek's Wi-Fi for a Lenovo only
        assert_eq!(left(lag("PCI\\VEN_14C3&DEV_7927\\4", "MediaTek Wi-Fi 7 MT7927", "MediaTek, Inc.", "26.40.3.71", "2026-10-23"), "32.0.101.8509", &intel), 1);
    }

    #[test]
    fn maker_driver_instead_of_windows_update() {
        let k = taichi();
        let adrenalin = [MakerNew { instance: k[1].id.clone(), version: "Adrenalin 26.12.1".into(), date: "2026-12-16".into() }];
        let card = r"pci\ven_1002&dev_7550&subsys_89001ed3";
        assert_eq!(maker_instead(&wu_offer(card, "Display", "2026-10-20"), &k, &adrenalin).map(|m| m.version.as_str()), Some("Adrenalin 26.12.1"));
        // the same release on Windows Update, dated before amd.com's release, still counts
        assert!(maker_instead(&wu_offer(card, "Display", "2026-12-12"), &k, &adrenalin).is_some());
        // newer than the maker's, another class (a component package), no maker offer, no date
        assert!(maker_instead(&wu_offer(card, "Display", "2026-12-18"), &k, &adrenalin).is_none());
        assert!(maker_instead(&wu_offer(card, "SoftwareComponent", "2026-10-20"), &k, &adrenalin).is_none());
        // Windows Update's own names for the class
        assert!(maker_instead(&wu_offer(card, "Video", "2026-10-20"), &k, &adrenalin).is_some());
        assert!(maker_instead(&wu_offer(card, "OtherHardware", "2026-10-20"), &k, &adrenalin).is_some());
        let part = wu::DriverUpdate { title: "Advanced Micro Devices, Inc. - Extension - 32.0.31044.16".into(), ..wu_offer(card, "OtherHardware", "2026-10-20") };
        assert!(maker_instead(&part, &k, &adrenalin).is_none());
        assert!(maker_instead(&wu_offer(card, "Display", "2026-10-20"), &k, &[]).is_none());
        assert!(maker_instead(&wu_offer(card, "Display", ""), &k, &adrenalin).is_none());
        // NVIDIA's own form is read
        assert_eq!(nvidia_date("Tue Dec 02, 2025"), "2025-12-02");
        assert_eq!(nvidia_date("Tue%20Dec%2002%2C%202025"), "2025-12-02");
        assert_eq!(nvidia_date("2026-12-02T14:00:00"), "2026-12-02");
        assert_eq!((nvidia_date(""), nvidia_date("soon")), (String::new(), "soon".into()));
        let undated = [MakerNew { instance: k[1].id.clone(), version: "566.36".into(), date: "Tue Dec 02".into() }];
        assert!(maker_instead(&wu_offer(card, "Display", "2026-10-20"), &k, &undated).is_none());
        // an ID that two present devices share needs the maker's driver for both
        let mut two = k.clone();
        two[0].present = true;
        assert!(maker_instead(&wu_offer(r"pci\ven_1002&cc_0300", "Display", "2026-10-20"), &two, &adrenalin).is_none());
    }

    #[test]
    fn intel_card_only_where_it_helps() {
        let tool = |have: bool| vendortools::ToolState { installed: have.then(|| "26.1".to_string()), can_open: have };
        let check = |devices: &[&str]| intelcat::Check { data_date: "2026-12-14".into(), devices: devices.iter().map(|d| d.to_string()).collect(), ..Default::default() };
        let (wifi, bt) = ("Intel(R) Wi-Fi 6E AX210 160MHz", "Intel(R) Wireless Bluetooth(R)");
        let offer = intelcat::Offer { instance: "X".into(), device: wifi.into(), current: "24.80.0.4".into(), version: "24.90.0.3".into(), can_install: true, ..Default::default() };
        // AMD processor and graphics, and an Intel chip that Intel's catalog doesn't list
        assert!(intel_card(false, tool(false), &check(&[])).is_none());
        // Intel Wi-Fi in such a PC: which devices, and nothing to install or to open
        let l = intel_card(false, tool(false), &check(&[wifi, bt])).unwrap();
        assert!(l.reason.contains(&format!("{wifi}、{bt}")) && l.checked.contains("2026-12-14") && l.found.is_empty(), "{l:?}");
        assert_eq!((l.label.as_str(), l.tool.as_str(), l.url.as_str()), ("Intel 设备驱动", "", ""));
        assert!(!l.installed && !l.can_open && !l.can_install);
        // a newer driver is offered there all the same
        let l = intel_card(false, tool(false), &intelcat::Check { offers: vec![offer], ..check(&[wifi, bt]) }).unwrap();
        assert!(l.found.len() == 1 && l.found[0].can_install && l.found[0].text.contains("24.90.0.3") && !l.can_install);
        // Intel software is compared too but is no device (9800X3D + 4080 SUPER, 2026-12-23)
        let suite = || vec!["Killer Performance Suite".to_string()];
        let l = intel_card(false, tool(false), &intelcat::Check { software: suite(), ..check(&[wifi]) }).unwrap();
        assert!(l.reason.contains(wifi) && !l.reason.contains("Killer"), "{l:?}");
        assert!(intel_card(true, tool(false), &intelcat::Check { software: suite(), ..check(&[wifi]) }).unwrap().checked.contains("Killer"));
        assert!(intel_card(false, tool(false), &intelcat::Check { software: suite(), ..check(&[]) }).is_none());
        let newer = intelcat::Offer { instance: "MSI:X".into(), device: "Killer Performance Suite".into(), current: "1".into(), version: "2".into(), software: true, ..Default::default() };
        let l = intel_card(false, tool(false), &intelcat::Check { software: suite(), offers: vec![newer], ..check(&[]) }).unwrap();
        assert!(l.label == "Intel 软件" && l.reason.contains("Killer") && l.found.len() == 1, "{l:?}");
        // the catalog couldn't be read: that is said, and Intel's page is left
        let l = intel_card(false, tool(false), &intelcat::Check { error: "timeout".into(), ..check(&["I225-V"]) }).unwrap();
        assert!(l.reason.contains("I225-V") && l.checked.contains("timeout") && l.url.starts_with("https://www.intel.") && !l.can_install, "{l:?}");
        // the tool is installed: it can be opened on any PC
        let l = intel_card(false, tool(true), &check(&[])).unwrap();
        assert_eq!((l.tool.as_str(), l.version.as_str(), l.can_open, l.can_install), (vendortools::INTEL_DSA, "26.1", true, false));
        // an Intel PC gets the tool, with what was compared by name
        let l = intel_card(true, tool(false), &check(&[wifi])).unwrap();
        assert!(l.tool == vendortools::INTEL_DSA && l.can_install && l.checked.contains(wifi), "{l:?}");
        // nothing to compare isn't "no newer driver"
        assert_ne!(intel_card(true, tool(false), &check(&[])).unwrap().checked, intel_found(&check(&[wifi]), false).0);
        assert!(intel_card(true, tool(false), &check(&[])).unwrap().checked.contains("没有可以比对的"));
    }

    #[test]
    fn amd_cpu_without_amd_graphics_gets_a_chipset_card() {
        let chipset = crate::amddrv::Check { chipset: "X670E".into(), latest: "8.11.26.148".into(), ..Default::default() };
        let amd_card = |pci: &[&str]| {
            let pci: Vec<String> = pci.iter().map(|x| x.to_string()).collect();
            super::vendor_links(None, &pci, &[], &[], &[], None, false, Some(&chipset), None).into_iter().find(|l| l.url.contains("amd.com")).expect("an AMD card")
        };
        // The card follows what is installed on the PC running the test: AMD Software, when present,
        // keeps its own card.
        let only_cpu = amd_card(&["1022"]);
        if only_cpu.tool.is_empty() {
            assert_eq!(only_cpu.label, "AMD 芯片组驱动");
            assert!(!only_cpu.installed && !only_cpu.can_install);
            assert!(only_cpu.url.ends_with("/chipsets/am5/x670e.html"), "{}", only_cpu.url);
        }
        // AMD graphics (vendor 1002) still gets the AMD Software card
        assert_eq!(amd_card(&["1022", "1002"]).tool, crate::vendortools::AMD_SOFTWARE);
    }

    #[test]
    fn bios_release_date() {
        assert_eq!(bios_date("11/29/2025").as_deref(), Some("2025-11-29"));
        assert_eq!(bios_date(" 08/12/22 ").as_deref(), Some("2022-08-12"));
        assert_eq!(bios_date("2025-11-29"), None);
        assert_eq!(bios_date("13/01/2025"), None);
        // only UEFI firmware resources are looked up
        assert_eq!(system_firmware(r"PCI\VEN_8086&DEV_7A84"), None);
        let w = |p: &Path| p.to_string_lossy().to_lowercase();
        assert!(w(&image_file(r"\SystemRoot\System32\drivers\UsbHub3.sys", "USBHUB3")).ends_with(r"\windows\system32\drivers\usbhub3.sys"));
        assert!(w(&image_file(r"System32\drivers\IntelPMT.sys", "IntelPMT")).ends_with(r"\windows\system32\drivers\intelpmt.sys"));
        assert!(w(&image_file("", "SmbIch")).ends_with(r"\windows\system32\drivers\smbich.sys"));
        assert_eq!(w(&image_file(r"\??\C:\Tools\x.sys", "x")), r"c:\tools\x.sys");
    }

    #[test]
    fn board_download_page() {
        let (_, url, model) = board_link("ASUSTeK COMPUTER INC.", "ASUS", "ROG STRIX Z690-A GAMING WIFI D4", "System Product Name").unwrap();
        assert_eq!(url, "https://www.asus.com/supportonly/ROG%20STRIX%20Z690-A%20GAMING%20WIFI%20D4/helpdesk_download/");
        assert_eq!(model, "");
        let (_, url, model) = board_link("ASUSTeK COMPUTER INC.", "ASUSTeK COMPUTER INC.", "G513QY", "ROG Strix G513QY_G513QY").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.asus.com/supportonly/G513QY/helpdesk_download/", ""));
        let (_, url, model) = board_link("ASUSTeK COMPUTER INC.", "", "To be filled by O.E.M.", "").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.asus.com/support/download-center/", "To be filled by O.E.M."));
        let (_, url, model) = board_link("Micro-Star International Co., Ltd.", "Micro-Star International Co., Ltd.", "B850MPOWER (MS-7E83)", "MS-7E83").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.msi.com/Motherboard/B850MPOWER/support", ""));
        // a laptop's board is only a code: the general page, as before
        let (_, url, model) = board_link("Micro-Star International Co., Ltd.", "Micro-Star International Co., Ltd.", "MS-15M4", "Katana").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.msi.com/support/download", "MS-15M4"));
        let (_, url, model) = board_link("LENOVO", "LENOVO", "3724", "ThinkPad X1 Carbon").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://pcsupport.lenovo.com/", "ThinkPad X1 Carbon"));
        // Minisforum BD790i (2026-12-18): company names and the project code, not "Minisforum BD790i"
        let (_, url, model) = board_link("Meigao Innovation Technology (Shen Zhen) Co., Ltd", "Micro Computer (HK) Tech Limited", "DRFXI", "DeskMini Series").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.minisforum.com/pages/product-info", "BD790i"));
        let (_, url, model) = board_link("COLORFUL", "COLORFUL", "iGame X870E ULTRA-S", "iGame X870E ULTRA-S").unwrap();
        assert_eq!((url.as_str(), model.as_str()), ("https://www.colorfulgroup.com/home/download", "iGame X870E ULTRA-S"));
        assert!(board_link("Unknown", "Unknown", "X", "Y").is_none());
        // no regional site (".cn", "cn-zh") in any link
        for m in ["ASUS", "MSI", "GIGABYTE", "ASRock", "BIOSTAR", "COLORFUL", "Dell", "LENOVO", "HP"] {
            let (_, url, _) = board_link(m, m, "To be filled by O.E.M.", "").unwrap();
            assert!(!url.contains(".cn") && !url.contains("cn-zh"), "{url}");
        }
    }

    /// The first six addresses opened the board's own page in a browser on 2027-01-01. Only the first
    /// name was read from a board; the others are MSI's product names with the code in the same form.
    #[test]
    fn msi_boards_open_on_their_own_page() {
        let at = |p: &str| msi_page(p).map(|u| u.trim_start_matches("https://www.msi.com/Motherboard/").trim_end_matches("/support").to_string());
        for (product, page) in [
            ("B850MPOWER (MS-7E83)", "B850MPOWER"),
            ("MAG B650 TOMAHAWK WIFI (MS-7D75)", "MAG-B650-TOMAHAWK-WIFI"),
            ("PRO Z690-A DDR4(MS-7D25)", "PRO-Z690-A-DDR4"),
            ("B450 TOMAHAWK MAX II (MS-7C02)", "B450-TOMAHAWK-MAX-II"),
            ("MEG X870E GODLIKE (MS-7E48)", "MEG-X870E-GODLIKE"),
            ("Z97 GAMING 5 (MS-7917)", "Z97-GAMING-5"),
            ("  MAG  B550M MORTAR (ms-7c94) ", "MAG-B550M-MORTAR"),
        ] {
            assert_eq!(at(product).as_deref(), Some(page), "{product}");
        }
        // no name, no board code, another product's code, or a character whose address isn't known
        for p in [
            "", "(MS-7E83)", "MS-7E83", "MS-7E83 (MS-7E83)", "MS-15M4", "B850MPOWER", "Cubi 5 (MS-B183)", "B850MPOWER (MS-7E8)", "B850MPOWER (MS-7E83",
            "B850MPOWER (1.0)", "Default string (MS-7E83)", "To be filled by O.E.M. (MS-7E83)", "H61M-P31/W8 (MS-7788)", "B850M+ (MS-7E83)", "主板 (MS-7E83)", "X (微星-7E)",
        ] {
            assert_eq!(at(p), None, "{p}");
        }
    }

    #[test]
    fn nvidia_url_check() {
        assert!(is_nvidia_url("https://us.download.nvidia.com/Windows/621.47/x.exe"));
        assert!(!is_nvidia_url("http://us.download.nvidia.com/x.exe"));
        assert!(!is_nvidia_url("https://nvidia.com.evil.example/x.exe"));
        assert!(!is_nvidia_url("https://evilnvidia.com/x.exe"));
        assert!(!is_nvidia_url("https://evil.com?.nvidia.com/x"));
        assert!(!is_nvidia_url("https://evil.com#.nvidia.com/x"));
        assert!(!is_nvidia_url("https://nvidia.com@evil.com/x.exe"));
        assert!(!is_nvidia_url("https://evil.com\\.nvidia.com/x.exe"));
        assert!(is_nvidia_url("https://nvidia.com/x.exe"));
        assert!(is_nvidia_url("https://US.Download.NVIDIA.com./x.exe"));
        assert_eq!(url_host("https://us.download.nvidia.com/Windows/x.exe"), "us.download.nvidia.com");
    }
    #[test]
    fn nvidia_version_check() {
        assert!(is_nvidia_version("560.94"));
        assert!(is_nvidia_version("601.23"));
        assert!(!is_nvidia_version("60.23"));
        assert!(!is_nvidia_version("560.9"));
        assert!(!is_nvidia_version("..\\..\\x"));
        assert!(!is_nvidia_version("560.94\\..\\.."));
        assert!(!is_nvidia_version("560a94"));
        // offered: a newer version, or no NVIDIA driver at all (Windows' basic display driver); an
        // unreadable version isn't compared
        let offered = |installed: &str, running: &str| nvidia_verdict(installed, running, "621.47").0;
        assert!(offered("616.56", "32.0.16.1656") && offered("", "10.0.26100.9818"));
        assert!(!offered("621.47", "32.0.16.2147") && !offered("622.01", "32.0.16.2201") && !offered("", ""));
        assert!(!is_nvidia_version(""));
    }
    #[test]
    fn versions() {
        assert!(ver_tuple("621.47") > ver_tuple("560.94"));
        assert!(!(ver_tuple("621.47") > ver_tuple("621.47")));
        assert_eq!(system::nvidia_friendly("32.0.16.2147").as_deref(), Some("621.47"));
        assert_eq!(system::nvidia_friendly("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(system::nvidia_friendly("32.0.16.123").as_deref(), Some("601.23"));
    }
    #[test]
    fn categories() {
        assert_eq!(category("NET", "Intel(R) Wi-Fi 6E AX211 160MHz"), Some("wifi"));
        assert_eq!(category("NET", "Intel(R) Ethernet Controller I225-V"), Some("ethernet"));
        assert_eq!(category("NET", "WAN Miniport (IP)"), None);
        assert_eq!(category("System", "Intel(R) Management Engine Interface #1"), Some("me"));
        assert_eq!(category("MEDIA", "Realtek USB Audio"), Some("audio"));
        assert_eq!(category("USB", "USB xHCI Compliant Host Controller"), Some("usb"));
        assert_eq!(category("USB", "USB Composite Device"), Some("usbdev"));
        assert_eq!(category("Bluetooth", "Intel(R) Wireless Bluetooth(R)"), Some("bluetooth"));
        assert_eq!(category("SCSIAdapter", "Standard NVM Express Controller"), Some("storage"));
        assert_eq!(category("Display", "Intel(R) UHD Graphics 770"), Some("gpu"));
        assert_eq!(category("DiskDrive", "Samsung Portable SSD T7 SCSI Disk Device"), Some("disk"));
        assert_eq!(category("USB", "USB Attached SCSI (UAS) Mass Storage Device"), Some("usbdev"));
        assert_eq!(category("HIDClass", "HID UPS Battery"), Some("power"));
        assert_eq!(category("Mouse", "HID-compliant mouse"), Some("hid"));
        assert_eq!(usb_ids(r"USB\VID_046D&PID_C52B\5&1A2B"), Some(("046D".into(), "C52B".into())));
        assert_eq!(usb_ids(r"HID\{00001124-0000-1000-8000-00805F9B34FB}_VID&0002046D_PID&B023&COL01"), Some(("046D".into(), "B023".into())));
        // Bluetooth LE: two digits before the vendor
        assert_eq!(usb_ids(r"HID\{00001812-0000-1000-8000-00805F9B34FB}_DEV_VID&02046D_PID&B034_REV&0011_D1A2B3C4D5E6&COL01\9&1"), Some(("046D".into(), "B034".into())));
        assert_eq!(usb_ids(r"BTHLEDEVICE\{0000180F-0000-1000-8000-00805F9B34FB}_DEV_VID&021532_PID&0083_REV&0100_D1A2B3C4D5E6\8&1"), Some(("1532".into(), "0083".into())));
        assert_eq!(bluetooth_vid("BTHENUM\\{0000110B}_VID&0001004C_PID&200E"), Some((1, "004C".into())));
        assert_eq!(bluetooth_vid("X_VID&02"), None);
        assert_eq!(usb_vendor("1532"), Some("Razer 雷蛇"));
    }
}
