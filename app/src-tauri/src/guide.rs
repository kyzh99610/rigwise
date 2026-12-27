//! Per-device driver guidance written for people who don't know their hardware: what the device
//! is, how it is connected, which driver it uses now, and exactly which official page and which
//! download entry to use (or that nothing needs doing). It only reads what Windows already reports
//! (PnP drivers, installed programs); it never fetches vendor pages (no scraping, see CLAUDE.md),
//! so newer-or-not is left to the user with a concrete hint ("page date newer than 2026-06-02").
//!
//! The vendor page URLs and the download entry names were checked by hand on 2026-12-13:
//! Realtek Download/List cate_id 583/584/585/587/590, AMD chipset pages for AM4/AM5, Razer
//! Synapse 4, Logitech G HUB / Logi Options+, Corsair downloads, Lian Li L-Connect 3.

use serde::Serialize;

use crate::apps::InstalledApp;

/// One row of Win32_PnPSignedDriver, as `drivers::inventory` reads it.
#[derive(Clone, Debug, Default)]
pub struct RawDevice {
    pub name: String,
    /// DeviceClass in upper case ("NET", "MEDIA", "BLUETOOTH", ...)
    pub class: String,
    /// DeviceID in upper case
    pub dev_id: String,
    pub provider: String,
    pub version: String,
    pub date: String,
    /// the driver comes with Windows (provider Microsoft / "(Standard ...)")
    pub inbox: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct DeviceGuide {
    /// "warn" (should do), "tip" (worth doing), "info" (how to update when wanted), "ok" (all set)
    pub level: &'static str,
    /// stable id, also used to drop the generic vendor link this guide replaces
    pub key: String,
    pub kind: String,
    pub title: String,
    pub bus: String,
    pub devices: Vec<String>,
    /// device instance IDs behind `devices`, so the window can attach catalog drivers to the card
    pub dev_ids: Vec<String>,
    pub driver: String,
    /// the device runs on Windows' generic driver
    pub generic: bool,
    pub advice: String,
    /// which download entry to pick on the page
    pub pick: String,
    /// how to tell whether the page has something newer
    pub compare: String,
    pub url: String,
    pub url_label: String,
    /// text to type into the site's search box (board / notebook model), copyable in the UI
    pub search: String,
    /// peripheral cards: the brand's apps, so the window can offer their update or install
    pub apps: Vec<GuideApp>,
    /// the Razer card: the versions of Razer's parts and the state of its services
    pub suite: Option<crate::razer::Suite>,
}

/// A brand app a peripheral card names (`peripherals`).
#[derive(Serialize, Clone, Debug)]
pub struct GuideApp {
    pub name: String,
    /// winget packages that track this app, the current product first: the window shows an update
    /// when the last software scan offers one of them (apps.rs, with all its checks)
    pub winget: Vec<String>,
    /// installed version, "" when not installed
    pub version: String,
    /// 安装 is offered: not installed, a winget package and a checked signer (`install`)
    pub can_install: bool,
}

/// The board or notebook maker's support site.
#[derive(Clone, Debug)]
pub struct Board {
    pub label: String,
    pub url: String,
    /// board product (DIY) or system model (brand PCs), for the site's search box; "" when `url`
    /// already opens that model's own page
    pub model: String,
}

pub struct Ctx<'a> {
    pub devs: &'a [RawDevice],
    pub apps: &'a [InstalledApp],
    pub board: Option<Board>,
    /// Win32_BaseBoard Product, e.g. "X870E VALKYRIE"
    pub board_product: String,
    pub cpu: String,
    pub win11: bool,
    /// Razer's software on this PC (`razer::read`)
    pub razer: Option<crate::razer::Suite>,
}

pub fn build(c: &Ctx) -> Vec<DeviceGuide> {
    let mut v = Vec::new();
    v.extend(amd_chipset(c));
    v.extend(realtek(c));
    v.extend(mediatek(c));
    v.extend(generic_bluetooth(c));
    v.extend(peripherals(c));
    let rank = |l: &str| match l {
        "warn" => 0,
        "tip" => 1,
        "info" => 2,
        _ => 3,
    };
    v.sort_by_key(|g| rank(g.level)); // stable: keeps the order above within a level
    for g in v.iter_mut() {
        g.dev_ids = if g.key == "amd-chipset" {
            // the card lists the CPU; its drivers are for AMD's PCI and ACPI devices
            c.devs.iter().filter(|d| d.dev_id.starts_with("PCI\\VEN_1022") || d.dev_id.starts_with("ACPI\\AMDI")).map(|d| d.dev_id.clone()).collect()
        } else {
            c.devs.iter().filter(|d| g.devices.contains(&d.name)).map(|d| d.dev_id.clone()).collect()
        };
    }
    v
}

fn guide(level: &'static str, key: String, kind: String, title: String) -> DeviceGuide {
    DeviceGuide {
        level,
        key,
        kind,
        title,
        bus: String::new(),
        devices: vec![],
        dev_ids: vec![],
        driver: String::new(),
        generic: false,
        advice: String::new(),
        pick: String::new(),
        compare: String::new(),
        url: String::new(),
        url_label: String::new(),
        search: String::new(),
        apps: vec![],
        suite: None,
    }
}

/// The 4 hex digits after `tag` ("VEN_", "DEV_", "VID_", "PID_") in an upper-case PnP id.
fn part(id: &str, tag: &str) -> String {
    id.find(tag)
        .map(|i| id[i + tag.len()..].chars().take_while(|c| c.is_ascii_hexdigit()).take(4).collect())
        .unwrap_or_default()
}

fn driver_text(d: &RawDevice) -> String {
    if d.inbox {
        tr!("Windows 通用驱动 · {v}", v = d.version)
    } else if d.date.is_empty() {
        tr!("{provider} · {v}", provider = d.provider, v = d.version)
    } else {
        tr!("{provider} · {v}（{date}）", provider = d.provider, v = d.version, date = d.date)
    }
}

/// Whole sentences joined the way the UI language writes them (no space in Chinese / Japanese).
fn sentences(v: Vec<String>) -> String {
    v.into_iter().reduce(|a, b| tr!("{first}{second}", first = a, second = b)).unwrap_or_default()
}

/// The installed program whose name contains one of `names`. A suite also installs its drivers
/// and add-ons under the same name, and those sort first: the 13900KS has "Corsair iCUE 5 Audio
/// Drivers v2.5.121.27" and "… VHID Drivers v3.1.108.25" before "Corsair iCUE5 Software" 5.54.46,
/// and the card said "iCUE 2.5.121.27". So the program itself wins over such parts.
/// `app` for other modules (amddrv.rs reads the installed AMD Chipset Software the same way).
pub(crate) fn find_app<'a>(apps: &'a [InstalledApp], names: &[&str]) -> Option<&'a InstalledApp> {
    app(apps, names)
}

fn app<'a>(apps: &'a [InstalledApp], names: &[&str]) -> Option<&'a InstalledApp> {
    let hits: Vec<&InstalledApp> = apps
        .iter()
        .filter(|a| {
            // the key name too: SanDisk's Dashboard is "Dashboard" under the key "Sandisk Dashboard"
            let (n, k) = (a.name.to_lowercase(), a.key_name.to_lowercase());
            names.iter().any(|w| n.contains(w) || k.contains(w))
        })
        .collect();
    let part = |a: &InstalledApp| {
        let n = a.name.to_lowercase();
        ["driver", "add-on", "addon", "plugin", "plug-in", "sdk", "runtime", "redistributable"].iter().any(|w| n.contains(w)) // i18n-ignore
    };
    hits.iter().find(|a| !part(a)).or(hits.first()).copied()
}

fn board_target(g: &mut DeviceGuide, c: &Ctx) {
    if let Some(b) = &c.board {
        g.url = b.url.clone();
        g.url_label = b.label.clone();
        g.search = b.model.clone();
    }
}

fn is_wifi(name: &str) -> bool {
    let n = name.to_lowercase();
    ["wi-fi", "wifi", "wireless", "wlan", "802.11", "无线"].iter().any(|w| n.contains(w)) // i18n-ignore
}

// ------------------------------------------------------------------ Realtek

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Lan,
    Wifi,
    Bluetooth,
    Audio,
    CardReader,
    Camera,
    Bridge,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Bus {
    Pcie,
    Pci,
    Usb,
    HdAudio,
}

#[derive(Debug, PartialEq)]
struct Chip {
    kind: Kind,
    bus: Bus,
    /// "RTL8125", "ALC1220", "" if unknown
    model: String,
    /// "2.5G", tk!("千兆"), ... ("" if unknown)
    speed: &'static str,
    /// dedupe key: one guide per physical chip
    key: String,
}

