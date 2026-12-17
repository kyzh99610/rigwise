//! Laptop batteries: design capacity, full-charge capacity and charge cycles, read from the battery
//! class driver (IOCTL_BATTERY_QUERY_TAG / IOCTL_BATTERY_QUERY_INFORMATION). Read-only and without
//! admin rights: both IOCTLs need only read access. WMI's root\wmi BatteryStaticData returned nothing
//! on the GIGABYTE AERO 15, the driver interface answers there.

use serde::Serialize;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Battery {
    /// the battery's own name ("Aero 15"), maker ("GIGABYTE") and chemistry code ("LION", "LI-I")
    pub name: String,
    pub maker: String,
    pub chemistry: String,
    /// mWh, or percent when `relative`; None when the firmware leaves it out
    pub design: Option<u32>,
    pub full: Option<u32>,
    /// charge cycles; None when the firmware reports none (0)
    pub cycles: Option<u32>,
    pub relative: bool,
    /// full-charge capacity as a share of the design capacity, %
    pub health: Option<f64>,
    /// full == design with no cycles counted: a new battery, or firmware that reports no wear at all
    /// (the AERO 15 has said 99013 = 99013 mWh, 0 cycles in every daily entry of powercfg's battery
    /// report for 15 months), so the window must not call it 100 % healthy
    pub no_wear_data: bool,
    /// one line for the hardware page and the text report (translated)
    pub text: String,
}

/// Health and the "no wear data" verdict from the three numbers the firmware gives.
pub(crate) fn assess(design: Option<u32>, full: Option<u32>, cycles: u32) -> (Option<f64>, bool) {
    match (design, full) {
        (Some(d), Some(f)) if d > 0 => {
            if f == d && cycles == 0 {
                (None, true)
            } else {
                (Some(f as f64 / d as f64 * 100.0), false)
            }
        }
        _ => (None, false),
    }
}

fn text(b: &Battery) -> String {
    let cap = |v: u32| if b.relative { format!("{v} %") } else { format!("{:.1} Wh", v as f64 / 1000.0) };
    match (b.design, b.full, b.health) {
        _ if b.no_wear_data => tr!("设计 {d}；固件报告的满电容量和设计容量一模一样、循环 0 次：可能是新电池，也可能是这台笔记本的固件不报告电池损耗", d = cap(b.design.unwrap_or(0))),
        (Some(d), Some(f), Some(h)) => match b.cycles {
            Some(n) => tr!("设计 {d}，现在充满 {f}（{h}），循环 {n} 次", d = cap(d), f = cap(f), h = format!("{h:.0} %"), n),
            None => tr!("设计 {d}，现在充满 {f}（{h}）", d = cap(d), f = cap(f), h = format!("{h:.0} %")),
        },
        (Some(d), _, _) => tr!("设计 {d}；固件没有报告现在能充满多少", d = cap(d)),
        _ => tr!("固件没有报告电池容量"),
    }
}

