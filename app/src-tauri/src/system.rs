//! Hardware/OS information, restart detection, System Restore points.

use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::time::Duration;
use wmi::{Variant, WMIConnection};

use crate::util::{self, data_dir, fmt_size, log};

pub(crate) type Row = HashMap<String, Variant>;

pub fn var_str(v: Option<&Variant>) -> String {
    match v {
        None | Some(Variant::Null) | Some(Variant::Empty) => String::new(),
        Some(Variant::String(s)) => s.trim().to_string(),
        Some(Variant::Array(a)) => a.first().map(|x| var_str(Some(x))).unwrap_or_default(),
        Some(Variant::I1(x)) => x.to_string(),
        Some(Variant::I2(x)) => x.to_string(),
        Some(Variant::I4(x)) => x.to_string(),
        Some(Variant::I8(x)) => x.to_string(),
        Some(Variant::UI1(x)) => x.to_string(),
        Some(Variant::UI2(x)) => x.to_string(),
        Some(Variant::UI4(x)) => x.to_string(),
        Some(Variant::UI8(x)) => x.to_string(),
        Some(Variant::R4(x)) => x.to_string(),
        Some(Variant::R8(x)) => x.to_string(),
        Some(Variant::Bool(x)) => x.to_string(),
        Some(_) => String::new(),
    }
}

pub fn var_list(v: Option<&Variant>) -> Vec<String> {
    match v {
        Some(Variant::Array(a)) => a.iter().map(|x| var_str(Some(x))).filter(|s| !s.is_empty()).collect(),
        other => {
            let s = var_str(other);
            if s.is_empty() { vec![] } else { vec![s] }
        }
    }
}

pub fn wmi() -> Result<WMIConnection, String> {
    WMIConnection::new().map_err(|e| tr!("连接 WMI 失败：{e}", e))
}

pub fn wmi_query(w: &WMIConnection, q: &str) -> Result<Vec<Row>, String> {
    w.raw_query::<Row>(q).map_err(|e| e.to_string())
}

/// The rows of a query, none when it fails (logged). Where "none" would be told to the user as a
/// fact, ask with `wmi_query`.
pub fn wmi_rows(w: &WMIConnection, q: &str) -> Vec<Row> {
    wmi_query(w, q).unwrap_or_else(|e| {
        crate::util::log(&format!("WMI query failed: {q}: {e}"));
        Vec::new()
    })
}

/// WMI datetime "20240115000000.000000-000" -> "2024-01-15"
pub fn wmi_date(s: &str) -> String {
    if s.len() >= 8 && s[..8].chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8])
    } else {
        s.to_string()
    }
}

/// The AMD Software version people know ("Adrenalin 26.11.2"), from the display driver's own
/// registry key: Enum\<device>\Driver names its key under Control\Class. Readable without admin.
fn amd_friendly(pnp: &str) -> String {
    let (edition, ver) = amd_software(pnp);
    amd_friendly_text(&edition, &ver)
}

/// The display driver key's RadeonSoftwareEdition and RadeonSoftwareVersion ("26.8.1"), empty when
/// missing. Cheap: read again every second or so while AMD's installer runs (amddrv.rs).
pub(crate) fn amd_software(pnp: &str) -> (String, String) {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let lm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(dev) = lm.open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\{pnp}")) else { return Default::default() };
    let Ok(drv) = dev.get_value::<String, _>("Driver") else { return Default::default() };
    let Ok(k) = lm.open_subkey(format!(r"SYSTEM\CurrentControlSet\Control\Class\{drv}")) else { return Default::default() };
    let get = |n: &str| k.get_value::<String, _>(n).unwrap_or_default().trim().to_string();
    (get("RadeonSoftwareEdition"), get("RadeonSoftwareVersion"))
}

/// "AMD Software: Adrenalin Edition" + "26.11.2" → "Adrenalin 26.11.2"
pub(crate) fn amd_friendly_text(edition: &str, ver: &str) -> String {
    let ver = ver.trim();
    if !ver.starts_with(|c: char| c.is_ascii_digit()) {
        return String::new();
    }
    let e = edition.to_uppercase();
    if e.contains("ADRENALIN") {
        format!("Adrenalin {ver}")
    } else if e.contains("PRO") {
        format!("AMD Software PRO {ver}")
    } else {
        format!("AMD Software {ver}")
    }
}

/// NVIDIA Windows driver version 32.0.16.2147 -> 621.47. Windows drops the leading zeros of the
/// last field (601.23 shows up as 32.0.16.123), so that field is padded back to 4 digits before
/// taking the last 5 digits of field 3 + field 4. None for a card on Microsoft's basic display
/// driver, whose version is the Windows build (10.0.26100.9818 read as "98.18").
pub fn nvidia_friendly(ver: &str) -> Option<String> {
    let parts: Vec<&str> = ver.trim().split('.').map(|p| p.trim()).collect();
    if parts.len() != 4 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) || parts[3].len() > 4 || (parts[0] == "10" && parts[1] == "0") {
        return None;
    }
    let digits = format!("{}{:0>4}", parts[2], parts[3]);
    if digits.len() < 5 {
        return None;
    }
    let l5 = &digits[digits.len() - 5..];
    let major = l5[..3].trim_start_matches('0');
    Some(format!("{}.{}", if major.is_empty() { "0" } else { major }, &l5[3..]))
}

#[derive(Serialize, Clone, Debug)]
pub struct Gpu {
    pub name: String,
    pub vendor: String, // nvidia | amd | intel | other
    pub device_id: String,
    /// PnP instance id ("PCI\VEN_10DE&DEV_2203…")
    #[serde(skip)]
    pub pnp: String,
    pub driver_version: String,
    pub friendly_version: String,
    pub driver_date: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProblemDevice {
    pub name: String,
    pub code: u32,
    pub meaning: String,
    pub hardware_id: String,
    /// A driver could fix it (false for a USB device that never answered: a cable / port problem, and
    /// for what a graphics card that was taken out left, `oldgpu::left_behind`, and a card's lights).
    pub driver_may_help: bool,
    /// Nothing the user needs is missing (`drive_extra`, `card_lights` without a driver): the driver page explains it,
    /// the overview doesn't list or count it.
    pub harmless: bool,
    /// For a USB device: which hub port it is plugged into and what else is on that hub, ready to
    /// show (`usb_place_text`); empty for other devices.
    pub usb_place: String,
    /// Windows' instance id, by which the page names the device to restart. It can hold a serial number:
    /// never in a log, a report or anything else that leaves the PC.
    pub instance: String,
    /// Stopping and starting it again may help, and nothing hangs on it (`devrestart::offered`).
    pub can_restart: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct SystemInfo {
    pub computer: String,
    pub model: String,
    pub os: String,
    pub os_build: String,
    pub cpu: String,
    pub memory: String,
    pub board: String,
    pub bios: String,
    pub gpus: Vec<Gpu>,
    pub problem_devices: Vec<ProblemDevice>,
    /// Windows couldn't be asked for them: the empty list then says nothing
    pub problems_unread: bool,
    pub is_admin: bool,
    pub winget: Option<String>,
    pub reboot_pending: bool,
    pub arch: String,
}

fn pci_part(pnp: &str, key: &str) -> String {
    let up = pnp.to_uppercase();
    up.split(['\\', '&'])
        .find_map(|p| p.strip_prefix(key).map(|s| s.chars().take(4).collect::<String>()))
        .unwrap_or_default()
}

pub fn gpus(w: &WMIConnection) -> Vec<Gpu> {
    wmi_rows(w, "SELECT Name, DriverVersion, DriverDate, PNPDeviceID FROM Win32_VideoController")
        .iter()
        .map(|r| {
            let pnp = var_str(r.get("PNPDeviceID"));
            let ven = pci_part(&pnp, "VEN_");
            let vendor = match ven.as_str() {
                "10DE" => "nvidia",
                "1002" | "1022" => "amd",
                "8086" => "intel",
                _ => "other",
            };
            let ver = var_str(r.get("DriverVersion"));
            let friendly = match vendor {
                "nvidia" => nvidia_friendly(&ver).unwrap_or_default(),
                "amd" => amd_friendly(&pnp),
                _ => String::new(),
            };
            Gpu {
                name: var_str(r.get("Name")),
                vendor: vendor.into(),
                device_id: pci_part(&pnp, "DEV_"),
                pnp: pnp.clone(),
                driver_version: ver,
                friendly_version: friendly,
                driver_date: wmi_date(&var_str(r.get("DriverDate"))),
            }
        })
        .collect()
}

/// `gpus` for lists people read (overview, driver page): identical cards get " #1", " #2" … in slot
/// (PCI bus) order, as on the hardware page, and stand together in that order. Code that matches
/// cards by Windows' own name keeps using `gpus`.
pub fn gpus_numbered(w: &WMIConnection) -> Vec<Gpu> {
    let list = gpus(w);
    let bus: Vec<Option<u32>> = list.iter().map(|g| crate::pcie::bus_number(&g.pnp)).collect();
    let names: Vec<String> = list.iter().map(|g| g.name.clone()).collect();
    let numbered = crate::hw::number_twins(&names.iter().cloned().zip(bus.iter().copied()).collect::<Vec<_>>());
    let mut out: Vec<Gpu> = twin_order(&names, &bus).into_iter().map(|i| Gpu { name: numbered[i].clone(), ..list[i].clone() }).collect();
    // the cards first, programs' virtual displays below them
    out.sort_by_key(|g| virtual_card(&g.pnp));
    out
}

/// A program's virtual display (MuMu, ToDesk, Parsec …), by its PnP id: made up, not plugged in. Windows' own
/// basic display driver is `ROOT\` too and stands for a real card.
fn virtual_card(pnp: &str) -> bool {
    let p = pnp.to_ascii_uppercase();
    (p.starts_with(r"ROOT\") || p.starts_with(r"SWD\")) && !p.starts_with(r"ROOT\BASICDISPLAY")
}

/// The cards for the overview: without virtual displays, unless there is nothing else (a virtual PC).
fn real_cards(list: Vec<Gpu>) -> Vec<Gpu> {
    let any = list.iter().any(|g| !virtual_card(&g.pnp));
    list.into_iter().filter(|g| !any || !virtual_card(&g.pnp)).collect()
}

/// Display order: Windows' order, except that cards sharing a name stand where the first of them
/// is, in slot order (no bus last).
fn twin_order(names: &[String], bus: &[Option<u32>]) -> Vec<usize> {
    let first = |i: usize| names.iter().position(|n| *n == names[i]).unwrap_or(i);
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| (first(i), bus[i].is_none(), bus[i], i));
    order
}

/// An NPU (device class ComputeAccelerator) and the driver it runs.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Npu {
    /// with the maker in front when the driver leaves it out ("AMD NPU Compute Accelerator Device")
    pub name: String,
    pub provider: String,
    pub driver_version: String,
    pub driver_date: String,
    pub device_id: String,
}

/// "PCI\VEN_1022&DEV_1502&…\4&2f0a…" → "PCI\VEN_1022&DEV_1502&…": what the device is, without the part that
/// names this one device in this PC (for USB devices often their serial number).
pub fn hardware_part(instance: &str) -> &str {
    match instance.match_indices('\\').nth(1) {
        Some((at, _)) => &instance[..at],
        None => instance,
    }
}

/// NPUs: present devices of Windows' ComputeAccelerator class. Asked from SetupAPI for that class
/// only: the WMI query this replaced (Win32_PnPSignedDriver WHERE DeviceClass = …) walks every
/// driver on the PC and took 1.7 s on the 13900KS, which has no NPU, out of a 2.1 s hardware read.
pub fn npus() -> Vec<Npu> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::GUID_DEVCLASS_COMPUTEACCELERATOR;
    class_devices(&GUID_DEVCLASS_COMPUTEACCELERATOR)
        .into_iter()
        .map(|d| {
            let vendor = u32::from_str_radix(&pci_part(&d.id, "VEN_"), 16).unwrap_or(0);
            Npu { name: crate::accel::display_name(&d.name, vendor), provider: d.provider, driver_version: d.version, driver_date: d.date, device_id: hardware_part(&d.id).to_string() }
        })
        .filter(|n| !n.name.is_empty())
        .collect()
}

/// The TPM's device name ("Trusted Platform Module 2.0", translated on other Windows: "Module de
/// plateforme sécurisée 2.0"): a present device of the SecurityDevices class that runs Windows' TPM
/// driver (service "TPM"). Not told by the name, which found no TPM on a Japanese or French Windows,
/// nor by the ID alone: some chips have the maker's own ("ACPI\STM0125"). The class also holds AMD's PSP.
pub fn tpm_name() -> Option<String> {
    // GUID_DEVCLASS_SECURITYDEVICES (devguid.h; not in the windows crate)
    const SECURITY_DEVICES: windows::core::GUID = windows::core::GUID::from_u128(0xd94ee5d8_d189_4994_83d2_f68d7d41b0e6);
    let service = |id: &str| -> String {
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\{id}")).and_then(|k| k.get_value("Service")).unwrap_or_default()
    };
    class_devices(&SECURITY_DEVICES).into_iter().find(|d| is_tpm(&d.name, &d.id, &service(&d.id))).map(|d| if d.name.is_empty() { "TPM".into() } else { d.name })
}

fn is_tpm(name: &str, id: &str, service: &str) -> bool {
    let id = id.to_ascii_uppercase();
    service.eq_ignore_ascii_case("TPM") || id.starts_with(r"ACPI\MSFT0101") || id.starts_with(r"ACPI\PNP0C31") || name.to_ascii_lowercase().starts_with("trusted platform module")
}

/// Names of the present Display-class devices made by Intel (PCI vendor 8086), devices switched off
/// in Device Manager included: an integrated GPU the BIOS has switched off isn't on the bus at all.
pub fn intel_display_devices() -> Vec<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::GUID_DEVCLASS_DISPLAY;
    class_devices(&GUID_DEVCLASS_DISPLAY).into_iter().filter(|d| d.id.to_ascii_uppercase().starts_with("PCI\\VEN_8086&")).map(|d| d.name).collect()
}