/// A chip model written in a device name: "Realtek RTL8852BE WiFi 6 ..." -> "RTL8852BE".
fn model_in_name(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.to_ascii_uppercase())
        .find(|w| {
            w.len() > 4 && ["RTL", "RTS", "ALC"].iter().any(|p| w.starts_with(p)) && w.as_bytes()[3].is_ascii_digit()
        })
        .unwrap_or_default()
}

/// Realtek HD Audio codec name from its device id (Linux patch_realtek.c names the odd ones).
fn alc_name(dev: &str) -> String {
    let odd = [("0899", "ALC898"), ("0900", "ALC1150"), ("0B00", "ALCS1200A"), ("1168", "ALC1220"), ("0867", "ALC891"), ("0862", "ALC861-VD"), ("0660", "ALC660-VD")];
    if let Some((_, n)) = odd.iter().find(|(d, _)| *d == dev) {
        return n.to_string();
    }
    if dev.len() == 4 && dev.chars().all(|c| c.is_ascii_digit()) {
        return format!("ALC{}", dev.trim_start_matches('0'));
    }
    String::new()
}

fn realtek_chip(d: &RawDevice) -> Option<Chip> {
    let id = d.dev_id.as_str();
    let low = d.name.to_lowercase();
    if low.contains("killer") {
        return None; // Killer-branded Realtek chips use Intel's Killer driver
    }
    let chip = |kind, bus, model: String, speed, key: String| Some(Chip { kind, bus, model, speed, key });
    if id.starts_with("PCI\\") && part(id, "VEN_") == "10EC" {
        let dev = part(id, "DEV_");
        let key = format!("pci:{dev}");
        if d.class == "NET" {
            if is_wifi(&d.name) {
                return chip(Kind::Wifi, Bus::Pcie, model_in_name(&d.name), "", key);
            }
            let (model, speed, bus): (&str, &'static str, Bus) = match dev.as_str() {
                "8125" => ("RTL8125", "2.5G", Bus::Pcie),
                "8126" => ("RTL8126", "5G", Bus::Pcie),
                "8127" => ("RTL8127", "10G", Bus::Pcie),
                "8168" | "8161" => ("RTL8111/8168", tk!("千兆"), Bus::Pcie),
                "8136" => ("RTL8101/8102/8103/8105/8106/8107", tk!("百兆"), Bus::Pcie),
                "8169" | "8167" => ("RTL8169/8110", tk!("千兆"), Bus::Pci),
                "8139" => ("RTL8139", tk!("百兆"), Bus::Pci),
                _ => ("", "", Bus::Pcie),
            };
            let model = if model.is_empty() { model_in_name(&d.name) } else { model.to_string() };
            return chip(Kind::Lan, bus, model, speed, key);
        }
        if dev.starts_with('5') {
            return chip(Kind::CardReader, Bus::Pcie, format!("RTS{dev}"), "", key);
        }
        return None;
    }
    if (id.starts_with("HDAUDIO\\") || id.starts_with("INTELAUDIO\\")) && id.contains("FUNC_01") && part(id, "VEN_") == "10EC" {
        let dev = part(id, "DEV_");
        return chip(Kind::Audio, Bus::HdAudio, alc_name(&dev), "", format!("hda:{dev}"));
    }
    // Realtek's USB audio on a board under the board maker's own USB vendor ID (MSI ALC4080 =
    // VID_0DB0, ASUS = VID_0B05 …), running Realtek's driver
    let board_vid = BOARD_USB_VIDS.contains(&part(id, "VID_").as_str());
    if id.starts_with("USB\\") && d.class == "MEDIA" && !d.inbox && ((board_vid && d.provider.to_lowercase().contains("realtek")) || (part(id, "VID_") != "0BDA" && low.contains("realtek"))) {
        let model = if low.contains("usb audio") { "USB Audio".to_string() } else { model_in_name(&d.name) };
        return chip(Kind::Audio, Bus::Usb, model, "", format!("usb:{}:{}", part(id, "VID_"), part(id, "PID_")));
    }
    if id.starts_with("USB\\") && part(id, "VID_") == "0BDA" {
        let pid = part(id, "PID_");
        let key = format!("usb:{pid}");
        let named = model_in_name(&d.name);
        match d.class.as_str() {
            "NET" if is_wifi(&d.name) => return chip(Kind::Wifi, Bus::Usb, named, "", key),
            "NET" => {
                let (model, speed): (&str, &'static str) = match pid.as_str() {
                    "8152" => ("RTL8152", tk!("百兆")),
                    "8153" => ("RTL8153", tk!("千兆")),
                    "8156" => ("RTL8156", "2.5G"),
                    "8157" => ("RTL8157", "5G"),
                    "8159" => ("RTL8159", "10G"),
                    _ => ("", ""),
                };
                let model = if model.is_empty() { named } else { model.to_string() };
                return chip(Kind::Lan, Bus::Usb, model, speed, key);
            }
            "BLUETOOTH" => return chip(Kind::Bluetooth, Bus::Usb, named, "", key),
            "MEDIA" => return chip(Kind::Audio, Bus::Usb, named, "", key),
            "CAMERA" | "IMAGE" => return chip(Kind::Camera, Bus::Usb, named, "", key),
            _ => {}
        }
        if low.contains("card reader") || low.contains("cardreader") || low.contains("读卡器") { // i18n-ignore
            return chip(Kind::CardReader, Bus::Usb, named, "", key);
        }
        if ["9201", "9210", "9211", "9220", "9221"].contains(&pid.as_str()) {
            return chip(Kind::Bridge, Bus::Usb, format!("RTL{pid}"), "", key);
        }
    }
    None
}

fn bus_text(b: Bus) -> String {
    match b {
        Bus::Pcie => tr!("PCIe（主板上的芯片或插卡）"),
        Bus::Pci => tr!("PCI（老式插槽）"),
        Bus::Usb => "USB".into(),
        Bus::HdAudio => tr!("主板声卡（HD Audio）"),
    }
}

fn kind_text(k: Kind, speed: &str) -> String {
    match k {
        Kind::Lan if speed.is_empty() => tr!("有线网卡"),
        Kind::Lan => tr!("{speed} 有线网卡", speed = crate::i18n::t(speed)),
        Kind::Wifi => tr!("无线网卡"),
        Kind::Bluetooth => tr!("蓝牙"),
        Kind::Audio => tr!("声卡"),
        Kind::CardReader => tr!("读卡器"),
        Kind::Camera => tr!("摄像头"),
        Kind::Bridge => tr!("硬盘盒芯片"),
    }
}

/// USB vendor IDs of board makers whose boards carry Realtek USB audio (ALC4080 / ALC4082):
/// MSI, ASUS, Gigabyte, ASRock
const BOARD_USB_VIDS: &[&str] = &["0DB0", "0B05", "0414", "26CE"];

const RTK_PCIE_LAN: &str = "https://www.realtek.com/Download/List?cate_id=584";
const RTK_USB_LAN: &str = "https://www.realtek.com/Download/List?cate_id=585";
const RTK_PCI_GBE: &str = "https://www.realtek.com/Download/List?cate_id=583";
const RTK_PCI_FE: &str = "https://www.realtek.com/Download/List?cate_id=587";
const RTK_CARD_READER: &str = "https://www.realtek.com/Download/List?cate_id=590&menu_id=405";