/// Every system battery the battery class driver knows (UPS batteries, which report short-term, are
/// left out). Empty on desktops.
pub fn batteries() -> Vec<Battery> {
    use windows::Win32::Devices::DeviceAndDriverInstallation as di;
    let mut out = vec![];
    unsafe {
        let Ok(set) = di::SetupDiGetClassDevsW(Some(&di::GUID_DEVCLASS_BATTERY), None, None, di::DIGCF_PRESENT | di::DIGCF_DEVICEINTERFACE) else { return out };
        for i in 0..8 {
            let mut d = di::SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<di::SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if di::SetupDiEnumDeviceInterfaces(set, None, &di::GUID_DEVCLASS_BATTERY, i, &mut d).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = di::SetupDiGetDeviceInterfaceDetailW(set, &d, None, 0, Some(&mut need), None);
            if need < 8 {
                continue;
            }
            // SP_DEVICE_INTERFACE_DETAIL_DATA_W: a u32 cbSize, then the path; u64 storage keeps it aligned
            let mut buf = vec![0u64; (need as usize).div_ceil(8)];
            let detail = buf.as_mut_ptr() as *mut di::SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<di::SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if di::SetupDiGetDeviceInterfaceDetailW(set, &d, Some(detail), need, None, None).is_err() {
                continue;
            }
            let path = windows::core::PCWSTR((*detail).DevicePath.as_ptr());
            if let Some(b) = read(path) {
                out.push(b);
            }
        }
        let _ = di::SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn read(path: windows::core::PCWSTR) -> Option<Battery> {
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
        use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        use windows::Win32::System::IO::DeviceIoControl;
        use windows::Win32::System::Power as p;
        let h = CreateFileW(path, GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None).ok()?;
        let ioctl = |h: HANDLE, code: u32, input: &[u8], out: &mut [u8]| -> Option<usize> {
            let mut got = 0u32;
            DeviceIoControl(h, code, Some(input.as_ptr() as *const _), input.len() as u32, Some(out.as_mut_ptr() as *mut _), out.len() as u32, Some(&mut got), None).ok().map(|_| got as usize)
        };
        let result = (|| {
            let mut tag = [0u8; 4];
            ioctl(h, p::IOCTL_BATTERY_QUERY_TAG, &0u32.to_le_bytes(), &mut tag)?;
            let tag = u32::from_le_bytes(tag);
            if tag == 0 {
                return None; // no battery in this slot
            }
            let query = |level: p::BATTERY_QUERY_INFORMATION_LEVEL, out: &mut [u8]| -> Option<usize> {
                let q = p::BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: level, AtRate: 0 };
                let input = std::slice::from_raw_parts(&q as *const _ as *const u8, std::mem::size_of::<p::BATTERY_QUERY_INFORMATION>());
                ioctl(h, p::IOCTL_BATTERY_QUERY_INFORMATION, input, out)
            };
            let mut info = p::BATTERY_INFORMATION::default();
            let raw = std::slice::from_raw_parts_mut(&mut info as *mut _ as *mut u8, std::mem::size_of::<p::BATTERY_INFORMATION>());
            query(p::BatteryInformation, raw)?;
            if info.Capabilities & p::BATTERY_SYSTEM_BATTERY == 0 || info.Capabilities & p::BATTERY_IS_SHORT_TERM != 0 {
                return None;
            }
            let wide = |level| -> String {
                let mut b = [0u8; 512];
                let n = query(level, &mut b).unwrap_or(0).min(b.len());
                let w: Vec<u16> = b[..n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
                String::from_utf16_lossy(&w).trim().to_string()
            };
            let real = |v: u32| (v != 0 && v != p::BATTERY_UNKNOWN_CAPACITY).then_some(v);
            let (design, full) = (real(info.DesignedCapacity), real(info.FullChargedCapacity));
            let (health, no_wear_data) = assess(design, full, info.CycleCount);
            let mut b = Battery {
                name: wide(p::BatteryDeviceName),
                maker: wide(p::BatteryManufactureName),
                chemistry: String::from_utf8_lossy(&info.Chemistry).trim_matches(char::from(0)).trim().to_string(),
                design,
                full,
                cycles: (info.CycleCount > 0).then_some(info.CycleCount),
                relative: info.Capabilities & p::BATTERY_CAPACITY_RELATIVE != 0,
                health,
                no_wear_data,
                text: String::new(),
            };
            b.text = text(&b);
            Some(b)
        })();
        let _ = CloseHandle(h);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wear_verdict() {
        // AERO 15: design = full, no cycles: never "100 % healthy"
        assert_eq!(assess(Some(99013), Some(99013), 0), (None, true));
        // a worn battery
        let (h, none) = assess(Some(90000), Some(72000), 412);
        assert!(!none);
        assert!((h.unwrap() - 80.0).abs() < 1e-9);
        // same capacity but cycles counted: a real reading (new battery, calibrated)
        assert_eq!(assess(Some(50000), Some(50000), 3), (Some(100.0), false));
        // full-charge capacity missing
        assert_eq!(assess(Some(50000), None, 0), (None, false));
        assert_eq!(assess(None, None, 0), (None, false));
    }

    #[test]
    fn battery_text() {
        let mut b = Battery { design: Some(99013), full: Some(99013), no_wear_data: true, ..Default::default() };
        assert!(text(&b).contains("99.0 Wh"));
        assert!(text(&b).contains("不报告"));
        b = Battery { design: Some(90000), full: Some(72000), cycles: Some(412), health: Some(80.0), ..Default::default() };
        let t = text(&b);
        assert!(t.contains("90.0 Wh") && t.contains("72.0 Wh") && t.contains("80 %") && t.contains("412"), "{t}");
    }

    /// `cargo test --lib live_battery -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_battery() {
        println!("{:#?}", batteries());
    }
}
