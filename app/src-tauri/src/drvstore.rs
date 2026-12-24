//! The third-party driver packages in Windows' Driver Store, and the ones that can go (the junk
//! page's old driver packages).
//!
//! Read with SetupAPI: 0.2 s, no admin rights. Until 0.8.28 a PowerShell script asked WMI and a DISM
//! session for them, 8–10 s at every elevated start and rescan (13900KS, 191 packages, 2026-12-22),
//! and left only the newest version of each driver: on that PC it had deleted every package a device
//! could roll back to (2026-12-18, 43 packages, 8 of them named in a device's roll-back record).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::catdrv::{oem_infs, reg_date, store_path, ver_cmp};
use crate::{system, util};

/// One package, as its INF describes itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Package {
    /// its name on this PC: "oem16.inf"
    pub inf: String,
    /// the maker's name for it: "atihdwt6.inf"
    pub original: String,
    pub provider: String,
    pub class: String,
    pub version: String,
    /// YYYY-MM-DD ("" when the INF gives none)
    pub date: String,
    pub folder: PathBuf,
    /// the hardware its INF is for, lower case; None = not read (`with_hardware`), and such a package
    /// is never one that can go
    ids: Option<HashSet<String>>,
    /// bytes, filled in by `old`
    pub size: u64,
}

/// An INF opened by Windows' own parser, which looks up "%Strings%" in the user's language.
struct Inf(*mut std::ffi::c_void);

impl Inf {
    fn open(path: &str) -> Option<Inf> {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::Devices::DeviceAndDriverInstallation::{INF_STYLE_WIN4, SetupOpenInfFileW};
        let h = unsafe { SetupOpenInfFileW(&HSTRING::from(path), PCWSTR::null(), INF_STYLE_WIN4, None) };
        (!h.is_null() && h as isize != -1).then_some(Inf(h))
    }