fn realtek(c: &Ctx) -> Vec<DeviceGuide> {
    let mut out: Vec<DeviceGuide> = Vec::new();
    for d in c.devs {
        let Some(chip) = realtek_chip(d) else { continue };
        let key = format!("realtek:{}", chip.key);
        if let Some(g) = out.iter_mut().find(|g| g.key == key) {
            if !g.devices.contains(&d.name) {
                g.devices.push(d.name.clone());
            }
            continue;
        }
        let title = if chip.model.is_empty() { "Realtek".to_string() } else { format!("Realtek {}", chip.model) };
        let mut g = guide("info", key, kind_text(chip.kind, chip.speed), title);
        g.bus = bus_text(chip.bus);
        g.devices.push(d.name.clone());
        g.driver = driver_text(d);
        g.generic = d.inbox;
        let newer = |date: &str| if date.is_empty() { String::new() } else { tr!("你现在的驱动日期是 {date}，页面上这一项的日期比它新才需要装", date) };
        match (chip.kind, chip.bus) {
            (Kind::Lan, Bus::Pcie) => {
                g.advice = tr!("这是接在主板上的 PCIe 网卡，多数就是主板自带的网口。网络正常就不必更新；断网、跑不满速度时再装新版。主板官网也有这个驱动，版本旧一些，但经过主板厂商测试");
                let entry = if c.win11 { "Win11 Auto Installation Program (NetAdapterCx)" } else { "Win10/Win11 Auto Installation Program (NDIS)" };
                g.pick = tr!("在 Windows 一栏下载“{entry}”，不要选名字里带 Not Support Power Saving 的", entry);
                g.compare = newer(&d.date);
                g.url = RTK_PCIE_LAN.into();
                g.url_label = tr!("Realtek 官网：PCIe 有线网卡驱动");
            }
            (Kind::Lan, Bus::Usb) => {
                g.advice = tr!("这是 USB 网卡：USB 转网口的转接头、扩展坞或显示器上的网口。网络正常就不必更新；断网、跑不满速度时再装新版");
                let entry = if c.win11 {
                    "Win11 and Windows server 2025 Auto Installation Program (NetAdapterCx)"
                } else {
                    "Win10 and Windows server 2022 Auto Installation Program (NDIS)"
                };
                g.pick = tr!("在 Windows 一栏下载“{entry}”", entry);
                g.compare = newer(&d.date);
                g.url = RTK_USB_LAN.into();
                g.url_label = tr!("Realtek 官网：USB 有线网卡驱动");
            }
            (Kind::Lan, _) => {
                g.advice = tr!("这是老式 PCI 插槽的网卡，Realtek 只为旧版 Windows 出过驱动。Windows 自带的驱动能用就别换");
                g.url = if chip.model == "RTL8139" { RTK_PCI_FE.into() } else { RTK_PCI_GBE.into() };
                g.url_label = tr!("Realtek 官网：PCI 有线网卡驱动");
            }
            (Kind::Wifi, _) => {
                g.advice = tr!("Realtek 官网不提供无线网卡驱动。新版通过 Windows 更新推送（有的话会列在本页上方），也可以到主板或笔记本官网下载；无线网卡和蓝牙驱动要一起更新");
                board_target(&mut g, c);
            }
            (Kind::Bluetooth, _) => {
                g.advice = tr!("Realtek 官网不提供蓝牙驱动。蓝牙和无线网卡是同一块卡，新版通过 Windows 更新推送，也可以到主板或笔记本官网下载，和无线网卡驱动一起更新");
                board_target(&mut g, c);
            }
            (Kind::Audio, bus) => {
                let mut s = Vec::new();
                let board_usb = bus == Bus::Usb && BOARD_USB_VIDS.contains(&part(&d.dev_id, "VID_").as_str());
                if board_usb {
                    s.push(tr!("这是主板自带的声卡：Realtek 芯片（比如 ALC4080、ALC4082）接在主板内部的 USB 上，所以显示成 USB 设备。"));
                    g.pick = tr!("在主板官网的驱动下载页找“Realtek USB Audio”声卡驱动");
                    g.compare = newer(&d.date);
                } else if bus == Bus::Usb {
                    s.push(tr!("这是 USB 声卡。新主板的板载声卡（比如 ALC4080、ALC4082）其实也走主板内部的 USB，所以显示成 USB 设备：没插外接声卡的话，它就是主板声卡。"));
                }
                if d.inbox && bus == Bus::HdAudio {
                    g.level = "tip";
                    s.push(tr!("现在用的是 Windows 通用声卡驱动：能正常出声，但没有前面板耳机插孔检测、Realtek 音频控制台和音效设置。要这些功能，到主板或笔记本官网下载你这个型号的“Realtek Audio”驱动。"));
                } else if d.inbox {
                    s.push(tr!("现在用的是 Windows 通用驱动。主板声卡装主板官网的“Realtek Audio”驱动功能更全；外接 USB 声卡用 Windows 自带驱动就行。"));
                } else if board_usb {
                    s.push(tr!("驱动是主板厂商按这块板子调过的版本，声音正常就不必更新。"));
                } else {
                    s.push(tr!("声卡驱动是主板厂商按这块板子调过的版本，更新也要去主板或笔记本官网找你这个型号的“Realtek Audio”驱动。"));
                }
                s.push(tr!("Realtek 官网只有多年前的通用版，新电脑别用。"));
                g.advice = sentences(s);
                board_target(&mut g, c);
            }
            (Kind::CardReader, Bus::Pcie) => {
                g.advice = tr!("这是 PCIe 读卡器，多见于笔记本和一体机。读卡正常就不必更新；读不出卡时先试笔记本官网的版本，再试 Realtek 官网的");
                g.pick = tr!("在 Windows 一栏下载“{entry}”", entry = "PCIE card reader driver for Win10 and Win11");
                g.compare = newer(&d.date);
                g.url = RTK_CARD_READER.into();
                g.url_label = tr!("Realtek 官网：读卡器驱动");
            }
            (Kind::CardReader, _) => {
                g.advice = tr!("这是 USB 读卡器，Windows 自带驱动就能用。读不出卡时再到笔记本或主板官网找读卡器驱动");
                board_target(&mut g, c);
            }
            (Kind::Camera, _) => {
                g.advice = tr!("这是用 Realtek 芯片的摄像头，多见于笔记本。驱动在笔记本官网或 Windows 更新里，Realtek 官网不提供");
                board_target(&mut g, c);
            }
            (Kind::Bridge, _) => {
                g.advice = tr!("这是移动硬盘盒里的芯片，用 Windows 自带驱动就行。芯片固件只在硬盘盒品牌官网提供；没有掉盘、断流等问题不建议刷");
            }
        }
        out.push(g);
    }
    out
}

// ------------------------------------------------------------------ AMD chipset

/// AMD desktop chipsets with a page at amd.com/en/support/downloads/drivers.html/chipsets/<socket>/<name>.html
const AMD_CHIPSETS: &[(&str, &str)] = &[
    ("X870E", "am5"), ("X870", "am5"), ("B850", "am5"), ("B840", "am5"), ("X670E", "am5"), ("X670", "am5"),
    ("B650E", "am5"), ("B650", "am5"), ("A620", "am5"), ("X570", "am4"), ("B550", "am4"), ("A520", "am4"),
    ("X470", "am4"), ("B450", "am4"), ("X370", "am4"), ("B350", "am4"), ("A320", "am4"),
];

/// AMD's driver page for a desktop chipset (`AMD_CHIPSETS`).
pub(crate) fn amd_chipset_page(name: &str, socket: &str) -> String {
    format!("https://www.amd.com/en/support/downloads/drivers.html/chipsets/{socket}/{}.html", name.to_ascii_lowercase())
}

/// The chipset named in a board product ("X870E VALKYRIE", "ROG STRIX B650E-F GAMING WIFI").
pub(crate) fn amd_chipset_of(product: &str) -> Option<(&'static str, &'static str)> {
    let p = product.to_ascii_uppercase();
    let words: Vec<&str> = p.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    // A board name may carry letters glued to the chipset: a suffix ("B650M", "X570S", "B550I") or the
    // whole model, as MSI writes the B850M POWER into SMBIOS ("B850MPOWER (MS-7E83)", 8700G PC,
    // 2026-12-17). Digits after the name make it another number, not this chipset. The E chipsets come
    // first in AMD_CHIPSETS, so "X870E…" is the X870E, not an X870 with an "E…" suffix.
    AMD_CHIPSETS.iter().copied().find(|(name, _)| {
        words.iter().any(|w| w.strip_prefix(name).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_alphabetic())))
    })
}

/// Ryzen X3D parts where only one CCD has the stacked cache, so games need AMD's scheduler driver.
/// The model as a whole word: the 9950X3D2 has the cache on both.
fn split_cache_x3d(cpu: &str) -> bool {
    let c = cpu.to_ascii_uppercase();
    c.split(|x: char| !x.is_ascii_alphanumeric()).any(|w| matches!(w, "7950X3D" | "7900X3D" | "9950X3D" | "9900X3D" | "7945HX3D" | "9955HX3D"))
}