/// Whether Windows has the processor's Intel integrated graphics (an Intel display device that
/// `display::integrated` calls integrated): ASUS boards switch it off in the BIOS by default when a
/// graphics card is in, the 13900KS's among them.
pub fn intel_igpu_present() -> bool {
    intel_display_devices().iter().any(|n| crate::display::integrated(n, "Intel") == Some(true))
}

/// A present device of one setup class, with what Win32_PnPSignedDriver reports for it: DeviceName
/// (the INF's device description), DriverProviderName, DriverVersion, DriverDate (as "YYYY-MM-DD"),
/// DeviceID (the instance id).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ClassDevice {
    pub(crate) name: String,
    pub(crate) provider: String,
    pub(crate) version: String,
    pub(crate) date: String,
    pub(crate) id: String,
}

pub(crate) fn class_devices(class: &windows::core::GUID) -> Vec<ClassDevice> {
    devices(Some(class))
}

/// Every present device of every class, the same way.
pub(crate) fn all_devices() -> Vec<ClassDevice> {
    devices(None)
}

fn devices(class: Option<&windows::core::GUID>) -> Vec<ClassDevice> {
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    use windows::Win32::Devices::Properties as pr;
    let mut out = vec![];
    unsafe {
        let set = match class {
            Some(c) => di::SetupDiGetClassDevsW(Some(c), None, None, di::DIGCF_PRESENT),
            None => di::SetupDiGetClassDevsW(None, None, None, di::DIGCF_PRESENT | di::DIGCF_ALLCLASSES),
        };
        let Ok(set) = set else { return out };
        let raw = |d: &di::SP_DEVINFO_DATA, key: &windows::Win32::Foundation::DEVPROPKEY| -> Option<(pr::DEVPROPTYPE, Vec<u8>)> {
            let mut ty = pr::DEVPROPTYPE(0);
            let mut need = 0u32;
            let _ = di::SetupDiGetDevicePropertyW(set, d, key, &mut ty, None, Some(&mut need), 0);
            if need == 0 {
                return None;
            }
            let mut b = vec![0u8; need as usize];
            di::SetupDiGetDevicePropertyW(set, d, key, &mut ty, Some(&mut b), None, 0).ok()?;
            Some((ty, b))
        };
        let text = |d: &di::SP_DEVINFO_DATA, key: &windows::Win32::Foundation::DEVPROPKEY| -> String {
            match raw(d, key) {
                Some((ty, b)) if ty == pr::DEVPROP_TYPE_STRING => {
                    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    String::from_utf16_lossy(&w).trim().to_string()
                }
                _ => String::new(),
            }
        };
        for i in 0..4096 {
            let mut d = di::SP_DEVINFO_DATA { cbSize: std::mem::size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if di::SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            let date = match raw(&d, &pr::DEVPKEY_Device_DriverDate) {
                Some((ty, b)) if ty == pr::DEVPROP_TYPE_FILETIME && b.len() == 8 => filetime_date(u64::from_le_bytes(b.try_into().unwrap_or_default())),
                _ => String::new(),
            };
            out.push(ClassDevice {
                name: text(&d, &pr::DEVPKEY_Device_DeviceDesc),
                provider: text(&d, &pr::DEVPKEY_Device_DriverProvider),
                version: text(&d, &pr::DEVPKEY_Device_DriverVersion),
                date,
                id: text(&d, &pr::DEVPKEY_Device_InstanceId),
            });
        }
        let _ = di::SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// A device Windows has a record of, present or not (Device Manager's 显示隐藏的设备), with its
/// hardware and compatible IDs: what a Windows Update driver offer's hardware ID is matched against.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct KnownDevice {
    /// instance id, upper case
    pub(crate) id: String,
    pub(crate) name: String,
    /// setup class name ("Display")
    pub(crate) class: String,
    /// hardware IDs then compatible IDs, lower case
    pub(crate) ids: Vec<String>,
    pub(crate) present: bool,
    /// the INFs it uses, lower case ("oem16.inf"): its driver's and its extensions'
    pub(crate) infs: Vec<String>,
    /// the INF of the driver it ran before, lower case: what Device Manager's “Roll Back Driver”
    /// goes back to; "" when Windows keeps none (`previous_driver_inf`)
    pub(crate) previous: String,
}

/// The device property that names the driver a device ran before: an undocumented key of the
/// install-date set (`DEVPKEY_Device_InstallDate` is pid 100 of it), next to pid 3, which names the
/// current one. Both hold a driver node: "oem92.inf:f95ead86efa88202:MTKBT_A2_2.NTamd64:26.40.3.69:
/// USB\VID_0489&PID_E13A&MI_00" (9700X workstation, 2026-12-23: its MediaTek Bluetooth adapter runs
/// oem105.inf, the same version dated four days later, and pid 4 names oem92.inf).
const PREVIOUS_DRIVER_NODE: windows::Win32::Foundation::DEVPROPKEY =
    windows::Win32::Foundation::DEVPROPKEY { fmtid: windows::core::GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29), pid: 4 };

/// The INF a driver node names, lower case ("oem92.inf"); None for anything that isn't one.
pub(crate) fn previous_driver_inf(node: &str) -> Option<String> {
    let inf = node.split(':').next()?.trim().to_lowercase();
    (inf.len() > 4 && inf.ends_with(".inf") && !inf.contains(['\\', '/'])).then_some(inf)
}

/// Every device Windows has a record of, including the ones not in the PC now: Win32_PnPEntity
/// leaves those out, yet Windows Update offers drivers for them. On the 9800X3D / X870E Taichi OCF
/// (2026-12-20) it offered AMD's 727 MB display driver for the processor's Radeon graphics
/// (PCI\VEN_1002&DEV_13C0, switched off in the BIOS, `Get-PnpDevice` Present False). Reads only;
/// an empty list when SetupAPI fails.
pub(crate) fn known_devices() -> Vec<KnownDevice> {
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    use windows::Win32::Devices::Properties as pr;
    let mut out = vec![];
    unsafe {
        // no DIGCF_PRESENT: non-present devices too
        let Ok(set) = di::SetupDiGetClassDevsW(None, None, None, di::DIGCF_ALLCLASSES) else { return out };
        let raw = |d: &di::SP_DEVINFO_DATA, key: &windows::Win32::Foundation::DEVPROPKEY| -> Option<(pr::DEVPROPTYPE, Vec<u8>)> {
            let mut ty = pr::DEVPROPTYPE(0);
            let mut need = 0u32;
            let _ = di::SetupDiGetDevicePropertyW(set, d, key, &mut ty, None, Some(&mut need), 0);
            if need == 0 {
                return None;
            }
            let mut b = vec![0u8; need as usize];
            di::SetupDiGetDevicePropertyW(set, d, key, &mut ty, Some(&mut b), None, 0).ok()?;
            Some((ty, b))
        };
        let strings = |d: &di::SP_DEVINFO_DATA, key: &windows::Win32::Foundation::DEVPROPKEY| -> Vec<String> {
            match raw(d, key) {
                Some((ty, b)) if ty == pr::DEVPROP_TYPE_STRING || ty == pr::DEVPROP_TYPE_STRING_LIST => utf16_strings(&b),
                _ => vec![],
            }
        };
        let text = |d: &di::SP_DEVINFO_DATA, key: &windows::Win32::Foundation::DEVPROPKEY| -> String { strings(d, key).into_iter().next().unwrap_or_default() };
        for i in 0..65536 {
            let mut d = di::SP_DEVINFO_DATA { cbSize: std::mem::size_of::<di::SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if di::SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            let present = matches!(raw(&d, &pr::DEVPKEY_Device_IsPresent), Some((ty, b)) if ty == pr::DEVPROP_TYPE_BOOLEAN && b.first().is_some_and(|&v| v != 0));
            let mut ids: Vec<String> = strings(&d, &pr::DEVPKEY_Device_HardwareIds).into_iter().map(|s| s.to_lowercase()).collect();
            ids.extend(strings(&d, &pr::DEVPKEY_Device_CompatibleIds).into_iter().map(|s| s.to_lowercase()));
            let name = Some(text(&d, &pr::DEVPKEY_Device_FriendlyName)).filter(|s| !s.is_empty()).unwrap_or_else(|| text(&d, &pr::DEVPKEY_Device_DeviceDesc));
            let mut infs = vec![text(&d, &pr::DEVPKEY_Device_DriverInfPath).to_lowercase()];
            infs.extend(strings(&d, &pr::DEVPKEY_Device_ExtendedConfigurationIds).iter().filter_map(|c| c.split_once(':')).map(|(inf, _)| inf.trim().to_lowercase()));
            infs.retain(|x| !x.is_empty());
            let previous = previous_driver_inf(&text(&d, &PREVIOUS_DRIVER_NODE)).unwrap_or_default();
            out.push(KnownDevice { id: text(&d, &pr::DEVPKEY_Device_InstanceId).to_uppercase(), name, class: text(&d, &pr::DEVPKEY_Device_Class), ids, present, infs, previous });
        }
        let _ = di::SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// A REG_SZ / REG_MULTI_SZ property's bytes (UTF-16, NUL-separated) as its strings, empty ones left out.
fn utf16_strings(b: &[u8]) -> Vec<String> {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|&c| c == 0).map(|s| String::from_utf16_lossy(s).trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// A FILETIME (100 ns since 1601, UTC) as "YYYY-MM-DD"; driver dates are midnight UTC.
fn filetime_date(ft: u64) -> String {
    const EPOCH_DIFF_S: i64 = 11_644_473_600;
    let secs = (ft / 10_000_000) as i64 - EPOCH_DIFF_S;
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// A FILETIME as the day it was on this PC's clock.
fn filetime_local_date(ft: u64) -> String {
    let secs = (ft / 10_000_000) as i64 - 11_644_473_600;
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// Hardware ids Windows gives a USB device that did not answer when it was plugged in: a cable,
/// port, power or device fault that no driver can fix (seen 2026-12-13, code 43).
pub(crate) fn usb_link_failure(hwid: &str) -> bool {
    let h = hwid.to_ascii_uppercase();
    [
        r"USB\DEVICE_DESCRIPTOR_FAILURE",
        r"USB\DEVICE_DESCRIPTOR_VALIDATION_FAILURE",
        r"USB\CONFIGURATION_DESCRIPTOR_VALIDATION_FAILURE",
        r"USB\RESET_FAILURE",
        r"USB\SET_ADDRESS_FAILURE",
        r"USB\PORT_RESET_FAILURE",
    ]
    .iter()
    .any(|p| h.starts_with(p))
}

/// The problem code Windows gives a connected device, 0 = none; None when it can't be read.
pub(crate) fn device_problem(instance: &str) -> Option<u32> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_PROB, CR_SUCCESS};
    let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
    (unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, devnode(instance)?, 0) } == CR_SUCCESS).then_some(problem.0)
}

/// What a Device Manager problem code (ConfigManagerErrorCode) means, ready to show.
pub(crate) fn problem_meaning(code: u32) -> String {
    match code {
        1 => tr!("设备配置不正确"),
        3 => tr!("驱动可能已损坏"),
        10 => tr!("设备无法启动"),
        12 => tr!("资源冲突"),
        14 => tr!("需要重启电脑才能正常工作"),
        18 => tr!("需要重新安装驱动"),
        19 => tr!("注册表里的配置信息损坏"),
        21 => tr!("Windows 正在移除这个设备"),
        24 => tr!("设备不存在或没装好驱动"),
        28 => tr!("没有安装驱动"),
        31 => tr!("驱动无法加载"),
        32 => tr!("驱动服务被禁用"),
        37 => tr!("驱动初始化失败"),
        39 => tr!("驱动损坏或缺失"),
        43 => tr!("设备报告了问题（常见于显卡/USB）"),
        45 => tr!("设备当前没有连接"),
        48 => tr!("驱动因兼容性问题被阻止"),
        52 => tr!("驱动签名无法验证"),
        _ => tr!("设备有问题"),
    }
}

/// Problem codes of a device that has no fault, so it is never listed as one: 22 = switched off in Device
/// Manager, 45 = not connected, 47 = ejected ("safely removed") and still plugged in (CM_PROB_HELD_FOR_EJECT).
/// 47 was shown as "设备有问题" with the advice to look for a driver (two USB sticks, 13900KS, 2027-01-01).
pub(crate) const NO_FAULT: [u32; 3] = [22, 45, 47];

/// The question to WMI for the devices with a fault.
fn faults_query() -> String {
    let skip: String = NO_FAULT.iter().map(|c| format!(" AND ConfigManagerErrorCode <> {c}")).collect();
    format!("SELECT Name, ConfigManagerErrorCode, HardwareID, PNPDeviceID FROM Win32_PnPEntity WHERE ConfigManagerErrorCode <> 0{skip}")
}

/// The devices Windows reports a problem with. An error when it can't be asked: an empty list means
/// that every device works.
pub fn problem_devices(w: &WMIConnection) -> Result<Vec<ProblemDevice>, String> {
    #[allow(unused_mut)]
    let mut out: Vec<ProblemDevice> = wmi_query(w, &faults_query())
    .inspect_err(|e| log(&format!("problem devices: {e}")))?
    .iter()
    .map(|r| {
        let code: u32 = var_str(r.get("ConfigManagerErrorCode")).parse().unwrap_or(0);
        let name = var_str(r.get("Name"));
        let hardware_id = var_list(r.get("HardwareID")).into_iter().next().unwrap_or_default();
        let instance = var_str(r.get("PNPDeviceID"));
        let left = crate::oldgpu::left_behind(&hardware_id, &instance);
        let mut p = problem_device(name, code, hardware_id, &instance);
        if left {
            p.meaning = tr!("这是拆下的 NVIDIA 显卡留下的，不用装驱动：到“卸载软件”页的“卸载残留”里清理掉就行");
            p.driver_may_help = false;
            p.can_restart = false;
        }
        p
    })
    .collect();
    // debug builds only: show a working device as if it had failed, to try the window's text
    #[cfg(debug_assertions)]
    if let Ok(id) = std::env::var("RIGWISE_PROBLEM_PRETEND") {
        out.push(problem_device(format!("{id} (RIGWISE_PROBLEM_PRETEND)"), 43, r"USB\PORT_RESET_FAILURE".into(), &id));
    }
    Ok(out)
}

/// The control interface an external drive shows beside the disk itself (SCSI enclosure services, "WD SES
/// Device USB Device"): only its maker's programs use it, to set a password or the light. Windows has no
/// driver of its own for it, so it stays at code 28 until Western Digital's is there, and the disk works
/// without. The names are those Western Digital's driver lists for WD, SanDisk and G-DRIVE.
/// Seen on a PC with an i5-14400 (2026-12-30), whose owner took it for a fault.
pub(crate) fn drive_extra(hardware_id: &str) -> bool {
    let id = hardware_id.to_lowercase();
    [r"usbstor\other", r"scsi\enclosure"].iter().filter_map(|p| id.strip_prefix(p)).any(|x| x.contains("ses_device") || x.contains("my_book_device"))
}

/// The light controller a card maker puts on an Intel Arc B580, "NF I2C Slave Device" on the card's own I2C
/// bus ("Intel(R) NF I2C Host Controller"). Intel's article 000100353 calls it the add-in card's RGB LED
/// device and sends people to the card's maker. An ASRock card works without a driver for it (Ryzen 9 9950X,
/// COLORFUL X870E, 2027-01-01). Only the address read there: what else may be on that bus isn't known.
fn card_lights(hardware_id: &str) -> bool {
    hardware_id.eq_ignore_ascii_case(r"{5CDD8C40-2EC8-4363-9629-C43D92197B68}\ADR_0X0036")
}

fn problem_device(name: String, code: u32, hardware_id: String, instance: &str) -> ProblemDevice {
    let usb = usb_link_failure(&hardware_id);
    let lights = code == 28 && card_lights(&hardware_id);
    let harmless = lights || code == 28 && drive_extra(&hardware_id);
    let can_restart = crate::devrestart::offered(code, &hardware_id, instance);
    ProblemDevice {
        name: if name.is_empty() { tr!("未知设备") } else { name },
        code,
        meaning: if usb {
            tr!("USB 设备没有正常应答，装驱动解决不了：拔下重插，换个 USB 口或数据线（机箱前面板的口改插主板后面的），还不行就是设备或线坏了")
        } else if lights {
            tr!("这是显卡上的灯光控制器（RGB 灯），是显卡厂商加的，只有调灯光时用得上。没装驱动不影响画面和游戏，可以不管")
        } else if harmless {
            tr!("这是移动硬盘自带的控制接口，只有厂商自己的软件（设密码、调指示灯）用得上。没装驱动不影响存取文件，可以不管")
        } else {
            problem_meaning(code)
        },
        hardware_id,
        driver_may_help: !usb && !lights,
        harmless,
        usb_place: usb_place(instance)
            .map(|mut p| {
                if usb {
                    p.last = last_on_port(&usb_records(), &p.hub_id, p.port).map(|r| (r.name.clone(), filetime_local_date(r.arrived)));
                } else {
                    // only a failed device is named after its port: for others the date is just when it was set up
                    p.since.clear();
                }
                usb_place_text(&p)
            })
            .unwrap_or_default(),
        instance: instance.to_string(),
        can_restart,
    }
}

/// Where a USB device is plugged in. Windows calls a device that failed before it said who it is
/// only "Unknown USB Device (Port Reset Failed)", VID_0000, so the hub port and what else is on that
/// hub are all there is to find the plug by. Seen on the Ryzen 9 9950X / X870E APEX (2026-12-19):
/// port 3 of the 4-port hub ("USB2.1 Hub", 18DC:0B05) in an ROG Throne Qi headset stand, beside the
/// stand's own parts (ports 1 and 2) and an ROG BALTEUS Qi mousepad (port 4), whose second plug, a
/// pass-through lead, sat in port 3 with a Keychron M5 mouse at its end; Windows had recorded the same
/// failure on that port since the day it was installed (2026-03-28).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsbPlace {
    /// The hub port (CM_DRP_ADDRESS of the device on the hub; USB ports count from 1).
    pub port: u32,
    /// The hub is the root hub of one of the PC's own USB controllers: a socket on the board or the case.
    pub root: bool,
    /// The hub's name as it reports itself ("USB2.1 Hub"), for a root hub its controller's name.
    pub hub: String,
    /// The hub's instance id.
    pub hub_id: String,
    /// (port, name) of the other devices on that hub, by port.
    pub neighbours: Vec<(u32, String)>,
    /// "YYYY-MM-DD" when Windows first set up this device instance, if more than a day ago. Windows
    /// names a failed device after its port ("USB\VID_0000&PID_0001\<hub>&<port>"), so for one that
    /// failed this is the first time the same failure happened on this port.
    pub since: String,
    /// For a failed device: the last one Windows recorded on this port that isn't connected now, with the
    /// day it was last connected (`last_on_port`). Possibly the one that fails, never known to be.
    pub last: Option<(String, String)>,
}

/// A USB device Windows has a record of, connected or not, as far as `last_on_port` needs it.
#[derive(Clone, Debug, Default, PartialEq)]
struct UsbRecord {
    /// "VID_0B05&PID_1ACE"
    model: String,
    name: String,
    present: bool,
    /// The instance id of the hub it is or was last on, and the port there.
    hub: String,
    port: u32,
    /// When it was last connected (FILETIME), 0 = not recorded.
    arrived: u64,
}

/// The hub port in a USB device's LocationInformation, "Port_#0001.Hub_#0005", which the hub driver
/// writes in every language. The hub's number changes from start to start, so only the port counts.
fn usb_port(location: &str) -> Option<u32> {
    location.trim().strip_prefix("Port_#")?.split('.').next()?.parse().ok()
}

/// DEVPKEY_Device_LastKnownParent, which the SDK's headers leave out: what a device that isn't connected
/// was last attached to, for a USB device its hub.
const LAST_KNOWN_PARENT: windows::Win32::Foundation::DEVPROPKEY =
    windows::Win32::Foundation::DEVPROPKEY { fmtid: windows::core::GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29), pid: 10 };

/// The USB devices Windows remembers, without their interfaces, root hubs and the records of failed
/// ones (VID_0000). Only Windows' own records are read (CfgMgr32, no admin rights): no device is opened,
/// reset or restarted. Empty when Windows doesn't give the list.
fn usb_records() -> Vec<UsbRecord> {
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::Win32::Devices::Properties::DEVPKEY_Device_LastArrivalDate;
    let usb = HSTRING::from("USB");
    let mut len = 0u32;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, &usb, CM_GETIDLIST_FILTER_ENUMERATOR) } != CR_SUCCESS {
        return vec![];
    }
    let mut buf = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(&usb, &mut buf, CM_GETIDLIST_FILTER_ENUMERATOR) } != CR_SUCCESS {
        return vec![];
    }
    buf.split(|c| *c == 0)
        .map(String::from_utf16_lossy)
        .filter_map(|id| {
            let model = id.split('\\').nth(1)?.to_ascii_uppercase();
            if !model.starts_with("VID_") || model.starts_with("VID_0000") || model.contains("&MI_") {
                return None;
            }
            // a device that isn't connected is only found as a "phantom"
            let mut n = 0u32;
            if unsafe { CM_Locate_DevNodeW(&mut n, &HSTRING::from(&id), CM_LOCATE_DEVNODE_PHANTOM) } != CR_SUCCESS {
                return None;
            }
            Some(UsbRecord {
                model,
                name: node_name(n),
                present: devnode(&id).is_some(),
                hub: node_string(n, &LAST_KNOWN_PARENT),
                port: usb_port(&node_text(n, CM_DRP_LOCATION_INFORMATION)).unwrap_or(0),
                arrived: node_time(n, &DEVPKEY_Device_LastArrivalDate).unwrap_or(0),
            })
        })
        .collect()
}