    /// A line of its [Version] section, "" when it has none.
    fn version(&self, key: &str) -> String {
        use windows::core::{HSTRING, w};
        use windows::Win32::Devices::DeviceAndDriverInstallation::SetupGetLineTextW;
        let mut buf = [0u16; 512];
        match unsafe { SetupGetLineTextW(None, Some(self.0), w!("Version"), &HSTRING::from(key), Some(&mut buf), None) } {
            Ok(()) => String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]).trim().trim_matches('"').to_string(),
            Err(_) => String::new(),
        }
    }

    /// The lines of a section as their fields, the key first (none when there is no such section);
    /// None when a field can't be read.
    fn lines(&self, section: &str) -> Option<Vec<Vec<String>>> {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::Devices::DeviceAndDriverInstallation::{INFCONTEXT, SetupFindFirstLineW, SetupFindNextLine, SetupGetFieldCount, SetupGetStringFieldW};
        let mut out = vec![];
        let mut at = INFCONTEXT::default();
        // MAX_INF_STRING_LENGTH: Windows itself takes no longer one
        let mut buf = [0u16; 4096];
        unsafe {
            if SetupFindFirstLineW(self.0, &HSTRING::from(section), PCWSTR::null(), &mut at).is_err() {
                return Some(out);
            }
            loop {
                let mut line = vec![];
                for i in 0..=SetupGetFieldCount(&at) {
                    let got = SetupGetStringFieldW(&at, i, Some(&mut buf), None);
                    if got.is_err() && i > 0 {
                        return None;
                    }
                    // a line may have no key
                    line.push(if got.is_ok() { String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]) } else { String::new() });
                }
                out.push(line);
                let here = at;
                if SetupFindNextLine(&here, &mut at).is_err() {
                    return Some(out);
                }
            }
        }
    }

    /// Every hardware ID the INF lists, for any Windows, lower case; for a model without one (some
    /// printers) its name. None when it lists nothing or can't be read.
    fn hardware(&self) -> Option<HashSet<String>> {
        let mut out = HashSet::new();
        for maker in self.lines("Manufacturer")? {
            // "%Intel% = Intel, NTamd64.10.0...19041": the models are in [Intel.NTamd64.10.0...19041];
            // without "= Intel" the key names the section
            let models = maker.get(1).or(maker.first())?;
            let sections = std::iter::once(models.clone()).chain(maker.iter().skip(2).map(|os| format!("{models}.{os}")));
            for section in sections {
                for line in self.lines(&section)? {
                    let ids: Vec<String> = line.iter().skip(2).filter(|x| !x.is_empty()).map(|x| x.to_lowercase()).collect();
                    if ids.is_empty() {
                        out.extend(line.first().filter(|x| !x.is_empty()).map(|x| x.to_lowercase()));
                    }
                    out.extend(ids);
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

impl Drop for Inf {
    fn drop(&mut self) {
        unsafe { windows::Win32::Devices::DeviceAndDriverInstallation::SetupCloseInfFile(self.0) }
    }
}

fn read(inf: &str) -> Option<Package> {
    let path = store_path(inf)?;
    let file = Inf::open(&path)?;
    // "10/05/2026,10.0.1.42"
    let ver = file.version("DriverVer");
    let (date, version) = ver.split_once(',').unwrap_or((ver.as_str(), ""));
    let path = Path::new(&path);
    Some(Package {
        inf: inf.to_string(),
        original: path.file_name()?.to_string_lossy().to_lowercase(),
        provider: file.version("Provider"),
        class: file.version("Class"),
        version: version.trim().to_string(),
        date: reg_date(date),
        folder: path.parent()?.to_path_buf(),
        ..Default::default()
    })
}

/// What packages that may be versions of one driver have in common: INF, maker and class.
fn name_of(p: &Package) -> [String; 3] {
    [p.original.to_lowercase(), p.provider.to_lowercase(), p.class.to_lowercase()]
}

/// Which of two versions of a driver is the newer one: by number, then by date.
fn age(a: &Package, b: &Package) -> Ordering {
    ver_cmp(&a.version, &b.version).then_with(|| a.date.cmp(&b.date))
}

/// The packages a newer one has replaced. What stays of each driver (INF, maker and class):
/// - whatever a device uses, whether it is plugged in or not, a printer or the network;
/// - the newest version;
/// - the version before that, so a new driver that turns out bad can be rolled back, also without a
///   network. Not of graphics drivers: up to 3 GB each, and their makers' installers bring everything.
///
/// A version is its number and then its date: AMD's amdappcompat.inf 1.0.0.3 is on the 7700X from
/// 2025-09-09 (in use) and from 2024-12-26, which is what it can roll back to (2026-12-23), and some
/// makers never change the number: Razer's are all 10.0.15063.0, with another .sys behind each date
/// (7950X3D, 2026-12-23). Only a package with the same number and date is a copy.
///
/// All of that for each hardware ID by itself, compared as written: a package goes only when that
/// holds for none of the IDs it lists. Makers split one driver by device into packages with the same
/// name, version and date: Intel's Bluetooth 24.90.0.3 is two ibtusb.inf on the AERO 15, one for
/// PID_0032 (its AX210), the other for PID_0033 and PID_0043 with other files (2026-12-23), and
/// neither replaces the other.
fn replaced(all: Vec<Package>, used: &HashSet<String>) -> Vec<Package> {
    let mut drivers: HashMap<[String; 3], Vec<Package>> = HashMap::new();
    for p in all {
        drivers.entry(name_of(&p)).or_default().push(p);
    }
    let mut out = vec![];
    for (_, mut of) in drivers {
        // newest first, and of several copies the one in use
        of.sort_by(|a, b| age(b, a).then_with(|| used.contains(&b.inf).cmp(&used.contains(&a.inf))).then_with(|| a.inf.cmp(&b.inf)));
        let gone_for = |i: usize, id: &String| {
            let p = &of[i];
            // the packages for this hardware in front of it, the newest first
            let mut before = of[..i].iter().filter(|q| q.ids.as_ref().is_some_and(|ids| ids.contains(id))).peekable();
            let Some(newest) = before.peek().copied() else { return false };
            let mut newer: Vec<&Package> = before.filter(|q| age(q, p) == Ordering::Greater).collect();
            newer.dedup_by(|a, b| age(a, b) == Ordering::Equal);
            let roll_back = newer.len() == 1 && !p.class.eq_ignore_ascii_case("Display");
            // dated after the "newest" one: which is newer isn't certain
            !roll_back && p.date <= newest.date
        };
        let gone: Vec<bool> = of
            .iter()
            .enumerate()
            .map(|(i, p)| !p.version.is_empty() && !p.date.is_empty() && !used.contains(&p.inf) && p.ids.as_ref().is_some_and(|ids| !ids.is_empty() && ids.iter().all(|id| gone_for(i, id))))
            .collect();
        out.extend(of.into_iter().zip(gone).filter(|(_, gone)| *gone).map(|(p, _)| p));
    }
    out.sort_by(|a, b| a.original.cmp(&b.original).then_with(|| ver_cmp(&b.version, &a.version)).then_with(|| a.inf.cmp(&b.inf)));
    out
}

/// Every third-party package in the store.
fn packages() -> Vec<Package> {
    oem_infs().iter().filter_map(|inf| read(inf)).collect()
}

/// The INFs devices use ("oem16.inf"), extension INFs too.
fn in_use() -> HashSet<String> {
    used_by(system::known_devices())
}

/// What `devices` use, and what each would go back to with Device Manager's “Roll Back Driver”
/// (`KnownDevice.previous`): a package a device registered for that is never offered, whatever its
/// version. On the 9700X workstation (2026-12-23) the MediaTek Bluetooth adapter runs oem105.inf and
/// registered oem92.inf, the same version 26.40.3.69 dated four days earlier, which the junk page
/// offered to delete; afterwards that device couldn't roll back.
///
/// Not for display devices: old graphics drivers aren't kept (`replaced`), and Windows registers one
/// after every update (the 7950X3D's Radeon graphics: oem251.inf, before oem20.inf, 2026-12-23).
fn used_by(devices: Vec<system::KnownDevice>) -> HashSet<String> {
    devices
        .into_iter()
        .flat_map(|d| {
            let roll_back = !d.previous.is_empty() && !d.class.eq_ignore_ascii_case("Display");
            d.infs.into_iter().chain(roll_back.then_some(d.previous))
        })
        .collect()
}

/// What Windows uses without a device for it, in lower case: the INFs of network components (a VPN's
/// or a capture program's protocol driver) and the store folders of printer drivers. On the 13900KS
/// (2026-12-24) that is SoftEther's oem49.inf and Microsoft's own printers.
fn used_without_device() -> HashSet<String> {
    use winreg::{RegKey, enums::HKEY_LOCAL_MACHINE};
    let open = |k: &RegKey, name: &str| k.open_subkey(name).ok();
    let below = |k: RegKey| util::sub_keys(&k).into_iter().filter_map(move |n| k.open_subkey(n).ok());
    let inf = |k: RegKey| k.get_value::<String, _>("InfPath").ok().map(|v| v.to_lowercase());
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let net = open(&hklm, r"SYSTEM\CurrentControlSet\Control\Network").into_iter().flat_map(below).flat_map(below).filter_map(inf);
    let printers = open(&hklm, r"SYSTEM\CurrentControlSet\Control\Print\Environments").into_iter().flat_map(below);
    // Drivers\Version-4\<driver>, InfPath "C:\…\FileRepository\prnms009.inf_amd64_8cdc889b3f73e3da\prnms009.inf"
    let printers = printers.filter_map(|k| open(&k, "Drivers")).flat_map(below).flat_map(below).filter_map(inf);
    net.chain(printers.filter_map(|p| Some(Path::new(&p).parent()?.file_name()?.to_string_lossy().into_owned()))).collect()
}

/// The packages among `all` that `names` (`used_without_device`) means.
fn named_in<'a>(all: &'a [Package], names: &'a HashSet<String>) -> impl Iterator<Item = String> + 'a {
    all.iter().filter(|p| names.contains(&p.inf.to_lowercase()) || p.folder.file_name().is_some_and(|f| names.contains(&f.to_string_lossy().to_lowercase()))).map(|p| p.inf.clone())
}

/// Looks up the hardware of each package that shares its name with another; the rest can't have been
/// replaced.
fn with_hardware(mut all: Vec<Package>) -> Vec<Package> {
    let mut count: HashMap<[String; 3], usize> = HashMap::new();
    for p in &all {
        *count.entry(name_of(p)).or_default() += 1;
    }
    for p in all.iter_mut().filter(|p| count[&name_of(p)] > 1) {
        p.ids = Inf::open(&p.folder.join(&p.original).to_string_lossy()).and_then(|f| f.hardware());
    }
    all
}

/// The packages that can go, with their sizes.
pub fn old() -> Result<Vec<Package>, String> {
    let mut used = in_use();
    if used.is_empty() {
        // no PC is without a device that has a driver: Windows didn't answer
        return Err(tr!("读取驱动仓库失败：{e}", e = tr!("Windows 没有给出设备列表")));
    }
    let all = with_hardware(packages());
    used.extend(named_in(&all, &used_without_device()));
    let mut v = replaced(all, &used);
    for p in &mut v {
        p.size = util::dir_size(&p.folder).0;
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(inf: &str, original: &str, class: &str, version: &str, date: &str) -> Package {
        Package { inf: inf.into(), original: original.into(), provider: "Maker".into(), class: class.into(), version: version.into(), date: date.into(), ids: ids(&["id"]), ..Default::default() }
    }

    fn ids(v: &[&str]) -> Option<HashSet<String>> {
        Some(v.iter().map(|x| x.to_string()).collect())
    }

    fn for_ids(mut p: Package, v: &[&str]) -> Package {
        p.ids = ids(v);
        p
    }

    fn name_count(all: &[Package], p: &Package) -> usize {
        all.iter().filter(|q| name_of(q) == name_of(p)).count()
    }

    fn names(v: &[Package]) -> Vec<&str> {
        v.iter().map(|p| p.inf.as_str()).collect()
    }

    /// The 9700X workstation's MediaTek Bluetooth adapter (2026-12-23): it runs oem105.inf and its
    /// roll-back record names oem92.inf, the same version dated four days earlier, so that one stays.
    #[test]
    fn a_registered_roll_back_stays() {
        let node = r"oem92.inf:f95ead86efa88202:MTKBT_A2_2.NTamd64:26.40.3.69:USB\VID_0489&PID_E13A&MI_00";
        let bt = system::KnownDevice {
            id: r"USB\VID_0489&PID_E13A&MI_00\B&26E6BFF2&0&0000".into(),
            class: "Bluetooth".into(),
            infs: vec!["oem105.inf".into()],
            previous: system::previous_driver_inf(node).unwrap_or_default(),
            ..Default::default()
        };
        let used = used_by(vec![bt.clone()]);
        assert!(used.contains("oem105.inf") && used.contains("oem92.inf"), "{used:?}");
        let all = vec![p("oem92.inf", "mtkbtfilter.inf", "Bluetooth", "26.40.3.69", "2026-08-24"), p("oem105.inf", "mtkbtfilter.inf", "Bluetooth", "26.40.3.69", "2026-08-28")];
        assert!(replaced(all, &used).is_empty());
        // no record (or one Windows couldn't give): only what the device runs counts
        let used = used_by(vec![system::KnownDevice { previous: String::new(), ..bt }]);
        assert_eq!(used, HashSet::from(["oem105.inf".to_string()]));
        for bad in ["", ":abc", "oem92", r"C:\Windows\INF\oem92.inf:x", ".inf:x"] {
            assert_eq!(system::previous_driver_inf(bad), None, "{bad}");
        }
        assert_eq!(system::previous_driver_inf("OEM7.INF:1:a:1.0:x").as_deref(), Some("oem7.inf"));
    }

    /// A printer that stays on its oldest driver, and a VPN's protocol driver: no device names either.
    #[test]
    fn printers_and_the_network_use_drivers_too() {
        let of = |inf: &str, version: &str, date: &str| Package { folder: format!(r"C:\Windows\System32\DriverStore\FileRepository\HPPrint.inf_amd64_{version}").into(), ..p(inf, "hpprint.inf", "Printer", version, date) };
        let all = [of("oem1.inf", "1.0.0.0", "2024-01-01"), of("oem2.inf", "2.0.0.0", "2025-01-01"), of("oem3.inf", "3.0.0.0", "2026-01-01")];
        assert_eq!(names(&replaced(all.to_vec(), &HashSet::new())), ["oem1.inf"]);
        for name in ["hpprint.inf_amd64_1.0.0.0", "oem1.inf"] {
            let used: HashSet<String> = named_in(&all, &HashSet::from([name.to_string()])).collect();
            assert_eq!(used, HashSet::from(["oem1.inf".to_string()]), "{name}");
            assert!(replaced(all.to_vec(), &used).is_empty());
        }
        // Windows' own TCP/IP is a network component on every PC, and every Windows has a printer
        let here = used_without_device();
        assert!(here.contains("nettcpip.inf") && here.iter().any(|n| n.contains(".inf_")), "{here:?}");
    }

    /// A graphics card's registered roll-back doesn't keep the old package (1 to 3 GB): the junk page
    /// says that old graphics drivers aren't kept.
    #[test]
    fn a_graphics_roll_back_keeps_nothing() {
        let gpu = system::KnownDevice { class: "Display".into(), infs: vec!["oem251.inf".into()], previous: "oem20.inf".into(), ..Default::default() };
        let used = used_by(vec![gpu.clone()]);
        assert_eq!(used, HashSet::from(["oem251.inf".to_string()]));
        let all = vec![p("oem20.inf", "u0420000.inf", "Display", "32.0.21030.1", "2026-08-17"), p("oem251.inf", "u0420000.inf", "Display", "32.0.21045.35002", "2026-12-10")];
        assert_eq!(names(&replaced(all.clone(), &used)), ["oem20.inf"]);
        // another card that still runs the old one keeps it
        let other = system::KnownDevice { infs: vec!["oem20.inf".into()], previous: String::new(), ..gpu.clone() };
        assert!(replaced(all, &used_by(vec![gpu, other])).is_empty());
    }

    /// The versions of the 13900KS's Bluetooth packages of 2026-12-18, taken here as copies for the
    /// same hardware (their IDs weren't noted before they were deleted): the one in use and the version
    /// before it stay, copies of the running version and older ones go.
    #[test]
    fn the_version_before_stays() {
        let all: Vec<Package> = [
            ("oem230.inf", "24.90.0.3"), ("oem224.inf", "24.90.0.3"), ("oem225.inf", "24.90.0.3"), ("oem196.inf", "24.80.0.2"),
            ("oem31.inf", "24.70.0.4"), ("oem110.inf", "24.40.10.8"), ("oem138.inf", "24.30.1.1"),
        ]
        .map(|(inf, v)| p(inf, "ibtusb.inf", "Bluetooth", v, "2026-10-01"))
        .into();
        let used = HashSet::from(["oem230.inf".to_string()]);
        assert_eq!(names(&replaced(all.clone(), &used)), ["oem224.inf", "oem225.inf", "oem31.inf", "oem110.inf", "oem138.inf"]);
        // the same again after they are gone: nothing more
        let left: Vec<Package> = all.iter().filter(|p| ["oem230.inf", "oem196.inf"].contains(&p.inf.as_str())).cloned().collect();
        assert!(replaced(left, &used).is_empty());
        // a device that isn't plugged in still uses its old one
        let used = HashSet::from(["oem230.inf".to_string(), "oem138.inf".to_string()]);
        assert!(!names(&replaced(all, &used)).contains(&"oem138.inf"));
    }

    /// The AERO 15's two ibtusb.inf (2026-12-23): one name, version and date, other hardware.
    #[test]
    fn a_package_for_other_hardware_is_no_old_version() {
        let bt = |inf, version, v: &[&str]| for_ids(p(inf, "ibtusb.inf", "Bluetooth", version, "2026-10-28"), v);
        let ax210 = [r"usb\vid_8087&pid_0032&rev_0000", r"usb\vid_8087&pid_0032&rev_0001"];
        let ax211 = [r"usb\vid_8087&pid_0033&rev_0000", r"usb\vid_8087&pid_0033&rev_0001", r"usb\vid_8087&pid_0043&rev_0000", r"usb\vid_8087&pid_0043&rev_0001"];
        let used = HashSet::from(["oem66.inf".to_string()]);
        assert!(replaced(vec![bt("oem66.inf", "24.90.0.3", &ax210), bt("oem69.inf", "24.90.0.3", &ax211)], &used).is_empty());
        // a real copy goes
        assert_eq!(names(&replaced(vec![bt("oem66.inf", "24.90.0.3", &ax210), bt("oem69.inf", "24.90.0.3", &ax210)], &used)), ["oem69.inf"]);
        // the other hardware's version in between isn't the one this device can roll back to
        let all = vec![bt("oem66.inf", "24.90.0.3", &ax210), bt("oem50.inf", "24.85.0.1", &ax211), bt("oem40.inf", "24.80.0.2", &ax210), bt("oem30.inf", "24.70.0.4", &ax210)];
        assert_eq!(names(&replaced(all, &used)), ["oem30.inf"]);
        // one ID the newer ones don't list, and it stays; IDs count as they are written
        let all = |old: &[&str]| vec![bt("oem66.inf", "3.0", &ax210), bt("oem50.inf", "2.0", &ax210), bt("oem40.inf", "1.0", old)];
        assert_eq!(names(&replaced(all(&ax210[..1]), &used)), ["oem40.inf"]);
        assert!(replaced(all(&[ax210[0], ax211[0]]), &used).is_empty());
        assert!(replaced(all(&[r"usb\vid_8087&pid_0032"]), &used).is_empty());
        // hardware that couldn't be read is not "no hardware"
        let mut odd = all(&ax210);
        odd[2].ids = None;
        assert!(replaced(odd.clone(), &used).is_empty());
        odd[2].ids = ids(&[]);
        assert!(replaced(odd, &used).is_empty());
    }

    /// The hardware an INF lists, through Windows' own parser: strings, sections per Windows version,
    /// a model without an ID, and an INF without any.
    #[test]
    fn hardware_of_an_inf() {
        let dir = std::env::temp_dir().join(format!("rigwise-inf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hardware = |name: &str, text: &str| {
            let f = dir.join(name);
            std::fs::write(&f, text).unwrap();
            Inf::open(&f.to_string_lossy()).unwrap().hardware()
        };
        let head = "[Version]\r\nSignature=\"$WINDOWS NT$\"\r\nClass=USB\r\nProvider=%Me%\r\n";
        let tail = "[Strings]\r\nMe=\"Maker\"\r\nPid=\"PID_0033\"\r\n";
        let models = "[Manufacturer]\r\n%Me% = Models, NTamd64, NTamd64.10.0...19041\r\n[Models]\r\n[Models.NTamd64]\r\n%Me% = Inst, USB\\VID_8087&%Pid%, USB\\Compat ; note\r\n[Models.NTamd64.10.0...19041]\r\n\"Printer X\" = Inst\r\n";
        assert_eq!(hardware("a.inf", &format!("{head}{models}{tail}")), ids(&[r"usb\vid_8087&pid_0033", r"usb\compat", "printer x"]));
        assert_eq!(hardware("b.inf", &format!("{head}{tail}")), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_counts_as_replaced() {
        let none = HashSet::new();
        // versions are numbers: 2.1.5.12 is newer than 2.1.5.7, whatever the text order says
        let lan = vec![p("oem1.inf", "e2fn.inf", "Net", "2.1.5.7", "2025-01-01"), p("oem2.inf", "e2fn.inf", "Net", "2.1.5.15", "2026-08-01"), p("oem3.inf", "e2fn.inf", "Net", "2.1.5.12", "2026-01-01")];
        assert_eq!(names(&replaced(lan, &none)), ["oem1.inf"]);
        // graphics drivers keep only the newest
        let gpu = |class| vec![p("oem1.inf", "nv_disp.inf", class, "32.0.16.1656", "2026-09-01"), p("oem2.inf", "nv_disp.inf", class, "32.0.16.2147", "2026-12-01")];
        assert_eq!(names(&replaced(gpu("Display"), &none)), ["oem1.inf"]);
        assert!(replaced(gpu("MEDIA"), &none).is_empty());
        // a lower version with a later date (Windows goes by the date first) and one without a version stay
        let odd = vec![p("oem1.inf", "a.inf", "Net", "9.0", "2026-01-01"), p("oem2.inf", "a.inf", "Net", "8.0", "2025-01-01"), p("oem3.inf", "a.inf", "Net", "7.0", "2026-06-01"), p("oem4.inf", "a.inf", "Net", "", "2020-01-01")];
        assert!(replaced(odd, &none).is_empty());
        // the same number with earlier dates: the one before stays, the oldest and a copy of the newest go
        let razer = |inf, date| p(inf, "rzdevu_02a5_hid.inf", "HIDClass", "10.0.15063.0", date);
        let same = vec![razer("oem225.inf", "2023-01-11"), razer("oem147.inf", "2023-05-09"), razer("oem9.inf", "2022-03-01"), razer("oem148.inf", "2023-05-09")];
        assert_eq!(names(&replaced(same, &HashSet::from(["oem147.inf".to_string()]))), ["oem148.inf", "oem9.inf"]);
        // another maker's or another class's package of the same name is another driver
        let mut two = vec![p("oem1.inf", "b.inf", "Net", "3.0", "2026-01-01"), p("oem2.inf", "b.inf", "Net", "2.0", "2025-01-01"), p("oem3.inf", "B.INF", "net", "1.0", "2024-01-01")];
        assert_eq!(names(&replaced(two.clone(), &none)), ["oem3.inf"]);
        // without a date it isn't certain which is newer
        let mut undated = two.clone();
        undated[2].date.clear();
        assert!(replaced(undated, &none).is_empty());
        two[2].provider = "Other".into();
        assert!(replaced(two, &none).is_empty());
    }

    /// AMD's amdappcompat.inf on the 7700X (2026-12-23): one version number, two dates.
    #[test]
    fn the_same_number_with_an_earlier_date_is_the_version_before() {
        let app = |inf, date| p(inf, "amdappcompat.inf", "SoftwareComponent", "1.0.0.3", date);
        let used = HashSet::from(["oem20.inf".to_string()]);
        let mut all = vec![app("oem10.inf", "2024-12-26"), app("oem20.inf", "2025-09-09")];
        assert!(replaced(all.clone(), &used).is_empty());
        // a copy of the running one goes, and so does what is older than the version before
        all.extend([app("oem21.inf", "2025-09-09"), app("oem5.inf", "2023-05-01")]);
        assert_eq!(names(&replaced(all.clone(), &used)), ["oem21.inf", "oem5.inf"]);
        // a later date than the running one's is the newest version: both stay
        let used = HashSet::from(["oem10.inf".to_string()]);
        assert_eq!(names(&replaced(all, &used)), ["oem21.inf", "oem5.inf"]);
    }

    /// Every package of this PC, which ones are in use and which could go (read-only):
    /// `cargo test --lib live_driver_store -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_driver_store() {
        let t = std::time::Instant::now();
        let (all, used) = (with_hardware(packages()), in_use());
        println!("{} packages, {} INFs in use, {:?}", all.len(), used.len(), t.elapsed());
        println!("used without a device: {:?}", named_in(&all, &used_without_device()).collect::<Vec<_>>());
        for d in system::known_devices().into_iter().filter(|d| !d.previous.is_empty()) {
            println!("roll back: {} ({}) runs {:?}, before {}", d.name, d.class, d.infs.first(), d.previous);
        }
        let old = old().unwrap();
        println!("{} could go, {}; {:?} in all", old.len(), util::fmt_size(old.iter().map(|p| p.size).sum()), t.elapsed());
        for p in &all {
            println!("{}|{}|{}|{}|{}|{}|{}{}{}", p.inf, p.original, p.provider, p.class, p.version, p.date, if used.contains(&p.inf) { "used" } else { "" }, if name_count(&all, p) > 1 { format!(" same name as another, {} IDs", p.ids.as_ref().map_or(0, |x| x.len())) } else { String::new() }, if old.iter().any(|o| o.inf == p.inf) { "OLD" } else { "" });
        }
        // an INF without a package for this PC's processor, such as Microsoft's own ntprint.inf for x86
        // (oem118.inf on the AERO 15, 2026-12-23)
        let left_out: Vec<String> = oem_infs().into_iter().filter(|inf| !all.iter().any(|p| p.inf == *inf)).collect();
        println!("left out: {left_out:?}");
        assert!(left_out.iter().all(|inf| store_path(inf).is_none()), "a package that is there can't be read");
    }
}