fn amd_chipset(c: &Ctx) -> Option<DeviceGuide> {
    if !c.cpu.to_ascii_uppercase().contains("AMD") || !c.devs.iter().any(|d| d.dev_id.starts_with("PCI\\VEN_1022")) {
        return None;
    }
    let chipset = amd_chipset_of(&c.board_product);
    // the highest version, as AMD's own card compares it: an old entry may be left beside the new one
    let installed = Some(crate::amddrv::newest_entry(c.apps)).filter(|v| !v.is_empty());
    let x3d = split_cache_x3d(&c.cpu);
    let optimizer = c.devs.iter().any(|d| d.dev_id.starts_with("ACPI\\AMDI0101") && !d.provider.is_empty())
        || app(c.apps, &["3d v-cache performance optimizer"]).is_some();
    let title = match chipset {
        Some((name, _)) => tr!("AMD {chipset} 芯片组", chipset = name),
        None => tr!("AMD 芯片组"),
    };
    let mut g = guide("ok", "amd-chipset".into(), tr!("芯片组驱动"), title);
    g.devices.push(c.cpu.clone());
    let mut s = Vec::new();
    match installed {
        Some(v) => {
            g.driver = tr!("已装 AMD Chipset Software {v}", v);
            s.push(tr!("芯片组驱动管处理器调度、电源管理和主板上的各种控制器。不用每次都追新，有新版时装上即可。"));
            g.compare = tr!("你装的是 {v}，页面上的版本号（Revision Number）比它大才需要更新", v);
        }
        None => {
            g.level = "tip";
            g.driver = tr!("没装 AMD 芯片组驱动包");
            s.push(tr!("没装 AMD 芯片组驱动包。Windows 自带的驱动能让电脑正常运行，但装上 AMD 的包才有处理器电源计划和调度优化。"));
        }
    }
    if x3d && !optimizer {
        g.level = "warn";
        s.push(tr!("你的 {cpu} 只有一半核心带 3D 缓存，要靠芯片组驱动里的“3D V-Cache Performance Optimizer”把游戏放到带缓存的核心上；现在没装，游戏帧数可能明显偏低。", cpu = c.cpu));
    } else if x3d {
        s.push(tr!("3D V-Cache 调度驱动已装好，游戏会优先用带 3D 缓存的那组核心。"));
    }
    g.advice = sentences(s);
    match chipset {
        Some((name, socket)) => {
            g.url = amd_chipset_page(name, socket);
            g.url_label = tr!("AMD 官网：{chipset} 芯片组驱动", chipset = name);
            g.pick = tr!("在你的 Windows 版本那一栏下载芯片组驱动（Chipset Drivers）；RAID 驱动只有组了磁盘阵列才需要");
        }
        None => {
            // notebooks and brand PCs: the maker's package is tested with that machine
            g.url = "https://www.amd.com/zh-cn/support/download/drivers.html".into();
            g.url_label = tr!("AMD 官网驱动下载");
            g.pick = tr!("笔记本和品牌机优先用整机官网的芯片组驱动；DIY 主板在 AMD 官网按主板芯片组选择");
        }
    }
    Some(g)
}

// ------------------------------------------------------------------ MediaTek Wi-Fi + Bluetooth

/// "MediaTek Wi-Fi 7 MT7927 Wireless LAN Card" -> "MT7927"
fn mt_model(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() >= 6 && w.to_ascii_uppercase().starts_with("MT") && w[2..].chars().take(4).all(|c| c.is_ascii_digit()))
        .map(|w| w.to_ascii_uppercase())
        .unwrap_or_default()
}

/// MediaTek Wi-Fi cards and their Bluetooth half (one module, on PCIe + USB). MediaTek offers no
/// driver downloads for end users: Windows Update or the board / notebook maker's site.
fn mediatek(c: &Ctx) -> Option<DeviceGuide> {
    let mtk = |d: &RawDevice| d.provider.to_lowercase().contains("mediatek") || d.name.to_lowercase().contains("mediatek");
    let wifi = c.devs.iter().find(|d| {
        d.class == "NET" && is_wifi(&d.name) && (part(&d.dev_id, "VEN_") == "14C3" || part(&d.dev_id, "VID_") == "0E8D" || (mtk(d) && !d.inbox))
    });
    let bt = c.devs.iter().find(|d| d.class == "BLUETOOTH" && d.dev_id.starts_with("USB\\") && !d.inbox && mtk(d));
    if wifi.is_none() && bt.is_none() {
        return None;
    }
    let model = wifi.map(|w| mt_model(&w.name)).unwrap_or_default();
    let title = if model.is_empty() { "MediaTek".to_string() } else { format!("MediaTek {model}") };
    let kind = match (wifi, bt) {
        (Some(_), Some(_)) => tr!("无线网卡和蓝牙"),
        (Some(_), None) => tr!("无线网卡"),
        _ => tr!("蓝牙"),
    };
    let mut g = guide("info", "mediatek-wireless".into(), kind, title);
    g.bus = if wifi.is_some_and(|w| w.dev_id.starts_with("PCI\\")) { bus_text(Bus::Pcie) } else { "USB".into() };
    g.devices.extend(wifi.iter().chain(bt.iter()).map(|d| d.name.clone()));
    g.driver = match (wifi, bt) {
        (Some(w), Some(b)) => tr!("无线网卡 {wifi}；蓝牙 {bt}", wifi = driver_text(w), bt = driver_text(b)),
        (Some(d), None) | (None, Some(d)) => driver_text(d),
        _ => String::new(),
    };
    g.generic = wifi.is_some_and(|w| w.inbox);
    g.advice = if wifi.is_some() && bt.is_some() {
        tr!("无线网卡和蓝牙是同一块卡。MediaTek 官网不提供驱动下载：新版通过 Windows 更新推送（有的话会列在本页上方），也可以到主板或笔记本官网下载，两个驱动要一起更新。网络和蓝牙用着正常就不必更新")
    } else {
        tr!("MediaTek 官网不提供驱动下载：新版通过 Windows 更新推送（有的话会列在本页上方），也可以到主板或笔记本官网下载。用着正常就不必更新")
    };
    g.pick = tr!("在主板或笔记本官网的驱动下载页找 MediaTek 的无线网卡（WLAN）和蓝牙（Bluetooth）驱动");
    if let Some(date) = wifi.or(bt).map(|d| d.date.as_str()).filter(|x| !x.is_empty()) {
        g.compare = tr!("你现在的驱动日期是 {date}，页面上这一项的日期比它新才需要装", date);
    }
    board_target(&mut g, c);
    Some(g)
}

// ------------------------------------------------------------------ Bluetooth on Windows' generic driver

fn generic_bluetooth(c: &Ctx) -> Option<DeviceGuide> {
    let bt = c.devs.iter().find(|d| {
        d.class == "BLUETOOTH" && d.inbox && d.dev_id.starts_with("USB\\") && part(&d.dev_id, "VID_") != "0BDA" && {
            let n = d.name.to_lowercase();
            n.contains("generic bluetooth") || n.contains("通用蓝牙") // i18n-ignore
        }
    })?;
    let wifi = c.devs.iter().find(|d| d.class == "NET" && is_wifi(&d.name) && !d.name.to_lowercase().contains("virtual") && !d.name.to_lowercase().contains("direct"));
    let mut g = guide("tip", "generic-bluetooth".into(), tr!("蓝牙"), bt.name.clone());
    g.bus = "USB".into();
    g.devices.push(bt.name.clone());
    g.driver = driver_text(bt);
    g.generic = true;
    g.advice = match wifi {
        Some(w) => tr!("蓝牙在用 Windows 通用驱动。它和无线网卡 {wifi} 是同一块卡，装上这块卡自己的蓝牙驱动后连接更稳、功能更全；蓝牙用着没问题就不必管。驱动在主板或笔记本官网，和无线网卡驱动放在一起，有时 Windows 更新也会推送", wifi = w.name),
        None => tr!("蓝牙在用 Windows 通用驱动。装上蓝牙芯片厂商的驱动后连接更稳、功能更全；蓝牙用着没问题就不必管。驱动在主板或笔记本官网，有时 Windows 更新也会推送"),
    };
    board_target(&mut g, c);
    Some(g)
}

// ------------------------------------------------------------------ peripherals and their apps

struct Brand {
    vid: &'static str,
    brand: &'static str,
    /// lower-case words a device name must contain (for a VID shared by several brands)
    name_has: &'static [&'static str],
    apps: &'static [BrandApp],
}

/// A maker's program a card names: peripheral apps here, SSD tools in disk.rs (`SSD_APPS`).
pub(crate) struct BrandApp {
    pub(crate) name: &'static str,
    /// lower-case words in its uninstall entry's name or registry key name
    pub(crate) words: &'static [&'static str],
    /// official download page
    pub(crate) url: &'static str,
    /// packages that track the installed app, the current product first; winget-pkgs ids or
    /// Microsoft Store product ids (`apps::winget_source`). A first install takes whichever lists
    /// the newest version (`apps::install_new`)
    pub(crate) winget: &'static [&'static str],
    /// the installer's Authenticode signer, checked by hand, for a first install without an
    /// installed copy to compare with (`install`); empty = no 安装 button, the link only
    pub(crate) signer: &'static str,
}

