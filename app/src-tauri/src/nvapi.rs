//! NVIDIA driver settings through NVAPI (nvapi64.dll in System32, installed with every NVIDIA
//! driver), read-only: only the DRS calls that open and read the driver's settings database, never
//! NvAPI_DRS_SetSetting / NvAPI_DRS_SaveSettings. Loaded at run time, like NVML.
//!
//! What it reads: "Power management mode" (NVIDIA Control Panel → Manage 3D settings → Global
//! settings). "Prefer maximum performance" keeps the card at its top clock and voltage while idle:
//! on the 13900KS test PC (RTX 5070, driver 621.47, 2026-12-17) the card sat in P0 at 2565–2580 MHz,
//! memory 14201 MHz and 39 W with 0 % load, NVML's only clock event reason being 0x400 (reliability
//! voltage), where an idle card drops to P8.

use serde::Serialize;
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::core::{HSTRING, PCSTR};

/// PREFERRED_PSTATE_ID (NvApiDriverSettings.h): the "Power management mode" setting
const PREFERRED_PSTATE: u32 = 0x1057_EB71;
/// PREFERRED_PSTATE_PREFER_MAX: "Prefer maximum performance"
pub const PREFER_MAX: u32 = 1;
/// PREFERRED_PSTATE_OPTIMAL_POWER: the driver's default, shown as "Normal" by current drivers
pub const OPTIMAL_POWER: u32 = 5;

/// NVDRS_SETTING_V1: version, settingName (NvAPI_UnicodeString, 2048 UTF-16 units), settingId,
/// settingType, settingLocation, isCurrentPredefined, isPredefinedValid, then the predefined and
/// the current value, each a union as large as NVDRS_BINARY_SETTING (4 + 4096 bytes).
const SETTING_SIZE: usize = 0x3020;
const OFF_ID: usize = 4 + 4096;
const OFF_IS_PREDEFINED: usize = OFF_ID + 12;
const OFF_CURRENT: usize = OFF_ID + 20 + 4100;

// nvapi_QueryInterface ids (nvapi.h interface table)
const INITIALIZE: u32 = 0x0150_E828;
const DRS_CREATE_SESSION: u32 = 0x0694_D52E;
const DRS_LOAD_SETTINGS: u32 = 0x375D_BD6B;
const DRS_GET_CURRENT_GLOBAL_PROFILE: u32 = 0x617B_FF9F;
const DRS_GET_SETTING: u32 = 0x73BF_8338;
const DRS_DESTROY_SESSION: u32 = 0xDAD9_CFF8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct PowerMode {
    /// PREFERRED_PSTATE of the driver's current global profile: 0 adaptive, 1 prefer maximum
    /// performance, 5 optimal power ("Normal", the default) …
    pub value: u32,
    /// someone changed it (the user, or a tuning or "optimizer" program); false = the driver's default
    pub user_set: bool,
    /// one NVML sample of the first NVIDIA card, taken with the setting when it is PREFER_MAX:
    /// (GPU load %, core MHz, W)
    #[serde(skip)]
    pub sample: Option<(u32, u32, f64)>,
}

type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;

fn query_interface() -> Option<QueryInterface> {
    static QI: OnceLock<Option<usize>> = OnceLock::new();
    let p = (*QI.get_or_init(|| unsafe {
        let lib = LoadLibraryExW(&HSTRING::from("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let f = GetProcAddress(lib, PCSTR(b"nvapi_QueryInterface\0".as_ptr()))?;
        let qi: QueryInterface = std::mem::transmute_copy(&f);
        let init = qi(INITIALIZE);
        if init.is_null() {
            return None;
        }
        let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(init);
        (init() == 0).then_some(f as usize)
    }))?;
    Some(unsafe { std::mem::transmute::<usize, QueryInterface>(p) })
}

/// One NVAPI function by its interface id, as the function type `T`.
unsafe fn func<T: Copy>(qi: QueryInterface, id: u32) -> Option<T> {
    let p = unsafe { qi(id) };
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
}

/// The global power management mode, or None without an NVIDIA driver. A setting the database
/// doesn't hold (NVAPI_SETTING_NOT_FOUND) is the driver's default.
pub fn power_mode() -> Option<PowerMode> {
    type Session = *mut c_void;
    let qi = query_interface()?;
    unsafe {
        let create: unsafe extern "C" fn(*mut Session) -> i32 = func(qi, DRS_CREATE_SESSION)?;
        let load: unsafe extern "C" fn(Session) -> i32 = func(qi, DRS_LOAD_SETTINGS)?;
        let global: unsafe extern "C" fn(Session, *mut *mut c_void) -> i32 = func(qi, DRS_GET_CURRENT_GLOBAL_PROFILE)?;
        let get: unsafe extern "C" fn(Session, *mut c_void, u32, *mut u32) -> i32 = func(qi, DRS_GET_SETTING)?;
        let destroy: unsafe extern "C" fn(Session) -> i32 = func(qi, DRS_DESTROY_SESSION)?;
        let mut s: Session = std::ptr::null_mut();
        if create(&mut s) != 0 || s.is_null() {
            return None;
        }
        let read = || {
            if load(s) != 0 {
                return None;
            }
            let mut profile = std::ptr::null_mut();
            if global(s, &mut profile) != 0 {
                return None;
            }
            let mut b = vec![0u32; SETTING_SIZE / 4];
            b[0] = SETTING_SIZE as u32 | (1 << 16);
            match get(s, profile, PREFERRED_PSTATE, b.as_mut_ptr()) {
                0 => Some(decode(&b)),
                -160 => Some(PowerMode { value: OPTIMAL_POWER, ..Default::default() }),
                _ => None,
            }
        };
        let r = read();
        destroy(s);
        r
    }
}

fn decode(b: &[u32]) -> PowerMode {
    PowerMode { value: b[OFF_CURRENT / 4], user_set: b[OFF_IS_PREDEFINED / 4] == 0, sample: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_layout() {
        // sizeof(NVDRS_SETTING_V1) = 0x3020 in nvapi.h; the current value starts at 8220
        assert_eq!(OFF_CURRENT, 8220);
        assert_eq!(OFF_CURRENT + 4100, SETTING_SIZE);
        let mut b = vec![0u32; SETTING_SIZE / 4];
        b[OFF_ID / 4] = PREFERRED_PSTATE;
        b[OFF_CURRENT / 4] = PREFER_MAX;
        assert_eq!(decode(&b), PowerMode { value: PREFER_MAX, user_set: true, sample: None });
        b[OFF_IS_PREDEFINED / 4] = 1;
        b[OFF_CURRENT / 4] = OPTIMAL_POWER;
        assert_eq!(decode(&b), PowerMode { value: OPTIMAL_POWER, user_set: false, sample: None });
    }

    /// cargo test --lib live_nvapi -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvapi_power_mode() {
        let t = std::time::Instant::now();
        let m = power_mode();
        println!("power management mode: {m:?} ({} ms)", t.elapsed().as_millis());
    }
}
