//! Laptop batteries through the battery driver, the way `powercfg /batteryreport` reads them:
//! IOCTL_BATTERY_QUERY_TAG, IOCTL_BATTERY_QUERY_INFORMATION (design and full-charge capacity,
//! chemistry, cycle count, names) and IOCTL_BATTERY_QUERY_STATUS (charge, rate, voltage, AC power).
//! Read-only, no admin rights needed.
//!
//! The WMI classes for the same data are less dependable: on the ASUS G513QY (2026-12-17)
//! root\wmi BatteryStaticData failed with "general error" even elevated, while these IOCTLs gave
//! design 90005 mWh and full charge 62948 mWh, the same as Windows' battery report. That battery
//! reports cycle count 0, which means "not kept" (the battery report shows "-" for it too).

use serde::Serialize;
use std::ffi::c_void;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, GUID_DEVCLASS_BATTERY, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{
    BATTERY_CAPACITY_RELATIVE, BATTERY_CHARGING, BATTERY_INFORMATION, BATTERY_IS_SHORT_TERM, BATTERY_POWER_ON_LINE, BATTERY_QUERY_INFORMATION, BATTERY_QUERY_INFORMATION_LEVEL, BATTERY_STATUS,
    BATTERY_SYSTEM_BATTERY, BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE, BATTERY_WAIT_STATUS, BatteryDeviceName, BatteryInformation, BatteryManufactureName, IOCTL_BATTERY_QUERY_INFORMATION,
    IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG,
};
use windows::core::PCWSTR;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Battery {
    /// the battery's own model name ("GA50358"), often a code
    pub name: String,
    pub maker: String,
    /// "LION", "LiP" … as the battery reports it (four letters at most)
    pub chemistry: String,
    /// shown name of the chemistry ("锂离子"), or the code when unknown
    pub chemistry_name: String,
    /// mWh; 0 = unknown
    pub design: u32,
    pub full: u32,
    pub remaining: u32,
    /// full charge / design in %; None when either is unknown, or when `no_wear_data`
    pub health: Option<f64>,
    /// full == design with no cycles counted: a new battery, or firmware that reports no wear at all
    /// (the GIGABYTE AERO 15 has said 99013 = 99013 mWh, 0 cycles in every daily entry of powercfg's
    /// battery report for 15 months), so the window must not call it 100 % healthy
    pub no_wear_data: bool,
    /// None when the battery doesn't count cycles (it reports 0)
    pub cycles: Option<u32>,
    /// mW: positive while charging, negative while discharging, 0 when neither; None = unknown
    pub rate: Option<i32>,
    /// mV; 0 = unknown
    pub voltage: u32,
    pub on_ac: bool,
    pub charging: bool,
}

/// Every long-term system battery (a UPS reports itself as short-term and is left out, as in
/// `hw::power_hints`). Empty on desktops.
pub fn batteries() -> Vec<Battery> {
    let mut out = vec![];
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_BATTERY), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else { return out };
        for i in 0..8 {
            let mut ifd = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVCLASS_BATTERY, i, &mut ifd).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &ifd, None, 0, Some(&mut need), None);
            if (need as usize) < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
                continue;
            }
            // u64 storage keeps the structure aligned
            let mut buf = vec![0u64; (need as usize).div_ceil(8)];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &ifd, Some(detail), need, None, None).is_err() {
                continue;
            }
            let path = PCWSTR(std::ptr::addr_of!((*detail).DevicePath) as *const u16);
            let Ok(h) = CreateFileW(path, (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) else { continue };
            if let Some(b) = query(h) {
                out.push(b);
            }
            let _ = CloseHandle(h);
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

unsafe fn ioctl<I, O>(h: HANDLE, code: u32, input: &I, out: &mut O) -> bool {
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(h, code, Some(input as *const I as *const c_void), size_of::<I>() as u32, Some(out as *mut O as *mut c_void), size_of::<O>() as u32, Some(&mut got), None).is_ok()
    }
}

unsafe fn query(h: HANDLE) -> Option<Battery> {
    let mut tag = 0u32;
    // input = how long to wait for a battery (0: don't); tag 0 = no battery in this slot
    if !unsafe { ioctl(h, IOCTL_BATTERY_QUERY_TAG, &0u32, &mut tag) } || tag == 0 {
        return None;
    }
    let q = |level: BATTERY_QUERY_INFORMATION_LEVEL| BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: level, AtRate: 0 };
    let mut info = BATTERY_INFORMATION::default();
    if !unsafe { ioctl(h, IOCTL_BATTERY_QUERY_INFORMATION, &q(BatteryInformation), &mut info) } {
        return None;
    }
    if info.Capabilities & BATTERY_SYSTEM_BATTERY == 0 || info.Capabilities & BATTERY_IS_SHORT_TERM != 0 {
        return None;
    }
    let text = |level| {
        let mut w = [0u16; 128];
        if !unsafe { ioctl(h, IOCTL_BATTERY_QUERY_INFORMATION, &q(level), &mut w) } {
            return String::new();
        }
        let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..n]).trim().to_string()
    };
    let mut st = BATTERY_STATUS::default();
    let wait = BATTERY_WAIT_STATUS { BatteryTag: tag, ..Default::default() };
    let status = unsafe { ioctl(h, IOCTL_BATTERY_QUERY_STATUS, &wait, &mut st) };
    let mut b = from_info(&info, status.then_some(&st));
    b.chemistry_name = chemistry_name(&b.chemistry);
    b.name = text(BatteryDeviceName);
    b.maker = text(BatteryManufactureName);
    Some(b)
}