/// The card's line for one app: its installed version and whether 安装 is offered.
pub(crate) fn guide_app(a: &BrandApp, installed: Option<&InstalledApp>) -> GuideApp {
    let version = installed.map(|i| i.version.clone()).unwrap_or_default();
    GuideApp {
        name: a.name.into(),
        winget: a.winget.iter().map(|x| x.to_string()).collect(),
        can_install: version.is_empty() && !a.winget.is_empty() && !a.signer.is_empty(),
        version,
    }
}

/// winget ids checked 2026-12-17 (`winget search`). Signers read from the installed program's files
/// on the 13900KS (iCUE 5.54.46: "Corsair Memory, Inc.", NZXT CAM 4.76.9: "NZXT, Inc.") and from the
/// certificate at the end of the installers winget's manifests name (lghub_installer.exe and
/// logioptionsplus_installer.exe: "Logitech Inc"; SteelSeriesGG125.0.0Setup.exe: "GN Hearing A/S",
/// the GN group that owns SteelSeries). L-Connect 3 comes as a zip, which carries no signature to
/// check, so it gets the link only.
/// Razer: winget's RazerInc.RazerInstaller.Synapse4 is Razer's installer, numbered 2.6.0.890
/// while the installed Synapse 4 says 4.0.896, so winget can't tell whether it is current; Synapse
/// updates itself through Razer Central.

const BRANDS: &[Brand] = &[
    Brand {
        vid: "046D",
        brand: tk!("Logitech 罗技"),
        name_has: &[],
        apps: &[
            BrandApp { name: "Logitech G HUB", words: &["logitech g hub"], url: "https://www.logitechg.com/innovation/g-hub.html", winget: &["Logitech.GHUB"], signer: "Logitech Inc" },
            BrandApp {
                name: "Logi Options+",
                words: &["logi options+", "logioptionsplus", "logitech options"],
                url: "https://www.logitech.com/software/logi-options-plus.html",
                winget: &["Logitech.OptionsPlus"],
                signer: "Logitech Inc",
            },
        ],
    },
    Brand { vid: "1532", brand: tk!("Razer 雷蛇"), name_has: &[], apps: &[BrandApp { name: "Razer Synapse", words: &["razer synapse"], url: "https://www.razer.com/synapse-4", winget: &[], signer: "" }] },
    Brand {
        vid: "1B1C",
        brand: tk!("Corsair 海盗船"),
        name_has: &[],
        apps: &[BrandApp { name: "iCUE", words: &["icue"], url: "https://www.corsair.com/us/en/s/downloads", winget: &["Corsair.iCUE.5", "Corsair.iCUE.4", "Corsair.iCUE.3"], signer: "Corsair Memory, Inc." }],
    },
    Brand { vid: "1038", brand: tk!("SteelSeries 赛睿"), name_has: &[], apps: &[BrandApp { name: "SteelSeries GG", words: &["steelseries gg"], url: "https://steelseries.com/gg", winget: &["SteelSeries.GG"], signer: "GN Hearing A/S" }] },
    Brand { vid: "1E71", brand: "NZXT", name_has: &[], apps: &[BrandApp { name: "NZXT CAM", words: &["nzxt cam"], url: "https://nzxt.com/software/cam", winget: &["NZXT.CAM"], signer: "NZXT, Inc." }] },
    // MSI's VID: its keyboards, mice, mouse pads and coolers, which MSI Center drives (Mystic Light,
    // keys, firmware). On MSI's own boards the same VID marks onboard parts (the Realtek USB audio,
    // the RGB controller), so `peripherals` skips this entry there. The 9800X3D / ASRock X870E Taichi
    // OCF (2026-12-20) has an MSI MLG keyboard (0DB0:8A8F), mouse and USB mouse pad (0DB0:E52E), every
    // function under Windows' generic names, and MSI Center 2.0.73.0 from the Store (an MSIX package,
    // `MSIX_APPS`) beside its "MSI Center SDK" entry; winget's MSI.MSICenter is "MSI Center (SDK +
    // App)" 2.0.72. No signer is pinned: the Store installs it itself.
    Brand {
        vid: "0DB0",
        brand: tk!("MSI 微星"),
        name_has: &[],
        apps: &[BrandApp { name: "MSI Center", words: &["msi center"], url: "https://apps.microsoft.com/detail/9NVMNJCR03XV", winget: &["9NVMNJCR03XV", "MSI.MSICenter"], signer: "" }],
    },
    // ENE's VID, used by Lian Li's fan / Strimer controllers (and others): go by the name
    Brand {
        vid: "0CF2",
        brand: tk!("Lian Li 联力"),
        name_has: &["lianli", "lian li", "lian-li", "strimer", "uni fan"],
        apps: &[BrandApp { name: "L-Connect 3", words: &["l-connect"], url: "https://lian-li.com/l-connect3/", winget: &["LianLi.LConnect3"], signer: "" }],
    },
];

/// Logitech gaming gear (G HUB) vs. office mice and keyboards (Options+).
fn logitech_gaming(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.contains("LIGHTSPEED") || n.contains("G PRO") || n.contains("PRO X") || n.contains("ASTRO")
        || n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.len() >= 3 && w.starts_with('G') && w[1..].chars().all(|c| c.is_ascii_digit()))
}

/// Brand apps that come as a Store (MSIX) package and have no uninstall entry of their own:
/// (app name, package family). Their version is the package's, which wins over a component's entry
/// (MSI Center's "MSI Center SDK 3.2026.0810.01" is not the app's 2.0.73.0).
const MSIX_APPS: &[(&str, &str)] = &[("MSI Center", "9426MICRO-STARINTERNATION.MSICenter_kzh8wxbdkxb8p")];

/// The installed copy of a brand app: its Store package, else its uninstall entry.
fn brand_app_installed(apps: &[InstalledApp], a: &BrandApp, msix: &mut Option<Vec<(String, String)>>) -> Option<InstalledApp> {
    if let Some((_, family)) = MSIX_APPS.iter().find(|(n, _)| *n == a.name) {
        let all = msix.get_or_insert_with(crate::apps::msix_versions);
        let newest = all.iter().filter(|(f, _)| f.eq_ignore_ascii_case(family)).map(|(_, v)| v.as_str()).max_by(|x, y| crate::catdrv::ver_cmp(x, y));
        if let Some(v) = newest {
            return Some(InstalledApp { name: a.name.into(), version: v.into(), ..Default::default() });
        }
    }
    app(apps, a.words).cloned()
}