/// The device that possibly hangs on a port whose device doesn't say who it is: the last one Windows
/// recorded there, if it isn't connected now. The records only show who was there last, not who is there
/// now, so the text says 可能. On the 7800X3D (2026-12-25) it was right: a ROG OMNI RECEIVER, which
/// worked at once on the next port. None when the same model is connected somewhere: then it was
/// probably moved (a device without a serial number leaves a record on every port it was on), and
/// what came to this port after it left no record.
fn last_on_port<'a>(records: &'a [UsbRecord], hub: &str, port: u32) -> Option<&'a UsbRecord> {
    let last = records.iter().filter(|r| !r.present && r.arrived > 0 && r.port == port && r.hub.eq_ignore_ascii_case(hub)).max_by_key(|r| r.arrived)?;
    (!last.name.is_empty() && !records.iter().any(|r| r.present && r.model == last.model)).then_some(last)
}

/// The hub port a present USB device (or one of its interfaces, or a HID collection under it) is
/// plugged into, read through CfgMgr32 (no admin rights). None for anything that isn't on a USB hub.
pub fn usb_place(instance: &str) -> Option<UsbPlace> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Child, CM_Get_Parent, CM_Get_Sibling, CM_DRP_ADDRESS, CR_SUCCESS};
    let up = instance.to_ascii_uppercase();
    if !up.starts_with(r"USB\") && !up.starts_with(r"HID\") {
        return None;
    }
    let parent = |n: u32| {
        let mut p = 0u32;
        (unsafe { CM_Get_Parent(&mut p, n, 0) } == CR_SUCCESS).then_some(p)
    };
    // climb from the interface or HID collection to the device that sits on the hub
    let mut node = devnode(instance)?;
    let hub = loop {
        let p = parent(node)?;
        if usb_hub(p) {
            break p;
        }
        if !node_id(p).to_ascii_uppercase().starts_with(r"USB\") {
            return None;
        }
        node = p;
    };
    let port = node_u32(node, CM_DRP_ADDRESS)?;
    let root = node_id(hub).to_ascii_uppercase().starts_with(r"USB\ROOT_HUB");
    // a controller's bus name is only its PCI class ("Universal Serial Bus (USB) Controller")
    let hub_name = if root { parent(hub).map(win_name).unwrap_or_default() } else { node_name(hub) };
    let mut neighbours = vec![];
    let mut kid = 0u32;
    let mut ok = unsafe { CM_Get_Child(&mut kid, hub, 0) } == CR_SUCCESS;
    while ok && neighbours.len() < 32 {
        if kid != node {
            if let Some(p) = node_u32(kid, CM_DRP_ADDRESS) {
                neighbours.push((p, node_name(kid)));
            }
        }
        let cur = kid;
        ok = unsafe { CM_Get_Sibling(&mut kid, cur, 0) } == CR_SUCCESS;
    }
    neighbours.sort();
    let since = first_install(node)
        .filter(|ft| {
            let now = (chrono::Utc::now().timestamp() + 11_644_473_600) as u64 * 10_000_000;
            now.saturating_sub(*ft) > 24 * 3600 * 10_000_000
        })
        .map(filetime_date)
        .unwrap_or_default();
    Some(UsbPlace { port, root, hub: hub_name, hub_id: node_id(hub), neighbours, since, last: None })
}