/// The usual codes (BATTERY_INFORMATION.Chemistry is free text of up to four letters).
fn chemistry_name(code: &str) -> String {
    match code.to_ascii_uppercase().as_str() {
        "LION" | "LI-I" | "LI-ION" => tr!("锂离子"),
        "LIP" | "LIPO" | "LIPL" | "LI-P" => tr!("锂聚合物"),
        "NIMH" => tr!("镍氢"),
        _ => code.to_string(),
    }
}

/// The numbers from the driver's two structures. Capacities in relative units (some batteries
/// report percent instead of mWh) and the "unknown" markers become 0 / None.
fn from_info(info: &BATTERY_INFORMATION, st: Option<&BATTERY_STATUS>) -> Battery {
    let relative = info.Capabilities & BATTERY_CAPACITY_RELATIVE != 0;
    let mwh = |v: u32| if relative || v == BATTERY_UNKNOWN_CAPACITY { 0 } else { v };
    let (design, full) = (mwh(info.DesignedCapacity), mwh(info.FullChargedCapacity));
    let chemistry: String = info.Chemistry.iter().take_while(|&&c| c != 0).map(|&c| c as char).filter(|c| c.is_ascii_graphic()).collect();
    let mut b = Battery {
        chemistry,
        design,
        full,
        cycles: (info.CycleCount > 0).then_some(info.CycleCount),
        ..Default::default()
    };
    if design > 0 && full == design && info.CycleCount == 0 {
        b.no_wear_data = true;
    } else if design > 0 && full > 0 {
        b.health = Some(full as f64 * 100.0 / design as f64);
    }
    if let Some(st) = st {
        b.remaining = mwh(st.Capacity);
        b.rate = (!relative && st.Rate as u32 != BATTERY_UNKNOWN_RATE).then_some(st.Rate);
        b.voltage = if st.Voltage == u32::MAX { 0 } else { st.Voltage };
        b.on_ac = st.PowerState & BATTERY_POWER_ON_LINE != 0;
        b.charging = st.PowerState & BATTERY_CHARGING != 0;
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_the_driver() {
        // ASUS G513QY (2026-12-17): plugged in, full, not charging; no cycle count
        let info = BATTERY_INFORMATION {
            Capabilities: BATTERY_SYSTEM_BATTERY,
            Chemistry: *b"LION",
            DesignedCapacity: 90005,
            FullChargedCapacity: 62948,
            CycleCount: 0,
            ..Default::default()
        };
        let st = BATTERY_STATUS { PowerState: BATTERY_POWER_ON_LINE, Capacity: 62949, Voltage: 16261, Rate: 0 };
        let b = from_info(&info, Some(&st));
        assert_eq!((b.design, b.full, b.remaining, b.voltage), (90005, 62948, 62949, 16261));
        assert!((b.health.unwrap() - 69.94).abs() < 0.01, "{:?}", b.health);
        assert_eq!((b.cycles, b.rate, b.on_ac, b.charging), (None, Some(0), true, false));
        assert_eq!(b.chemistry, "LION");
        // discharging at 23.5 W
        let b = from_info(&info, Some(&BATTERY_STATUS { PowerState: 2, Capacity: 40000, Voltage: 15800, Rate: -23500 }));
        assert_eq!((b.rate, b.on_ac), (Some(-23500), false));
        // relative units and unknown values
        let rel = BATTERY_INFORMATION { Capabilities: BATTERY_SYSTEM_BATTERY | BATTERY_CAPACITY_RELATIVE, DesignedCapacity: 100, FullChargedCapacity: 97, ..Default::default() };
        let b = from_info(&rel, Some(&BATTERY_STATUS { Rate: BATTERY_UNKNOWN_RATE as i32, ..Default::default() }));
        assert_eq!((b.design, b.full, b.health, b.rate), (0, 0, None, None));
        // GIGABYTE AERO 15: full charge always equals the design capacity, no cycle count
        let aero = BATTERY_INFORMATION { Capabilities: BATTERY_SYSTEM_BATTERY, DesignedCapacity: 99013, FullChargedCapacity: 99013, ..Default::default() };
        let b = from_info(&aero, None);
        assert_eq!((b.health, b.no_wear_data, b.cycles), (None, true, None));
        // the same numbers with cycles counted: a real 100 %
        let b = from_info(&BATTERY_INFORMATION { CycleCount: 12, ..aero }, None);
        assert_eq!((b.health, b.no_wear_data), (Some(100.0), false));
        let unknown = BATTERY_INFORMATION { DesignedCapacity: BATTERY_UNKNOWN_CAPACITY, FullChargedCapacity: 50000, Chemistry: [b'L', b'i', 0, 0], ..Default::default() };
        let b = from_info(&unknown, None);
        assert_eq!((b.design, b.health, b.chemistry.as_str(), b.rate), (0, None, "Li", None));
    }

    /// `cargo test --lib live_battery -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_battery() {
        for b in batteries() {
            println!("{b:?}");
        }
    }
}
