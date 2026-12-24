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
        size: 0,
    })
}

/// The packages a newer one has replaced. What stays of each driver (INF, maker and class):
/// - whatever a device uses, whether it is plugged in or not;
/// - the newest version;
/// - the version before that, so a new driver that turns out bad can be rolled back, also without a
///   network. Not of graphics drivers: up to 3 GB each, and their makers' installers bring everything.
///   Some makers never change the version number (Razer's are all 10.0.15063.0, with another .sys
///   behind each date; 7950X3D, 2026-12-23), so the same number with an earlier date is a version too.
fn replaced(all: Vec<Package>, used: &HashSet<String>) -> Vec<Package> {
    let mut drivers: HashMap<[String; 3], Vec<Package>> = HashMap::new();
    for p in all {
        drivers.entry([p.original.to_lowercase(), p.provider.to_lowercase(), p.class.to_lowercase()]).or_default().push(p);
    }
    let mut out = vec![];
    for (_, mut of) in drivers {
        // of several packages with the newest version number the one in use counts as the newest
        of.sort_by(|a, b| ver_cmp(&b.version, &a.version).then_with(|| used.contains(&b.inf).cmp(&used.contains(&a.inf))).then_with(|| b.date.cmp(&a.date)).then_with(|| a.inf.cmp(&b.inf)));
        let newest = of.remove(0);
        let before = of.iter().find(|p| ver_cmp(&p.version, &newest.version) == Ordering::Less || p.date < newest.date).map(|p| (p.version.clone(), p.date.clone()));
        let keep_one = !newest.class.eq_ignore_ascii_case("Display");
        out.extend(of.into_iter().filter(|p| {
            let roll_back = keep_one && before.as_ref().is_some_and(|(v, d)| ver_cmp(&p.version, v) == Ordering::Equal && p.date == *d);
            // dated after the "newest" one, or without a version: which is newer isn't certain
            let older = !p.version.is_empty() && p.date <= newest.date;
            older && !roll_back && !used.contains(&p.inf)
        }));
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
fn used_by(devices: Vec<system::KnownDevice>) -> HashSet<String> {
    devices.into_iter().flat_map(|d| d.infs.into_iter().chain((!d.previous.is_empty()).then_some(d.previous))).collect()
}

/// The packages that can go, with their sizes.
pub fn old() -> Result<Vec<Package>, String> {
    let used = in_use();
    if used.is_empty() {
        // no PC is without a device that has a driver: Windows didn't answer
        return Err(tr!("读取驱动仓库失败：{e}", e = tr!("Windows 没有给出设备列表")));
    }
    let mut v = replaced(packages(), &used);
    for p in &mut v {
        p.size = util::dir_size(&p.folder).0;
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(inf: &str, original: &str, class: &str, version: &str, date: &str) -> Package {
        Package { inf: inf.into(), original: original.into(), provider: "Maker".into(), class: class.into(), version: version.into(), date: date.into(), ..Default::default() }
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

    /// The 13900KS's Bluetooth packages of 2026-12-18 (several suites bring the same one): the one in
    /// use and the version before it stay, copies of the running version and older ones go.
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
        let mut two = vec![p("oem1.inf", "b.inf", "Net", "3.0", ""), p("oem2.inf", "b.inf", "Net", "2.0", ""), p("oem3.inf", "B.INF", "net", "1.0", "")];
        assert_eq!(names(&replaced(two.clone(), &none)), ["oem3.inf"]);
        two[2].provider = "Other".into();
        assert!(replaced(two, &none).is_empty());
    }

    /// Every package of this PC, which ones are in use and which could go (read-only):
    /// `cargo test --lib live_driver_store -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_driver_store() {
        let t = std::time::Instant::now();
        let (all, used) = (packages(), in_use());
        println!("{} packages, {} INFs in use, {:?}", all.len(), used.len(), t.elapsed());
        for d in system::known_devices().into_iter().filter(|d| !d.previous.is_empty()) {
            println!("roll back: {} ({}) runs {:?}, before {}", d.name, d.class, d.infs.first(), d.previous);
        }
        assert_eq!(all.len(), oem_infs().len(), "every INF has a readable package");
        let old = old().unwrap();
        println!("{} could go, {}; {:?} in all", old.len(), util::fmt_size(old.iter().map(|p| p.size).sum()), t.elapsed());
        for p in &all {
            println!("{}|{}|{}|{}|{}|{}|{}{}", p.inf, p.original, p.provider, p.class, p.version, p.date, if used.contains(&p.inf) { "used" } else { "" }, if old.iter().any(|o| o.inf == p.inf) { "OLD" } else { "" });
        }
    }
}