/// The ready text for the problem table and the report.
fn usb_place_text(p: &UsbPlace) -> String {
    let mut s = if p.root {
        tr!("插在电脑自己的 USB 控制器（{hub}）的 {port} 号口上，也就是主板或机箱上的某个 USB 口。", hub = p.hub, port = p.port)
    } else {
        tr!("插在一个 USB 集线器（{hub}）的 {port} 号口上。", hub = p.hub, port = p.port)
    };
    let list = p.neighbours.iter().map(|(n, name)| tr!("{port} 号口 {name}", port = n, name)).collect::<Vec<_>>().join(&tr!("、"));
    s += &match (p.root, list.is_empty()) {
        (true, true) => String::new(),
        (true, false) => tr!("同一个控制器上还有：{list}。", list),
        (false, true) => tr!("这个集线器上没有别的设备。"),
        (false, false) => tr!("同一个集线器上还有：{list}。显示器、键盘、耳机架、鼠标垫这类带 USB 口的设备里常装着这样的集线器，直通线也算：去看这些设备上插着什么。", list),
    };
    if !p.since.is_empty() {
        s += &tr!("Windows 从 {date} 起就在这个口上记录到过同样的问题，不是新出现的。", date = p.since);
    }
    if let Some((name, date)) = &p.last {
        s += &tr!("Windows 的记录里，上一个连在这个口上的设备是 {name}（最近一次连上是 {date}），它现在没有连着。没有应答的可能是它，但不一定，可以先从它查起。", name, date);
    }
    s
}

pub(crate) fn devnode(instance: &str) -> Option<u32> {
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS};
    let mut n = 0u32;
    (unsafe { CM_Locate_DevNodeW(&mut n, &HSTRING::from(instance), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(n)
}

/// Whether a device is in the PC now, asked of the device tree (`known_devices` reads a property, which is
/// false when it can't be read). Only Windows' plain "no such device" counts as no.
pub(crate) fn is_there(instance: &str) -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_NO_SUCH_DEVNODE};
    let mut n = 0u32;
    unsafe { CM_Locate_DevNodeW(&mut n, &windows::core::HSTRING::from(instance), CM_LOCATE_DEVNODE_NORMAL) != CR_NO_SUCH_DEVNODE }
}

/// Whether Windows has a record of a device, connected or not. Only a plain no counts as one: the record's
/// registry key isn't there, or the device tree knows no such device.
pub(crate) fn has_record(instance: &str) -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_NO_SUCH_DEVNODE};
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\{instance}"));
    if key.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return false;
    }
    let mut n = 0u32;
    unsafe { CM_Locate_DevNodeW(&mut n, &windows::core::HSTRING::from(instance), CM_LOCATE_DEVNODE_PHANTOM) != CR_NO_SUCH_DEVNODE }
}

fn node_id(n: u32) -> String {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Device_IDW, CR_SUCCESS};
    let mut buf = [0u16; 400];
    if unsafe { CM_Get_Device_IDW(n, &mut buf, 0) } != CR_SUCCESS {
        return String::new();
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn node_u32(n: u32, prop: u32) -> Option<u32> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_Registry_PropertyW, CR_SUCCESS};
    let mut v = 0u32;
    let mut len = 4u32;
    (unsafe { CM_Get_DevNode_Registry_PropertyW(n, prop, None, Some(&mut v as *mut u32 as *mut _), &mut len, 0) } == CR_SUCCESS && len == 4).then_some(v)
}

pub(crate) fn node_text(n: u32, prop: u32) -> String {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_Registry_PropertyW, CR_SUCCESS};
    let mut buf = [0u16; 256];
    let mut len = (buf.len() * 2) as u32;
    if unsafe { CM_Get_DevNode_Registry_PropertyW(n, prop, None, Some(buf.as_mut_ptr() as *mut _), &mut len, 0) } != CR_SUCCESS {
        return String::new();
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// A hub: a root hub, or a device on Windows' hub driver (USBHUB3, the USB 2 stack's usbhub).
fn usb_hub(n: u32) -> bool {
    use windows::Win32::Devices::DeviceAndDriverInstallation::CM_DRP_SERVICE;
    let svc = node_text(n, CM_DRP_SERVICE);
    node_id(n).to_ascii_uppercase().starts_with(r"USB\ROOT_HUB") || svc.eq_ignore_ascii_case("USBHUB3") || svc.eq_ignore_ascii_case("usbhub")
}

/// What the device calls itself on the bus ("ROG BALTEUS Qi"), else Windows' name ("USB Input Device").
fn node_name(n: u32) -> String {
    use windows::Win32::Devices::Properties::DEVPKEY_Device_BusReportedDeviceDesc;
    let s = node_string(n, &DEVPKEY_Device_BusReportedDeviceDesc);
    if s.is_empty() { win_name(n) } else { s }
}

/// A device property that is a text, "" when there is none.
fn node_string(n: u32, key: &windows::Win32::Foundation::DEVPROPKEY) -> String {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CR_SUCCESS};
    use windows::Win32::Devices::Properties::{DEVPROPTYPE, DEVPROP_TYPE_STRING};
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(n, key, &mut ty, Some(buf.as_mut_ptr() as *mut u8), &mut size, 0) };
    if r != CR_SUCCESS || ty != DEVPROP_TYPE_STRING {
        return String::new();
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Windows' name for a device: its friendly name, else the driver's description.
fn win_name(n: u32) -> String {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_DRP_DEVICEDESC, CM_DRP_FRIENDLYNAME};
    [CM_DRP_FRIENDLYNAME, CM_DRP_DEVICEDESC].into_iter().map(|p| node_text(n, p)).find(|s| !s.is_empty()).unwrap_or_default()
}