fn peripherals(c: &Ctx) -> Vec<DeviceGuide> {
    let mut out = Vec::new();
    let mut msix = None;
    let msi_board = c.board.as_ref().is_some_and(|b| b.url.contains("msi.com"));
    for b in BRANDS {
        if b.vid == "0DB0" && msi_board {
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        let mut unnamed = false;
        for d in c.devs {
            let Some((vid, _)) = crate::drivers::usb_ids(&d.dev_id) else { continue };
            if vid != b.vid {
                continue;
            }
            if crate::drivers::is_generic(&d.name) {
                unnamed = true;
                continue;
            }
            let low = d.name.to_lowercase();
            if !b.name_has.is_empty() && !b.name_has.iter().any(|w| low.contains(w)) {
                continue;
            }
            // interface functions of a device already listed ("... (COM4)", "... consumer control")
            if low.starts_with("hid-") || low.starts_with("thx ") || low.contains("serial device") || low.contains("xbox") || low.contains("usb audio") || low.contains("control device") {
                continue;
            }
            if !names.contains(&d.name) {
                names.push(d.name.clone());
            }
        }
        // Gear that names itself only in its brand's app shows Windows' generic names alone (the
        // 13900KS's NZXT device, 1E71:2124: "USB Composite Device", "HID Keyboard Device" …): the card
        // still says whether the app is installed. Not for a vendor ID shared by several brands.
        let placeholder = names.is_empty();
        if placeholder {
            if !unnamed || !b.name_has.is_empty() {
                continue;
            }
            names.push(tr!("{brand} 的 USB 设备（Windows 只显示通用名称）", brand = crate::i18n::t(b.brand)));
        }
        // Logitech: offer the app that fits the gear (both when mixed or when the names don't tell)
        let wanted: Vec<_> = if b.vid == "046D" && !placeholder {
            let gaming = names.iter().any(|n| logitech_gaming(n));
            let office = names.iter().any(|n| !logitech_gaming(n));
            b.apps.iter().filter(|a| (gaming && a.name.contains("G HUB")) || (office && a.name.contains("Options"))).collect()
        } else {
            b.apps.iter().collect()
        };
        let brand = crate::i18n::t(b.brand);
        let found: Vec<(&str, InstalledApp)> = wanted.iter().filter_map(|a| brand_app_installed(c.apps, a, &mut msix).map(|i| (a.name, i))).collect();
        let installed: Vec<(&str, &InstalledApp)> = found.iter().map(|(n, i)| (*n, i)).collect();
        let level = if installed.len() == wanted.len() { "ok" } else { "info" };
        let mut g = guide(level, format!("usb:{}", b.vid), tr!("外设配套软件"), brand.clone());
        g.bus = "USB".into();
        g.devices = names;
        // link the app that is still missing, else the first one
        let target = wanted.iter().copied().find(|a| !installed.iter().any(|(i, _)| *i == a.name)).unwrap_or(wanted[0]);
        let app_name = target.name;
        g.url = target.url.into();
        g.apps = wanted.iter().map(|a| guide_app(a, installed.iter().find(|(n, _)| *n == a.name).map(|(_, i)| *i))).collect();
        g.url_label = tr!("{app} 官方下载", app = app_name);
        if installed.is_empty() {
            let apps = wanted.iter().map(|a| a.name).collect::<Vec<_>>().join(" / ");
            g.driver = tr!("没装 {app}", app = apps);
            g.advice = tr!("这些设备不装软件也能正常用。想调灯光、按键、风扇、音效，或者升级设备固件，再装官方的 {app}", app = apps);
        } else {
            g.driver = installed.iter().map(|(n, a)| tr!("已装 {app} {v}", app = *n, v = a.version)).collect::<Vec<_>>().join(&tr!("；"));
            g.advice = if installed.len() == wanted.len() {
                tr!("这些设备的灯光、按键、风扇等设置和固件升级都在 {app} 里，它会自己检查固件和软件的新版本", app = installed.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(" / "))
            } else {
                tr!("另外几个设备要用 {app} 才能调灯光、按键和升级固件，不装也能正常用", app = app_name)
            };
        }
        if b.vid == "1532" {
            g.suite = c.razer.clone();
            if g.suite.as_ref().is_some_and(|s| s.services.iter().any(|x| x.state == "failed")) {
                g.level = "tip";
            }
        }
        out.push(g);
    }
    out
}

/// 安装 on a peripheral card or a disk card: the brand app or SSD tool whose first package is `id`,
/// when it has a checked signer and isn't installed yet; from whichever of its packages lists the
/// newest version, with the update checks (`apps::install_new`: waiting time, SHA-256 against the
/// manifest, the pinned signer, Defender).
pub fn install(id: &str, s: &crate::settings::Settings, rep: &crate::progress::Reporter) -> Result<String, String> {
    let a = BRANDS
        .iter()
        .flat_map(|b| b.apps)
        .chain(crate::disk::SSD_APPS)
        .find(|a| a.winget.first() == Some(&id) && !a.signer.is_empty())
        .ok_or_else(|| tr!("这个软件请从厂商官网下载"))?;
    if let Some(i) = app(&crate::apps::installed_apps(), a.words) {
        return Ok(tr!("{name} 已经装好了（{v}）", name = a.name, v = i.version));
    }
    crate::apps::install_new(a.winget, a.name, a.signer, s, rep, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(class: &str, name: &str, id: &str, inbox: bool) -> RawDevice {
        RawDevice {
            name: name.into(),
            class: class.into(),
            dev_id: id.to_uppercase(),
            provider: if inbox { "Microsoft".into() } else { "Realtek".into() },
            version: "1.0".into(),
            date: "2026-06-02".into(),
            inbox,
        }
    }

    fn app(name: &str, v: &str) -> InstalledApp {
        InstalledApp {
            name: name.into(),
            version: v.into(),
            publisher: String::new(),
            location: String::new(),
            install_date: String::new(),
            size: 0,
            scope: "machine".into(),
            x86: false,
            bits: 0,
            dir: String::new(),
            key_name: String::new(),
            update_id: None,
            exe: String::new(),
            removable: true,
            gone: false,
            ..Default::default()
        }
    }

    /// Which installed program each peripheral card names on this PC (read-only):
    /// cargo test --lib live_brand_apps -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_brand_apps() {
        let apps = crate::apps::installed_apps();
        let mut msix = None;
        for b in BRANDS {
            for ba in b.apps {
                let (n, words) = (ba.name, ba.words);
                let all: Vec<String> = apps.iter().filter(|a| words.iter().any(|w| a.name.to_lowercase().contains(w))).map(|a| format!("{} {}", a.name, a.version)).collect();
                let shown = brand_app_installed(&apps, ba, &mut msix).map(|a| a.version);
                if !all.is_empty() || shown.is_some() {
                    println!("{n}: entry {:?} of {all:?}; the card shows {shown:?}", super::app(&apps, words).map(|a| (&a.name, &a.version)));
                }
            }
        }
        let devs = crate::drivers::raw_devices_for_guide();
        let ctx = Ctx { devs: &devs, apps: &apps, board: None, board_product: String::new(), cpu: String::new(), win11: true, razer: None };
        for g in peripherals(&ctx) {
            println!("card {} {}: {:?} | {} | apps {:?}", g.key, g.title, g.devices, g.driver, g.apps.iter().map(|a| (&a.name, &a.version)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn suite_over_its_drivers() {
        // the 13900KS's Corsair entries, in the order Windows lists them
        let apps = [app("Corsair iCUE 5 Audio Drivers v2.5.121.27", "2.5.121.27"), app("Corsair iCUE 5 VHID Drivers v3.1.108.25", "3.1.108.25"), app("Corsair iCUE5 Software", "5.54.46")];
        assert_eq!(super::app(&apps, &["icue"]).map(|a| a.version.as_str()), Some("5.54.46"));
        // only a driver part installed: still found
        assert_eq!(super::app(&apps[..1], &["icue"]).map(|a| a.version.as_str()), Some("2.5.121.27"));
        assert!(super::app(&apps, &["synapse"]).is_none());
    }

    #[test]
    fn realtek_chips() {
        let lan = realtek_chip(&dev("NET", "Realtek PCIe 2.5GbE Family Controller", r"PCI\VEN_10EC&DEV_8125&SUBSYS_23141565&REV_0C\01", false)).unwrap();
        assert_eq!((lan.kind, lan.bus, lan.model.as_str(), lan.speed), (Kind::Lan, Bus::Pcie, "RTL8125", "2.5G"));
        let usb = realtek_chip(&dev("NET", "Realtek USB GbE Family Controller", r"USB\VID_0BDA&PID_8153&REV_3000\00", false)).unwrap();
        assert_eq!((usb.kind, usb.bus, usb.model.as_str()), (Kind::Lan, Bus::Usb, "RTL8153"));
        let wifi = realtek_chip(&dev("NET", "Realtek RTL8852BE WiFi 6 802.11ax PCIe Adapter", r"PCI\VEN_10EC&DEV_B852&SUBSYS_00", false)).unwrap();
        assert_eq!((wifi.kind, wifi.model.as_str()), (Kind::Wifi, "RTL8852BE"));
        let hda = realtek_chip(&dev("MEDIA", "High Definition Audio Device", r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_15658402&REV_1001\5", true)).unwrap();
        assert_eq!((hda.kind, hda.bus, hda.model.as_str()), (Kind::Audio, Bus::HdAudio, "ALC1220"));
        assert_eq!(alc_name("0887"), "ALC887");
        assert_eq!(alc_name("0900"), "ALC1150");
        let reader = realtek_chip(&dev("MTD", "Realtek PCIE CardReader", r"PCI\VEN_10EC&DEV_525A&SUBSYS_00", false)).unwrap();
        assert_eq!((reader.kind, reader.model.as_str()), (Kind::CardReader, "RTS525A"));
        assert!(realtek_chip(&dev("NET", "Killer E3000 2.5 Gigabit Ethernet Controller", r"PCI\VEN_10EC&DEV_3000&SUBSYS_00", false)).is_none());
        assert!(realtek_chip(&dev("USB", "Generic USB Hub", r"USB\VID_0BDA&PID_5411&REV_0101\5", true)).is_none());
        // the HDMI audio of a GPU is not Realtek
        assert!(realtek_chip(&dev("MEDIA", "NVIDIA High Definition Audio", r"HDAUDIO\FUNC_01&VEN_10DE&DEV_009A&SUBSYS_00", false)).is_none());
    }

    #[test]
    fn amd_chipset_names() {
        assert_eq!(amd_chipset_of("X870E VALKYRIE"), Some(("X870E", "am5")));
        assert_eq!(amd_chipset_of("ROG STRIX B650E-F GAMING WIFI"), Some(("B650E", "am5")));
        assert_eq!(amd_chipset_of("B650M PRO RS WIFI"), Some(("B650", "am5")));
        assert_eq!(amd_chipset_of("MAG X570S TOMAHAWK MAX WIFI (MS-7D54)"), Some(("X570", "am4")));
        assert_eq!(amd_chipset_of("TUF GAMING B550-PLUS"), Some(("B550", "am4")));
        // MSI writes some models without spaces (8700G PC: SMBIOS type 2 "B850MPOWER")
        assert_eq!(amd_chipset_of("B850MPOWER (MS-7E83)"), Some(("B850", "am5")));
        assert_eq!(amd_chipset_of("X870EVALKYRIE"), Some(("X870E", "am5")));
        assert_eq!(amd_chipset_of("B650EAORUS"), Some(("B650E", "am5")));
        // another number that starts like a chipset is not one
        assert_eq!(amd_chipset_of("B6502"), None);
        assert_eq!(amd_chipset_of("0RH3KX"), None);
        assert_eq!(amd_chipset_of("ROG STRIX Z690-A GAMING WIFI D4"), None);
    }

    #[test]
    fn guides_for_this_test_pc() {
        // Ryzen 9 7950X3D / BIOSTAR X870E VALKYRIE, as Windows reported it on 2026-12-13
        let devs = vec![
            dev("NET", "Realtek PCIe 2.5GbE Family Controller", r"PCI\VEN_10EC&DEV_8125&SUBSYS_23141565&REV_0C\01", false),
            dev("MEDIA", "High Definition Audio Device", r"HDAUDIO\FUNC_01&VEN_10EC&DEV_1220&SUBSYS_15658402&REV_1001\5", true),
            dev("SYSTEM", "AMD GPIO Controller", r"PCI\VEN_1022&DEV_14D8&SUBSYS_00", false),
            dev("SYSTEM", "AMD 3D V-Cache Performance Optimizer", r"ACPI\AMDI0101\0", false),
            dev("BLUETOOTH", "Generic Bluetooth Adapter", r"USB\VID_0489&PID_E10A&REV_0001\00", true),
            dev("NET", "Qualcomm FastConnect 7800 Wi-Fi 7 High Band Simultaneous (HBS) Network Adapter", r"PCI\VEN_17CB&DEV_1107&SUBSYS_00", false),
            dev("MOUSE", "Razer Viper Mini Signature Edition", r"HID\VID_1532&PID_009E&MI_00\7", false),
            dev("MEDIA", "Razer Kraken V3 Pro", r"USB\VID_1532&PID_052C&MI_00\6", false),
            dev("PORTS", "USB Serial Device (COM4)", r"USB\VID_1532&PID_052C&MI_03\6", true),
            dev("USB", "LianLi-Strimer Plus-1.3", r"USB\VID_0CF2&PID_A200\0", true),
            dev("HIDCLASS", "HID-compliant vendor-defined device", r"HID\VID_0CF2&PID_A200\7", true),
        ];
        let apps = vec![app("AMD Chipset Software", "8.11.26.148"), app("Razer Synapse", "4.0.896"), app("L-Connect 3 1.6.30", "1.6.30")];
        let board = Some(Board { label: "BIOSTAR".into(), url: "https://www.biostar.com.tw/".into(), model: "X870E VALKYRIE".into() });
        let c = Ctx { devs: &devs, apps: &apps, board, board_product: "X870E VALKYRIE".into(), cpu: "AMD Ryzen 9 7950X3D 16-Core Processor".into(), win11: true, razer: None };
        let g = build(&c);
        let keys: Vec<(&str, &str)> = g.iter().map(|x| (x.level, x.key.as_str())).collect();
        assert_eq!(
            keys,
            [("tip", "realtek:hda:1220"), ("tip", "generic-bluetooth"), ("info", "realtek:pci:8125"), ("ok", "amd-chipset"), ("ok", "usb:1532"), ("ok", "usb:0CF2")]
        );
        let lan = g.iter().find(|x| x.key == "realtek:pci:8125").unwrap();
        assert!(lan.url.ends_with("cate_id=584") && lan.pick.contains("NetAdapterCx") && lan.compare.contains("2026-06-02"));
        let audio = &g[0];
        assert!(audio.generic && audio.title == "Realtek ALC1220" && audio.search == "X870E VALKYRIE");
        let amd = g.iter().find(|x| x.key == "amd-chipset").unwrap();
        assert!(amd.url.ends_with("/chipsets/am5/x870e.html") && amd.compare.contains("8.11.26.148"));
        let razer = g.iter().find(|x| x.key == "usb:1532").unwrap();
        assert_eq!(razer.devices, ["Razer Viper Mini Signature Edition", "Razer Kraken V3 Pro"]);
        let bt = &g[1];
        assert!(bt.advice.contains("Qualcomm FastConnect 7800"));
    }

    /// Razer's services on its card: one that failed makes the card ask for something, a stopped or
    /// switched-off one doesn't, and no other brand's card shows them.
    #[test]
    fn razers_services_on_its_card() {
        let devs = vec![dev("MOUSE", "Razer DeathAdder V4 Pro", r"USB\VID_1532&PID_00D0\5", false), dev("USB", "NZXT Kraken", r"USB\VID_1E71&PID_2124\6", false)];
        let apps = vec![app("Razer Synapse", "4.0.896"), app("NZXT CAM 4.76.9", "4.76.9")];
        for (state, level) in [("running", "ok"), ("stopped", "ok"), ("disabled", "ok"), ("unknown", "ok"), ("failed", "tip")] {
            let service = crate::razer::Service { name: "Razer Elevation Service".into(), what: String::new(), version: String::new(), state };
            let razer = Some(crate::razer::Suite { parts: vec![], services: vec![service], can_open: true, unread: vec![] });
            let g = build(&Ctx { devs: &devs, apps: &apps, board: None, board_product: String::new(), cpu: String::new(), win11: true, razer });
            let card = |key: &str| g.iter().find(|x| x.key == key).unwrap();
            assert_eq!((card("usb:1532").level, card("usb:1532").suite.is_some()), (level, true), "{state}");
            assert_eq!((card("usb:1E71").level, card("usb:1E71").suite.is_none()), ("ok", true), "{state}");
        }
    }

    #[test]
    fn brand_gear_with_generic_names() {
        // the 13900KS's NZXT device and NZXT CAM, 2026-12-17
        let devs = vec![
            dev("USB", "USB Composite Device", r"USB\VID_1E71&PID_2124\640F", true),
            dev("KEYBOARD", "HID Keyboard Device", r"HID\VID_1E71&PID_2124&MI_00&COL02\8", true),
            dev("MOUSE", "HID-compliant mouse", r"HID\VID_1E71&PID_2124&MI_00&COL01\8", true),
            // Logitech with generic names only: both apps, as nothing tells gaming gear from office gear
            dev("USB", "USB Composite Device", r"USB\VID_046D&PID_C547\5", true),
            // a shared vendor ID needs a name to tell the brand
            dev("HIDCLASS", "HID-compliant vendor-defined device", r"HID\VID_0CF2&PID_A200\7", true),
        ];
        let apps = vec![app("NZXT CAM 4.76.9", "4.76.9")];
        let c = Ctx { devs: &devs, apps: &apps, board: None, board_product: String::new(), cpu: String::new(), win11: true, razer: None };
        let g = build(&c);
        let nzxt = g.iter().find(|x| x.key == "usb:1E71").expect("NZXT card");
        assert_eq!((nzxt.level, nzxt.driver.as_str()), ("ok", "已装 NZXT CAM 4.76.9"));
        assert_eq!(nzxt.devices.len(), 1);
        let logi = g.iter().find(|x| x.key == "usb:046D").expect("Logitech card");
        assert!(logi.driver.contains("Logitech G HUB") && logi.driver.contains("Logi Options+"), "{}", logi.driver);
        assert!(!g.iter().any(|x| x.key == "usb:0CF2"));
    }

    #[test]
    fn brand_apps_for_update_and_install() {
        // the 13900KS's Razer mouse, Corsair headset and NZXT device (2026-12-17), iCUE not installed here
        let devs = vec![
            dev("MOUSE", "Razer DeathAdder V4 Pro", r"USB\VID_1532&PID_00D0\5", false),
            dev("MEDIA", "CORSAIR VIRTUOSO MAX WIRELESS Gaming Headset", r"USB\VID_1B1C&PID_0A8F\6", false),
            dev("USB", "USB Composite Device", r"USB\VID_1E71&PID_2124\640F", true),
        ];
        let apps = vec![app("Razer Synapse", "4.0.896"), app("NZXT CAM 4.76.9", "4.76.9")];
        let c = Ctx { devs: &devs, apps: &apps, board: None, board_product: String::new(), cpu: String::new(), win11: true, razer: None };
        let g = build(&c);
        let card = |key: &str| g.iter().find(|x| x.key == key).unwrap_or_else(|| panic!("{key}")).apps.clone();
        // Razer: installed, but no winget package that tracks Synapse
        let razer = card("usb:1532");
        assert_eq!((razer[0].version.as_str(), razer[0].winget.len(), razer[0].can_install), ("4.0.896", 0, false));
        // Corsair: not installed, iCUE 5 first, signer checked: 安装
        let corsair = card("usb:1B1C");
        assert_eq!((corsair[0].version.as_str(), corsair[0].winget[0].as_str(), corsair[0].can_install), ("", "Corsair.iCUE.5", true));
        // NZXT: installed, so an update only
        let nzxt = card("usb:1E71");
        assert_eq!((nzxt[0].version.as_str(), nzxt[0].winget[0].as_str(), nzxt[0].can_install), ("4.76.9", "NZXT.CAM", false));
        // every 安装 target names a signer and is the first package of its app
        for b in BRANDS {
            for a in b.apps {
                assert!(a.signer.is_empty() || !a.winget.is_empty(), "{}", a.name);
            }
        }
    }

    #[test]
    fn guides_for_the_8700g_pc() {
        // Ryzen 7 8700G / MSI B850M POWER, as Windows reported it on 2026-12-16
        let with = |mut d: RawDevice, provider: &str, version: &str, date: &str| {
            d.provider = provider.into();
            d.version = version.into();
            d.date = date.into();
            d
        };
        let devs = vec![
            with(dev("NET", "Realtek PCIe 5GbE Family Controller", r"PCI\VEN_10EC&DEV_8126&SUBSYS_7E831462&REV_01\01", false), "Realtek", "1126.31.603.2026", "2026-06-03"),
            with(dev("MEDIA", "Realtek USB Audio", r"USB\VID_0DB0&PID_CC78&MI_00\9&35C6D42C&0&0000", false), "Realtek Semiconductor Corp.", "6.4.0.2447", "2025-11-12"),
            dev("HIDCLASS", "USB Input Device", r"USB\VID_0DB0&PID_CC78&MI_07\9&35C6D42C&0&0007", true),
            with(dev("NET", "MediaTek Wi-Fi 7 MT7927 Wireless LAN Card", r"PCI\VEN_14C3&DEV_7927&SUBSYS_E0FE105B&REV_00\6", false), "MediaTek, Inc.", "26.40.3.70", "2026-09-24"),
            with(dev("BLUETOOTH", "MediaTek Bluetooth Adapter", r"USB\VID_0489&PID_E110&MI_00\9&5F03BC&0&0000", false), "Mediatek Inc.", "26.40.3.69", "2026-09-24"),
            dev("BLUETOOTH", "Microsoft Bluetooth Enumerator", r"BTH\MS_BTHBRB\A&103FC075&0&1", true),
            dev("MEDIA", "USB Audio 2.0", r"USB\VID_2FC6&PID_F828&MI_00\7", true),
            with(dev("SYSTEM", "AMD SMBUS", r"PCI\VEN_1022&DEV_790B&SUBSYS_7E831462&REV_71\3", false), "Advanced Micro Devices, Inc", "2.0.0.29", "2025-01-01"),
        ];
        let apps = vec![app("AMD Chipset Software", "8.11.26.148")];
        let board = Some(Board { label: "MSI".into(), url: "https://www.msi.com/support".into(), model: "B850MPOWER".into() });
        let c = Ctx { devs: &devs, apps: &apps, board, board_product: "B850MPOWER (MS-7E83)".into(), cpu: "AMD Ryzen 7 8700G w/ Radeon 780M Graphics".into(), win11: true, razer: None };
        let g = build(&c);
        let keys: Vec<(&str, &str)> = g.iter().map(|x| (x.level, x.key.as_str())).collect();
        assert_eq!(keys, [("info", "realtek:pci:8126"), ("info", "realtek:usb:0DB0:CC78"), ("info", "mediatek-wireless"), ("ok", "amd-chipset")]);
        let audio = &g[1];
        assert_eq!((audio.title.as_str(), audio.devices.len()), ("Realtek USB Audio", 1));
        assert!(audio.pick.contains("Realtek USB Audio") && audio.compare.contains("2025-11-12") && audio.search == "B850MPOWER");
        let mtk = &g[2];
        assert_eq!(mtk.title, "MediaTek MT7927");
        assert_eq!(mtk.devices, ["MediaTek Wi-Fi 7 MT7927 Wireless LAN Card", "MediaTek Bluetooth Adapter"]);
        assert!(mtk.driver.contains("26.40.3.70") && mtk.driver.contains("26.40.3.69") && mtk.url == "https://www.msi.com/support");
        assert_eq!(mtk.dev_ids.len(), 2);
        // a headset with a Realtek chip under its own maker's ID is not the board's sound
        assert!(realtek_chip(&dev("MEDIA", "Razer Kraken V3 Pro", r"USB\VID_1532&PID_052C&MI_00\6", false)).is_none());
        assert_eq!(mt_model("MediaTek Wi-Fi 6E MT7922 (RZ616) 160MHz PCIe Adapter"), "MT7922");
        assert_eq!(mt_model("MediaTek Bluetooth Adapter"), "");
    }

    /// MSI gear on another maker's board (the 9800X3D / ASRock X870E Taichi OCF, 2026-12-20: MLG
    /// keyboard 0DB0:8A8F and mouse 0DB0:E52E, generic names only) gets the MSI Center card; on MSI's
    /// own boards VID 0DB0 is the onboard audio (above), which gets none.
    #[test]
    fn msi_gear_on_an_asrock_board() {
        let devs = vec![
            dev("USB", "USB Composite Device", r"USB\VID_0DB0&PID_8A8F\6&185282C&0&2", true),
            dev("KEYBOARD", "HID Keyboard Device", r"HID\VID_0DB0&PID_8A8F&MI_00\8&29D7BA8D&0&0000", true),
            dev("MOUSE", "HID-compliant mouse", r"HID\VID_0DB0&PID_E52E&MI_00\C&23FFB9C6&0&0000", true),
        ];
        let apps = vec![app("MSI Center SDK", "3.2026.0810.01")];
        let board = Some(Board { label: "ASRock".into(), url: "https://www.asrock.com/support/index.asp".into(), model: "X870E Taichi OCF".into() });
        let c = Ctx { devs: &devs, apps: &apps, board, board_product: "X870E Taichi OCF".into(), cpu: "AMD Ryzen 7 9800X3D 8-Core Processor".into(), win11: true, razer: None };
        let g = build(&c);
        let msi = g.iter().find(|x| x.key == "usb:0DB0").expect("MSI card");
        assert_eq!(msi.apps.len(), 1);
        assert_eq!(msi.apps[0].name, "MSI Center");
        assert_eq!(msi.apps[0].winget, ["9NVMNJCR03XV", "MSI.MSICenter"]);
        assert!(!msi.apps[0].can_install);
        // installed either way here: the Store package if this PC has it, else the SDK's entry
        assert_eq!(msi.level, "ok");
        assert_eq!(msi.devices.len(), 1); // the placeholder line
        let msi_board = Some(Board { label: "MSI".into(), url: "https://www.msi.com/support".into(), model: "B850MPOWER".into() });
        let c = Ctx { board: msi_board, ..c };
        assert!(!build(&c).iter().any(|x| x.key == "usb:0DB0"));
    }

    #[test]
    fn x3d_without_scheduler_driver_is_a_warning() {
        assert!(split_cache_x3d("AMD Ryzen 9 9955HX3D 16-Core Processor") && split_cache_x3d("AMD Ryzen 9 7950X3D 16-Core Processor"));
        assert!(!split_cache_x3d("AMD Ryzen 9 9950X3D2 16-Core Processor") && !split_cache_x3d("AMD Ryzen 7 9800X3D 8-Core Processor"));
        let devs = vec![dev("SYSTEM", "AMD GPIO Controller", r"PCI\VEN_1022&DEV_14D8&SUBSYS_00", false)];
        let c = Ctx { devs: &devs, apps: &[], board: None, board_product: "B650M PRO RS".into(), cpu: "AMD Ryzen 9 9950X3D 16-Core Processor".into(), win11: true, razer: None };
        let g = build(&c);
        assert_eq!(g[0].level, "warn");
        assert!(g[0].url.ends_with("/am5/b650.html"));
    }
}