/// DEVPKEY_Device_FirstInstallDate as a FILETIME.
fn first_install(n: u32) -> Option<u64> {
    node_time(n, &windows::Win32::Devices::Properties::DEVPKEY_Device_FirstInstallDate)
}

/// A device property that is a FILETIME.
pub(crate) fn node_time(n: u32, key: &windows::Win32::Foundation::DEVPROPKEY) -> Option<u64> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CR_SUCCESS};
    use windows::Win32::Devices::Properties::{DEVPROPTYPE, DEVPROP_TYPE_FILETIME};
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 8];
    let mut size = 8u32;
    (unsafe { CM_Get_DevNode_PropertyW(n, key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) } == CR_SUCCESS
        && ty == DEVPROP_TYPE_FILETIME
        && size == 8)
        .then(|| u64::from_le_bytes(buf))
}

pub fn winget_version() -> Option<String> {
    let exe = crate::winget_exe::program().ok()?;
    let o = crate::apps::winget_retry(|| util::run(&exe.to_string_lossy(), &["--version"], Duration::from_secs(30))).ok()?;
    let v = o.stdout.trim().to_string();
    if o.ok() && !v.is_empty() { Some(v) } else { None }
}

fn installed_memory() -> Option<u64> {
    let mut kb = 0u64;
    unsafe { windows::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory(&mut kb) }.ok()?;
    (kb > 0).then_some(kb * 1024)
}

pub fn system_info() -> Result<SystemInfo, String> {
    let w = wmi()?;
    let first = |q: &str| wmi_rows(&w, q).into_iter().next().unwrap_or_default();
    let cs = first("SELECT Manufacturer, Model, TotalPhysicalMemory FROM Win32_ComputerSystem");
    let os = first("SELECT Caption, Version, BuildNumber FROM Win32_OperatingSystem");
    let cpu = first("SELECT Name FROM Win32_Processor");
    let bb = first("SELECT Manufacturer, Product FROM Win32_BaseBoard");
    let bios = first("SELECT Manufacturer, SMBIOSBIOSVersion FROM Win32_BIOS");
    let g = |r: &Row, k: &str| var_str(r.get(k));
    // the memory in the slots (32 GB); TotalPhysicalMemory is what Windows gets of it (31.75 GB)
    let memory = match installed_memory() {
        Some(b) if b % (1 << 30) == 0 => format!("{} GB", b >> 30),
        Some(b) => fmt_size(b),
        None => fmt_size(g(&cs, "TotalPhysicalMemory").parse().unwrap_or(0)),
    };
    let problems = problem_devices(&w);
    Ok(SystemInfo {
        computer: util::env("COMPUTERNAME"),
        model: format!("{} {}", g(&cs, "Manufacturer"), g(&cs, "Model")).trim().to_string(),
        os: g(&os, "Caption"),
        os_build: g(&os, "BuildNumber"),
        cpu: g(&cpu, "Name"),
        memory,
        board: format!("{} {}", g(&bb, "Manufacturer"), g(&bb, "Product")).trim().to_string(),
        bios: format!("{} {}", g(&bios, "Manufacturer"), g(&bios, "SMBIOSBIOSVersion")).trim().to_string(),
        gpus: real_cards(gpus_numbered(&w)),
        problems_unread: problems.is_err(),
        problem_devices: problems.unwrap_or_default(),
        is_admin: util::is_admin(),
        winget: winget_version(),
        reboot_pending: reboot_pending(),
        arch: std::env::consts::ARCH.to_string(),
    })
}

pub fn os_build() -> String {
    wmi()
        .ok()
        .and_then(|w| wmi_rows(&w, "SELECT BuildNumber FROM Win32_OperatingSystem").into_iter().next())
        .map(|r| var_str(r.get("BuildNumber")))
        .unwrap_or_else(|| "22631".into())
}

// ------------------------------------------------------------------ restart detection

/// When Windows started (Unix seconds) and how long ago that was (seconds). Not WMI's
/// LastBootUpTime: that is local time, so a time-zone or daylight-saving change looked like a
/// restart, and so did one failed query.
fn boot_now() -> (i64, i64) {
    let up = (unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000) as i64;
    (chrono::Utc::now().timestamp() - up, up)
}

/// Whether a mark's first line ("boot=<Unix seconds> up=<seconds>", as `boot_now` gave them) is from
/// this run of Windows. The clock may have been corrected a little meanwhile. None for another form.
fn marked_since_boot(line: &str, now: (i64, i64)) -> Option<bool> {
    let field = |k: &str| line.split_whitespace().find_map(|w| w.strip_prefix(k)?.parse::<i64>().ok());
    let (boot, up) = (field("boot=")?, field("up=")?);
    Some((now.0 - boot).abs() <= 120 && now.1 >= up)
}

fn flag_file() -> std::path::PathBuf {
    data_dir().join("reboot_required.txt")
}

/// Remember that something we installed needs a restart (cleared automatically after the next boot).
pub fn mark_reboot_needed(reason: &str) {
    let _ = crate::util::write_atomic(&flag_file(), format!("boot={} up={}\n{}", boot_now().0, boot_now().1, reason));
    log(&tr!("需要重启：{reason}", reason));
}

/// Windows' own servicing markers: Windows Update or CBS staged something that needs a restart.
pub fn update_reboot_pending() -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let keys = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    ];
    keys.iter().any(|k| hklm.open_subkey(k).is_ok())
}

pub fn reboot_pending() -> bool {
    if update_reboot_pending() || !devices_waiting_for_restart().is_empty() {
        return true;
    }
    if let Ok(txt) = fs::read_to_string(flag_file()) {
        // a mark of 0.8.27 or older holds WMI's start time: the file's own time tells as much
        let written = || fs::metadata(flag_file()).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
        if marked_since_boot(txt.lines().next().unwrap_or(""), boot_now()).unwrap_or_else(|| written().is_none_or(|t| t >= boot_now().0)) {
            return true;
        }
        let _ = fs::remove_file(flag_file()); // we have rebooted since then
    }
    false
}

/// A driver that only takes effect after a restart leaves DN_NEED_RESTART on its device ("restart
/// required" in Device Manager), whichever tool installed it (our Update Catalog install, Intel DSA,
/// pnputil). Windows Update's markers above don't cover that, and our own flag file lives in this
/// user's data folder: two Intel drivers on the AERO 15 waited for a restart that a RigWise with
/// another data folder didn't know about (2026-12-16). Present devices with DN_NEED_RESTART or problem
/// code 14 (as `device_waits_for_restart`), as (instance id, name). An installer's result names the
/// ones it left waiting: AMD's chipset MSI schedules no restart and exits 0, yet the PSP and I²C drivers
/// it put on (5.53.0.0, 1.2.0.134) waited for one (Ryzen 9 9950X / X870E APEX, 2026-12-19).
pub fn devices_waiting_for_restart() -> Vec<(String, String)> {
    use windows::core::PCWSTR;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_DEVNODE_STATUS_FLAGS, CM_DRP_DEVICEDESC, CM_DRP_FRIENDLYNAME, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_Registry_PropertyW,
        CM_Get_DevNode_Status, CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_PROB,
        CR_SUCCESS, DN_NEED_RESTART,
    };
    let mut len = 0u32;
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR::null(), CM_GETIDLIST_FILTER_PRESENT) } != CR_SUCCESS || len == 0 {
        return vec![];
    }
    let mut ids = vec![0u16; len as usize];
    if unsafe { CM_Get_Device_ID_ListW(PCWSTR::null(), &mut ids, CM_GETIDLIST_FILTER_PRESENT) } != CR_SUCCESS {
        return vec![];
    }
    let name_of = |node: u32| -> String {
        for prop in [CM_DRP_FRIENDLYNAME, CM_DRP_DEVICEDESC] {
            let mut buf = [0u16; 256];
            let mut len = (buf.len() * 2) as u32;
            if unsafe { CM_Get_DevNode_Registry_PropertyW(node, prop, None, Some(buf.as_mut_ptr() as *mut _), &mut len, 0) } == CR_SUCCESS {
                let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
        String::new()
    };
    ids.split(|&c| c == 0)
        .filter(|id| !id.is_empty())
        .filter_map(|id| {
            let id0: Vec<u16> = id.iter().copied().chain([0]).collect();
            let mut node = 0u32;
            if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id0.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
                return None;
            }
            let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
            let ok = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } == CR_SUCCESS;
            let id = String::from_utf16_lossy(id);
            (ok && (status.0 & DN_NEED_RESTART.0 != 0 || problem.0 == 14)).then(|| {
                let name = name_of(node);
                (id.clone(), if name.is_empty() { id } else { name })
            })
        })
        .collect()
}

/// This one device waits for a restart: DN_NEED_RESTART, or problem code 14 (CM_PROB_NEED_RESTART,
/// "Windows needs to restart before this device works"). How an installer that ended without the
/// device on the new driver tells "restart first" from "it didn't take".
pub fn device_waits_for_restart(instance: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_DEVNODE_STATUS_FLAGS, CM_Get_DevNode_Status, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_PROB, CR_SUCCESS, DN_NEED_RESTART,
    };
    let mut node = 0u32;
    if unsafe { CM_Locate_DevNodeW(&mut node, &HSTRING::from(instance), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return false;
    }
    let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
    let ok = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) } == CR_SUCCESS;
    ok && (status.0 & DN_NEED_RESTART.0 != 0 || problem.0 == 14)
}

/// Asked before anything that restarts the PC: a development build never does unless
/// RIGWISE_ALLOW_RESTART=1 is set. Two test PCs restarted in the middle of other work because a script
/// that only wanted to look at the page called the offline scan's command (2026-12-23).
pub fn may_restart() -> Result<(), String> {
    restart_rule(cfg!(debug_assertions), std::env::var("RIGWISE_ALLOW_RESTART").is_ok_and(|v| v == "1"))
}

fn restart_rule(development: bool, allowed: bool) -> Result<(), String> {
    if development && !allowed {
        return Err("Development build: this would restart the PC, so nothing was done.".into());
    }
    Ok(())
}

pub fn reboot_now() -> Result<(), String> {
    may_restart()?;
    log(&tr!("用户选择立即重启"));
    // The window has counted down already (main.ts `rebootNow`), where the user could call it off.
    // A delay here would bring up Windows' own notice, which covers the middle of the screen and
    // has only "Close": on the 9800X3D (2026-12-20) the owner clicked 重启 while Armoury Crate
    // updated itself and couldn't take it back.
    let comment = tr!("机灵：为了完成更新，用户选择重启电脑。");
    restart(&comment, 0).map_err(|e| tr!("重启命令失败：{out}{err}", out = e.message(), err = String::new()))
}

/// Restart without forcing programs closed (`secs` 0: at once, without Windows' notice). Not
/// `shutdown /r /t …`: any delay there implies /f, which closes programs with unsaved work without
/// asking; here Windows lets them ask to save, and a program that holds the restart up is shown to
/// the user.
fn restart(comment: &str, secs: u32) -> windows::core::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Shutdown::{
        InitiateSystemShutdownExW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_APPLICATION, SHTDN_REASON_MINOR_INSTALLATION,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        // every user holds the shutdown privilege, but it starts disabled
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let mut luid = LUID::default();
        let enabled = LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid).and_then(|_| {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None)
        });
        let _ = CloseHandle(token);
        enabled?;
        let reason = SHTDN_REASON_MAJOR_APPLICATION | SHTDN_REASON_MINOR_INSTALLATION | SHTDN_REASON_FLAG_PLANNED;
        InitiateSystemShutdownExW(None, &HSTRING::from(comment), secs, false, true, reason)
    }
}

/// Installers running now, by name, for the restart question. A restart cuts them off, and one
/// that runs in the background holds nothing up, so Windows simply ends it at the restart: on
/// the 9800X3D (2026-12-20) Armoury Crate's own update (AsusUpdater.exe, then ACSetup.exe and
/// component setups) stopped at 45 % when RigWise restarted the PC; ASUS's updater ran it again
/// after the restart. An MSI install or removal shows as Windows Installer's `Global\_MSIExecute`
/// mutex, which its service holds while it runs an installation script.
pub fn installers_running() -> Vec<String> {
    let mut out = installer_names(crate::procs::list().into_iter().map(|(_, n)| n));
    if msi_busy() {
        out.insert(0, tr!("Windows Installer（正在安装或卸载软件）"));
    }
    out
}

fn msi_busy() -> bool {
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Global\\_MSIExecute")) } {
        Ok(h) => {
            let _ = unsafe { CloseHandle(h) };
            true
        }
        // it exists, but a normal-rights copy may not open it
        Err(e) => e.code() == E_ACCESSDENIED,
    }
}

/// The exes among `exes` that look like installers: "setup", "install", "uninst" or "updater" in
/// the name, or Inno Setup's unins000. Windows' own servicing (TrustedInstaller, TiWorker, which
/// Windows carries across a restart itself), msiexec (its service runs whether it installs or not;
/// the mutex above says that), InstallAgent and RigWise itself are left out. Each name once.
fn installer_names(exes: impl IntoIterator<Item = String>) -> Vec<String> {
    const NOT: &[&str] = &["trustedinstaller", "tiworker", "msiexec", "installagent", "installagentuserbroker", "rigwise"];
    let mut out: Vec<String> = Vec::new();
    for exe in exes {
        let low = exe.to_lowercase();
        let base = low.strip_suffix(".exe").unwrap_or(&low);
        let inno = base.strip_prefix("unins").is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()));
        let named = ["setup", "install", "uninst", "updater"].iter().any(|w| base.contains(w));
        if (named || inno) && !NOT.contains(&base) && !out.iter().any(|o| o.eq_ignore_ascii_case(&exe)) {
            out.push(exe);
        }
    }
    out
}

// ------------------------------------------------------------------ restore points

#[derive(Serialize, Clone, Debug)]
pub struct RestorePointResult {
    pub ok: bool,
    pub message: String,
}

/// The user pressed 不等了 while a restore point was being made.
static STOP_WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Give up on the restore point that is being made now: the caller then asks whether to go on without it.
pub fn stop_restore_point() {
    STOP_WAITING.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// How long Windows' own installs are waited for before a restore point is made.
const WINDOWS_BUSY: Duration = Duration::from_secs(15 * 60);
/// How long Windows gets for a restore point. It takes 9 to 13 s on the 13900KS and the X670E EXTREME
/// (2026-12-25). On the COLORFUL X870E one begun while Windows Update was putting a driver on hadn't come
/// back after 7 minutes, though that install had ended within the first (the same day): one that hangs
/// doesn't get well by itself, and the window said nothing but "creating" all the while.
const RESTORE_POINT: Duration = Duration::from_secs(4 * 60);

#[derive(Debug, PartialEq)]
enum Wait {
    Free,
    Stopped,
    TooLong,
}

/// Wait while `busy`, asked every `step`; `tell` hears each full minute (0 at once).
fn wait_while(busy: &dyn Fn() -> bool, stop: &dyn Fn() -> bool, limit: Duration, step: Duration, tell: &mut dyn FnMut(u64)) -> Wait {
    let (start, mut told) = (std::time::Instant::now(), None);
    while busy() {
        let ran = start.elapsed();
        if ran > limit {
            return Wait::TooLong;
        }
        let minute = ran.as_secs() / 60;
        if told != Some(minute) {
            told = Some(minute);
            tell(minute);
        }
        let next = std::time::Instant::now() + step;
        while std::time::Instant::now() < next {
            if stop() {
                return Wait::Stopped;
            }
            std::thread::sleep(Duration::from_millis(100).min(step));
        }
    }
    Wait::Free
}

/// Windows makes one restore point a day at most; while this lives it makes another one
/// (`SystemRestorePointCreationFrequency` = 0, documented by Microsoft). Dropped, the value is as it was,
/// also when the script that asks for the point had to be ended: its own `finally` didn't run then, and
/// the value stayed at 0 (COLORFUL X870E, 2026-12-25).
struct OnePerDayOff {
    key: winreg::RegKey,
    old: Option<winreg::RegValue<'static>>,
}

const FREQUENCY: &str = "SystemRestorePointCreationFrequency";

impl OnePerDayOff {
    fn new(root: winreg::HKEY, path: &str) -> std::io::Result<Self> {
        use winreg::enums::{KEY_QUERY_VALUE, KEY_SET_VALUE};
        let key = winreg::RegKey::predef(root).open_subkey_with_flags(path, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        let old = match key.get_raw_value(FREQUENCY) {
            Ok(v) => Some(v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        key.set_value(FREQUENCY, &0u32)?;
        Ok(OnePerDayOff { key, old })
    }
}

impl Drop for OnePerDayOff {
    fn drop(&mut self) {
        let r = match &self.old {
            Some(v) => self.key.set_raw_value(FREQUENCY, v),
            None => self.key.delete_value(FREQUENCY),
        };
        if let Err(e) = r {
            log(&format!("  {FREQUENCY} couldn't be put back: {e}"));
        }
    }
}

/// Create a System Restore point, after an update that Windows itself is installing right now. The caller
/// has said that it begins; `rep` hears when it takes long, and the window shows 不等了 meanwhile.
pub fn create_restore_point(desc: &str, rep: &crate::progress::Reporter) -> RestorePointResult {
    if !util::is_admin() {
        return RestorePointResult { ok: false, message: tr!("需要管理员权限才能创建还原点") };
    }
    STOP_WAITING.store(false, std::sync::atomic::Ordering::SeqCst);
    let stopped = || STOP_WAITING.load(std::sync::atomic::Ordering::SeqCst);
    let mut waited = false;
    let free = wait_while(&crate::wu::installing, &stopped, WINDOWS_BUSY, Duration::from_secs(2), &mut |n| {
        waited = true;
        if n == 0 {
            rep.send("restore", "restore", &tr!("Windows 正在安装更新，等它装完再创建还原点…"));
        } else {
            rep.progress("restore", "restore", &tr!("Windows 还在安装更新，已经等了 {n} 分钟。可以继续等，也可以点“不等了”", n), None);
        }
    });
    let r = match free {
        Wait::Stopped => RestorePointResult { ok: false, message: tr!("Windows 还在安装更新，你选了不等，所以没有创建还原点。最好等 Windows 装完再来") },
        Wait::TooLong => RestorePointResult { ok: false, message: tr!("等了 {n} 分钟，Windows 还在安装更新，所以没有创建还原点。最好等 Windows 装完再来", n = WINDOWS_BUSY.as_secs() / 60) },
        Wait::Free => {
            if waited {
                rep.send("restore", "restore", &tr!("正在创建系统还原点…"));
            }
            checkpoint(desc, rep, &stopped)
        }
    };
    log(&tr!("还原点「{desc}」：{message}", desc, message = r.message));
    r
}

fn checkpoint(desc: &str, rep: &crate::progress::Reporter, stopped: &dyn Fn() -> bool) -> RestorePointResult {
    let _daily = match OnePerDayOff::new(winreg::enums::HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore") {
        Ok(d) => d,
        Err(e) => return RestorePointResult { ok: false, message: tr!("创建还原点失败：{msg}", msg = e) },
    };
    let script = r#"
$ErrorActionPreference='Stop'
try { Checkpoint-Computer -Description $env:KU_ARG0 -RestorePointType MODIFY_SETTINGS; 'OK' } catch { 'ERR:' + $_.Exception.Message }
"#;
    let mut told = 0;
    let res = util::powershell_watched(script, &[desc], RESTORE_POINT, &mut |ran| {
        let n = ran.as_secs() / 60;
        if n > told {
            told = n;
            rep.progress("restore", "restore", &tr!("正在创建系统还原点，已经 {n} 分钟了，比平时慢。可以继续等，也可以点“不等了”", n), None);
        }
        stopped()
    });
    let o = match res {
        Ok(o) => o,
        Err(e) => return RestorePointResult { ok: false, message: e },
    };
    let out = o.stdout.trim().to_string();
    if out.ends_with("OK") {
        return RestorePointResult { ok: true, message: tr!("已创建系统还原点") };
    }
    let message = if o.timed_out && stopped() {
        tr!("你选了不等，还原点还没有创建好")
    } else if o.timed_out {
        tr!("等了 {n} 分钟，Windows 还没有创建好还原点。可以过几分钟再试一次", n = RESTORE_POINT.as_secs() / 60)
    } else {
        let msg = out.lines().find(|l| l.starts_with("ERR:")).unwrap_or(&out).trim_start_matches("ERR:").trim().to_string();
        // PowerShell's own message: English or the Windows display language
        if msg.contains("disabled") || msg.contains("禁用") || msg.contains("0x80042306") || msg.contains("service cannot be started") { // i18n-ignore
            tr!("这台电脑没有开启“系统还原”，所以无法创建还原点")
        } else if msg.is_empty() {
            // the reason was left empty in the question the user got (COLORFUL X870E, 2026-12-25)
            tr!("创建还原点失败，Windows 没有说明原因")
        } else {
            tr!("创建还原点失败：{msg}", msg)
        }
    };
    RestorePointResult { ok: false, message }
}

/// Turn System Restore on for the system drive (only when the user clicks the button).
pub fn enable_system_restore() -> Result<(), String> {
    let drive = format!("{}\\", util::system_drive());
    let o = util::powershell(
        "try { Enable-ComputerRestore -Drive $env:KU_ARG0 -ErrorAction Stop; 'OK' } catch { 'ERR:' + $_.Exception.Message }",
        &[&drive],
        Duration::from_secs(120),
    )?;
    log(&tr!("开启系统还原：{out}", out = o.stdout.trim()));
    if o.stdout.trim().ends_with("OK") { Ok(()) } else { Err(o.stdout.trim().trim_start_matches("ERR:").to_string()) }
}

#[cfg(test)]
mod tests {
    /// One card and two programs' virtual displays, as on a 5800X3D PC with MuMu and ToDesk (2026-12-28).
    #[test]
    fn virtual_displays_are_no_cards() {
        let g = |name: &str, pnp: &str| Gpu { name: name.into(), vendor: "other".into(), device_id: String::new(), pnp: pnp.into(), driver_version: String::new(), friendly_version: String::new(), driver_date: String::new() };
        let names = |l: Vec<Gpu>| l.into_iter().map(|g| g.name).collect::<Vec<_>>();
        let virt = [g("MuMu Virtual Display Adapter", r"ROOT\DISPLAY\0000"), g("Todesk Virtual Display Adapter", r"SWD\Sample\1")];
        let card = g("NVIDIA GeForce RTX 4070 Ti", r"PCI\VEN_10DE&DEV_2782&SUBSYS_1&REV_A1\4&1");
        assert_eq!(names(real_cards(vec![virt[0].clone(), virt[1].clone(), card])), ["NVIDIA GeForce RTX 4070 Ti"]);
        assert_eq!(names(real_cards(virt.to_vec())).len(), 2, "nothing else: they are shown");
        assert!(!virtual_card(r"ROOT\BasicDisplay\0000") && !virtual_card(r"USB\VID_17E9&PID_6000\1") && !virtual_card(r"ACPI\QCOM0C36\0"));
    }

    #[test]
    fn waits_for_windows_own_install() {
        use super::{wait_while, Wait};
        use std::cell::Cell;
        use std::time::Duration;
        let (step, long) = (Duration::from_millis(5), Duration::from_secs(20));
        let told = Cell::new(0);
        let run = |busy: &dyn Fn() -> bool, stop: &dyn Fn() -> bool, limit: Duration| {
            told.set(0);
            wait_while(busy, stop, limit, step, &mut |n| {
                assert_eq!(n, 0);
                told.set(told.get() + 1);
            })
        };
        // nothing installs: no wait and no word about one
        assert_eq!((run(&|| false, &|| false, long), told.get()), (Wait::Free, 0));
        let left = Cell::new(4);
        let ends = || {
            left.set(left.get() - 1);
            left.get() > 0
        };
        assert_eq!((run(&ends, &|| false, long), told.get()), (Wait::Free, 1));
        assert_eq!((run(&|| true, &|| true, long), told.get()), (Wait::Stopped, 1));
        assert_eq!(run(&|| true, &|| false, Duration::from_millis(40)), Wait::TooLong);
    }

    /// Makes a real restore point (elevated): the limit is as before afterwards, and it takes seconds.
    #[test]
    #[ignore]
    fn live_restore_point() {
        use super::{create_restore_point, FREQUENCY};
        let limit = || {
            winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
                .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore")
                .and_then(|k| k.get_value::<u32, _>(FREQUENCY))
                .ok()
        };
        let (before, t) = (limit(), std::time::Instant::now());
        let r = create_restore_point("RigWise test", &crate::progress::Reporter::silent("restore"));
        println!("{:?} in {:.1} s, limit {before:?} -> {:?}", r, t.elapsed().as_secs_f64(), limit());
        assert!(r.ok);
        assert_eq!(before, limit());
    }

    /// The daily limit on restore points comes back as it was, whichever way the making ended.
    #[test]
    fn the_daily_limit_comes_back() {
        use super::{OnePerDayOff, FREQUENCY};
        let (root, path) = (winreg::enums::HKEY_CURRENT_USER, format!(r"Software\RigWise-test-{}", std::process::id()));
        let (key, _) = winreg::RegKey::predef(root).create_subkey(&path).unwrap();
        let now = || key.get_value::<u32, _>(FREQUENCY).ok();
        {
            let _off = OnePerDayOff::new(root, &path).unwrap();
            assert_eq!(now(), Some(0));
        }
        assert_eq!(now(), None);
        key.set_value(FREQUENCY, &720u32).unwrap();
        drop(OnePerDayOff::new(root, &path).unwrap());
        assert_eq!(now(), Some(720));
        winreg::RegKey::predef(root).delete_subkey(&path).unwrap();
        assert!(OnePerDayOff::new(root, &path).is_err());
    }

    /// What the restart dialog would name, twice a second for 20 s (start an installer meanwhile):
    /// cargo test --lib live_installers_running -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_installers_running() {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 20 {
            println!("{:5} ms msi_busy={} {:?}", start.elapsed().as_millis(), msi_busy(), installers_running());
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    /// Looks at the rule and the sources only: a test that called the real thing would restart the PC on
    /// the day the rule breaks.
    #[test]
    fn development_builds_restart_no_pc() {
        assert!(restart_rule(true, false).is_err());
        assert!(restart_rule(true, true).is_ok() && restart_rule(false, false).is_ok());
        let asks_first = |source: &str, start: &str| source.split_once(start).is_some_and(|(_, body)| body.trim_start().trim_start_matches("system::").starts_with("may_restart()?;"));
        assert!(asks_first(include_str!("system.rs"), "pub fn reboot_now() -> Result<(), String> {"));
        assert!(asks_first(include_str!("defender.rs"), "pub fn offline_start(rep: &Reporter) -> Result<(), String> {"));
    }

    #[test]
    fn installers_by_name() {
        let names = |v: &[&str]| super::installer_names(v.iter().map(|s| s.to_string()));
        // what ran on the 9800X3D while Armoury Crate updated itself (2026-12-20)
        assert_eq!(
            names(&["ArmouryCrate.Service.exe", "AsusUpdater.exe", "ACSetup.exe", "AacAmbientSetup.exe", "AacAmbientSetup.exe", "msiexec.exe", "TrustedInstaller.exe"]),
            vec!["AsusUpdater.exe", "ACSetup.exe", "AacAmbientSetup.exe"]
        );
        assert_eq!(names(&["unins000.exe", "uninstall.exe", "Discord_Setup.exe", "InstallAgent.exe", "RigWise.exe", "unins.exe", "uninsx00.exe"]), vec!["unins000.exe", "uninstall.exe", "Discord_Setup.exe"]);
        assert!(names(&["explorer.exe", "MicrosoftEdgeUpdate.exe", "TiWorker.exe"]).is_empty());
    }

    /// Read-only: whether a device waits for a restart, and the whole verdict.
    #[test]
    #[ignore]
    fn live_device_restart() {
        println!("devices waiting for a restart: {:?} / reboot pending: {}", super::devices_waiting_for_restart(), super::reboot_pending());
    }

    /// The 9950X PC's failed port (2026-12-19): the headset stand's hub, the mousepad's pass-through.
    #[test]
    fn usb_place_names_port_and_neighbours() {
        let p = super::UsbPlace {
            port: 3,
            root: false,
            hub: "USB2.1 Hub".into(),
            neighbours: vec![(1, "GHS80".into()), (2, "ROG Throne Qi GUNDAM LTD".into()), (4, "ROG BALTEUS Qi".into())],
            since: "2026-03-28".into(),
            ..Default::default()
        };
        let s = super::usb_place_text(&p);
        assert!(s.starts_with("插在一个 USB 集线器（USB2.1 Hub）的 3 号口上。"), "{s}");
        assert!(s.contains("同一个集线器上还有：1 号口 GHS80、2 号口 ROG Throne Qi GUNDAM LTD、4 号口 ROG BALTEUS Qi。"), "{s}");
        assert!(s.contains("直通线也算"), "{s}");
        assert!(s.ends_with("Windows 从 2026-03-28 起就在这个口上记录到过同样的问题，不是新出现的。"), "{s}");
        let alone = super::UsbPlace { neighbours: vec![], since: String::new(), ..p.clone() };
        assert_eq!(super::usb_place_text(&alone), "插在一个 USB 集线器（USB2.1 Hub）的 3 号口上。这个集线器上没有别的设备。");
        let board = super::UsbPlace { root: true, hub: "AMD USB 3.10 eXtensible Host Controller".into(), port: 9, ..Default::default() };
        assert_eq!(super::usb_place_text(&board), "插在电脑自己的 USB 控制器（AMD USB 3.10 eXtensible Host Controller）的 9 号口上，也就是主板或机箱上的某个 USB 口。");
    }

    /// The 7800X3D's failed port (2026-12-25), with made-up records: the last device that worked there is
    /// named as a guess, one that was only moved to another port isn't.
    #[test]
    fn last_device_on_a_failed_port() {
        use super::{last_on_port, usb_port, UsbRecord};
        const HUB: &str = r"USB\ROOT_HUB30\5&b222599&0&0";
        let rec = |model: &str, name: &str, port: u32, arrived: u64| UsbRecord { model: model.into(), name: name.into(), present: false, hub: HUB.into(), port, arrived };
        let receiver = rec("VID_0B05&PID_1ACE", "ROG OMNI RECEIVER", 1, 300);
        let old = rec("VID_346D&PID_5678", "Disk 2.0", 1, 100);
        let elsewhere = UsbRecord { hub: r"USB\ROOT_HUB30\7&32fcecfc&0&0".into(), ..rec("VID_3434&PID_0522", "Keychron C2 Pro 8K", 1, 900) };
        let mut all = vec![old.clone(), receiver.clone(), elsewhere, rec("VID_0416&PID_C345", "Gaming Keyboard", 2, 800), rec("VID_1532&PID_02A7", "No date", 1, 0)];
        let name = |v: &[UsbRecord], hub: &str, port: u32| last_on_port(v, hub, port).map(|r| r.name.clone());
        // Windows doesn't always write a hub's id in the same case
        assert_eq!(name(&all, &HUB.to_uppercase(), 1).as_deref(), Some("ROG OMNI RECEIVER"));
        assert_eq!(name(&all, HUB, 2).as_deref(), Some("Gaming Keyboard"));
        assert_eq!(name(&all, HUB, 3), None);
        // connected on the next port now: it isn't what fails here, and nothing says what is
        all.push(UsbRecord { present: true, port: 2, ..receiver });
        assert_eq!(name(&all, HUB, 1), None);
        // a device that is connected on this very port is no candidate
        assert_eq!(name(&[UsbRecord { present: true, ..old }], HUB, 1), None);
        assert_eq!(usb_port("Port_#0001.Hub_#0005"), Some(1));
        assert_eq!(usb_port("Port_#0018.Hub_#0003"), Some(18));
        assert_eq!(usb_port("0000.0014.0000.002.000.000.000.000.000"), None);
        assert_eq!(usb_port(""), None);
        let p = super::UsbPlace { port: 1, root: true, hub: "AMD USB 3.10 eXtensible Host Controller".into(), since: "2026-11-30".into(), last: Some(("ROG OMNI RECEIVER".into(), "2026-12-24".into())), ..Default::default() };
        let s = super::usb_place_text(&p);
        assert!(s.contains("不是新出现的。Windows 的记录里，上一个连在这个口上的设备是 ROG OMNI RECEIVER（最近一次连上是 2026-12-24）"), "{s}");
        // who was there last isn't proof of who is there now
        assert!(s.ends_with("没有应答的可能是它，但不一定，可以先从它查起。"), "{s}");
    }

    /// Read-only: Windows has a record of every device it lists, connected or not, and of none that is made up.
    /// cargo test --lib live_device_records -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_device_records() {
        let (t, all) = (std::time::Instant::now(), known_devices());
        println!("{} devices listed in {} ms", all.len(), t.elapsed().as_millis());
        let t = std::time::Instant::now();
        let lost = all.iter().filter(|d| !has_record(&d.id)).count();
        println!("asked for each in {} ms, {} not connected", t.elapsed().as_millis(), all.iter().filter(|d| !d.present).count());
        assert!(all.len() > 50 && lost == 0, "{lost} listed devices have no record");
        assert!(!has_record(r"ROOT\RIGWISE_NO_SUCH_DEVICE\0000") && !has_record(r"USB\VID_0000&PID_0000\NOPE"));
    }

    /// Read-only: where each problem device and each present USB device sits.
    /// cargo test --lib live_usb_place -- --ignored --nocapture (RIGWISE_USB_INSTANCE=<id> for one more)
    #[test]
    #[ignore]
    fn live_usb_place() {
        let w = super::wmi().unwrap();
        for p in super::problem_devices(&w).unwrap() {
            println!("PROBLEM {} code {} | {}", p.name, p.code, p.usb_place);
        }
        let t = std::time::Instant::now();
        let mut ids: Vec<String> = super::wmi_rows(&w, "SELECT PNPDeviceID FROM Win32_PnPEntity WHERE PNPDeviceID LIKE 'USB\\\\VID%' OR PNPDeviceID LIKE 'HID\\\\VID%'")
            .iter()
            .map(|r| super::var_str(r.get("PNPDeviceID")))
            .collect();
        ids.extend(std::env::var("RIGWISE_USB_INSTANCE").ok());
        for id in &ids {
            println!("{id}\n   {:?}", super::usb_place(id));
        }
        println!("{} devices in {} ms", ids.len(), t.elapsed().as_millis());
        // what a failure on each port with a device that isn't connected now would name
        let t = std::time::Instant::now();
        let all = super::usb_records();
        println!("{} records in {} ms", all.len(), t.elapsed().as_millis());
        let mut ports: Vec<(&str, u32)> = all.iter().filter(|r| !r.present && r.port > 0).map(|r| (r.hub.as_str(), r.port)).collect();
        ports.sort();
        ports.dedup();
        for (hub, port) in ports {
            println!("{hub} port {port}: {:?}", super::last_on_port(&all, hub, port).map(|r| (&r.name, super::filetime_local_date(r.arrived))));
        }
    }

    /// The SetupAPI read gives what the WMI query gave, checked on this PC's display adapters
    /// (no NPU here): cargo test --lib live_class_devices -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_class_devices() {
        use windows::Win32::Devices::DeviceAndDriverInstallation::{GUID_DEVCLASS_DISKDRIVE, GUID_DEVCLASS_DISPLAY, GUID_DEVCLASS_MEDIA, GUID_DEVCLASS_NET, GUID_DEVCLASS_SYSTEM};
        let w = super::wmi().unwrap();
        for (class, wmi_class) in [(GUID_DEVCLASS_DISPLAY, "DISPLAY"), (GUID_DEVCLASS_NET, "NET"), (GUID_DEVCLASS_DISKDRIVE, "DISKDRIVE"), (GUID_DEVCLASS_MEDIA, "MEDIA"), (GUID_DEVCLASS_SYSTEM, "SYSTEM")] {
            let t = std::time::Instant::now();
            let mut ours = super::class_devices(&class);
            let ms = t.elapsed().as_millis();
            let t = std::time::Instant::now();
            let mut theirs: Vec<super::ClassDevice> = super::wmi_rows(&w, &format!("SELECT DeviceName, DriverProviderName, DriverVersion, DriverDate, DeviceID FROM Win32_PnPSignedDriver WHERE DeviceClass = '{wmi_class}'"))
                .iter()
                .map(|r| super::ClassDevice {
                    name: super::var_str(r.get("DeviceName")),
                    provider: super::var_str(r.get("DriverProviderName")),
                    version: super::var_str(r.get("DriverVersion")),
                    date: super::wmi_date(&super::var_str(r.get("DriverDate"))),
                    id: super::var_str(r.get("DeviceID")),
                })
                .collect();
            let wms = t.elapsed().as_millis();
            ours.sort_by(|a, b| a.id.cmp(&b.id));
            theirs.sort_by(|a, b| a.id.cmp(&b.id));
            let same = ours.iter().filter(|d| theirs.contains(d)).count();
            println!("{wmi_class}: SetupAPI {} devices {ms} ms, WMI {} devices {wms} ms, identical {same}", ours.len(), theirs.len());
            for d in ours.iter().filter(|d| !theirs.contains(d)) {
                println!("  ours only:   {d:?}");
                if let Some(x) = theirs.iter().find(|x| x.id == d.id) {
                    println!("  WMI has:     {x:?}");
                }
            }
            for x in theirs.iter().filter(|x| !ours.iter().any(|d| d.id == x.id)) {
                println!("  WMI only:    {x:?}");
            }
        }
        println!("NPUs: {:?}", super::npus());
        let old = super::wmi_rows(&w, "SELECT Name FROM Win32_PnPEntity WHERE Name LIKE 'Trusted Platform Module%'").first().map(|r| super::var_str(r.get("Name")));
        println!("TPM: {:?} (WMI {:?})", super::tpm_name(), old);
        assert_eq!(super::tpm_name(), old);
    }

    #[test]
    fn filetime_dates() {
        // 2025-03-14 00:00 UTC
        assert_eq!(super::filetime_date(133_863_840_000_000_000), "2025-03-14");
        assert_eq!(super::filetime_date(0), "1601-01-01");
    }
    #[test]
    fn usb_link_failures() {
        assert!(super::usb_link_failure(r"USB\DEVICE_DESCRIPTOR_FAILURE"));
        assert!(super::usb_link_failure(r"usb\set_address_failure"));
        assert!(!super::usb_link_failure(r"USB\VID_1532&PID_0099&REV_0200"));
        assert!(!super::usb_link_failure(""));
    }

    #[test]
    fn an_external_drives_control_interface_is_no_fault() {
        // as on the i5-14400 PC (2026-12-30): a WD drive that works, and this beside it without a driver
        let id = r"USBSTOR\OtherWD______SES_Device______2003";
        let p = problem_device("WD SES Device USB Device".into(), 28, id.into(), r"USBSTOR\OTHER&VEN_WD&PROD_SES_DEVICE&REV_2003\0&1");
        assert!(p.harmless && p.driver_may_help && p.meaning != problem_meaning(28), "{p:?}");
        // through UASP, and the other makers Western Digital's driver lists
        for x in [r"SCSI\EnclosureWD______SES_Device______2003", r"USBSTOR\OtherSanDisk_SES_Device______1.00", r"USBSTOR\OtherWD______My_Book_Device__1010"] {
            assert!(drive_extra(x), "{x}");
        }
        // with any other problem it is one like every device's; a disk, or something else without a driver, always
        assert!(!problem_device("x".into(), 10, id.into(), "X").harmless);
        for x in [r"USBSTOR\DiskWD______My_Passport_2626__2003", r"SCSI\DiskNVMe____SES_Device______1", r"PCI\VEN_1022&DEV_15E2", ""] {
            assert!(!problem_device("x".into(), 28, x.into(), "X").harmless, "{x}");
        }
    }

    #[test]
    fn an_ejected_stick_still_plugged_in_is_no_fault() {
        let q = faults_query();
        assert!(q.ends_with("WHERE ConfigManagerErrorCode <> 0 AND ConfigManagerErrorCode <> 22 AND ConfigManagerErrorCode <> 45 AND ConfigManagerErrorCode <> 47"), "{q}");
        // what Windows calls them
        use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_PROB_DISABLED, CM_PROB_HELD_FOR_EJECT, CM_PROB_PHANTOM};
        assert_eq!(NO_FAULT, [CM_PROB_DISABLED.0, CM_PROB_PHANTOM.0, CM_PROB_HELD_FOR_EJECT.0]);
        // no driver, a device that can't start and one that reports a fault stay in the list
        assert!([28, 10, 43].iter().all(|c| !NO_FAULT.contains(c)));
    }

    #[test]
    fn a_cards_light_controller_is_no_fault() {
        // as on the COLORFUL X870E with an ASRock Arc B580 (2027-01-01)
        let id = r"{5CDD8C40-2EC8-4363-9629-C43D92197B68}\ADR_0X0036";
        let p = problem_device("NF I2C Slave Device".into(), 28, id.into(), "X");
        assert!(p.harmless && !p.driver_may_help && p.meaning.contains("灯光控制器"), "{p:?}");
        // another problem, another address on that bus, another bus
        for (code, x) in [(10, id), (28, r"{5CDD8C40-2EC8-4363-9629-C43D92197B68}\ADR_0X0050"), (28, r"ACPI\ADR_0X0036"), (28, "")] {
            let p = problem_device("x".into(), code, x.into(), "X");
            assert!(!p.harmless && p.driver_may_help && p.meaning == problem_meaning(code), "{x} {p:?}");
        }
    }

    use super::*;

    #[test]
    fn identical_cards_listed_in_slot_order() {
        // this PC's Windows list: three RTX 5060 Ti (buses 14, 1, 2) and the iGPU (bus 124)
        let n = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let names = n(&["RTX", "RTX", "RTX", "iGPU"]);
        let bus = [Some(14), Some(1), Some(2), Some(124)];
        assert_eq!(twin_order(&names, &bus), [1, 2, 0, 3]);
        let numbered = crate::hw::number_twins(&names.iter().cloned().zip(bus).collect::<Vec<_>>());
        assert_eq!(numbered, n(&["RTX #3", "RTX #1", "RTX #2", "iGPU"]));
        // a card between two twins keeps its place after them; no bus goes last among its twins
        let names = n(&["A", "B", "A"]);
        assert_eq!(twin_order(&names, &[None, Some(3), Some(9)]), [2, 0, 1]);
    }
    #[test]
    fn a_restart_mark_holds_until_windows_starts_again() {
        let same = |now| marked_since_boot("boot=1000000 up=300", now);
        assert_eq!(same((1_000_000, 300)), Some(true));
        assert_eq!(same((1_000_045, 9000)), Some(true)); // the clock was corrected a little
        assert_eq!(same((1_000_400, 60)), Some(false)); // restarted
        assert_eq!(same((1_000_100, 200)), Some(false)); // restarted right after it was marked
        assert_eq!(marked_since_boot("20261223081500.500000+480", (1, 1)), None);
    }

    #[test]
    fn nvidia_versions() {
        assert_eq!(nvidia_friendly("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(nvidia_friendly("32.0.16.123").as_deref(), Some("601.23"));
        assert_eq!(nvidia_friendly("32.0.16.2147").as_deref(), Some("621.47"));
        assert_eq!(amd_friendly_text("AMD Software: Adrenalin Edition", "26.11.2"), "Adrenalin 26.11.2");
        assert_eq!(amd_friendly_text("AMD Software: PRO Edition", "25.Q3"), "AMD Software PRO 25.Q3");
        assert_eq!(amd_friendly_text("", ""), "");
        assert_eq!(nvidia_friendly("27.21.14.5671").as_deref(), Some("456.71"));
        assert_eq!(nvidia_friendly("32.0.16.12345"), None);
        assert_eq!(nvidia_friendly("1.2.3"), None);
        assert_eq!(nvidia_friendly("10.0.26100.9818"), None); // Microsoft's basic display driver
        assert_eq!(nvidia_friendly(""), None);
    }
}
