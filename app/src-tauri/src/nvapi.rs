//! NVIDIA driver settings through NVAPI (nvapi64.dll in System32, installed with every NVIDIA
//! driver), read-only: only the DRS calls that open and read the driver's settings database, never
//! NvAPI_DRS_SetSetting / NvAPI_DRS_SaveSettings. Loaded at run time, like NVML.
//!
//! What it reads: "Power management mode" (NVIDIA Control Panel → Manage 3D settings → Global
//! settings). "Prefer maximum performance" keeps the card at its top clock and voltage while idle:
//! on the 13900KS test PC (RTX 5070, driver 621.47, 2026-12-17) the card sat in P0 at 2565–2580 MHz,
//! memory 14201 MHz and 39 W with 0 % load, NVML's only clock event reason being 0x400 (reliability
//! voltage), where an idle card drops to P8.
//!
//! In the same session, the global "Max Frame Rate" (FRL_FPS, 0 = off). The 13900KS has 141 FPS
//! there, three below its XG349C's 144 Hz, the usual cap for G-SYNC; that profile also held DLSS
//! override settings from NVIDIA App, among them frame generation in dynamic mode (NGX_DLSSG_MODE 4)
//! with a target of 141 FPS. Once the monitor's own 180 Hz overclock is switched on (tip `383bc634`),
//! both would hold games at 141, so the tip says to raise them.
//!
//! And per display, G-SYNC (variable refresh) through NvAPI_DISP_GetDisplayIdByDisplayName +
//! NvAPI_Disp_GetVRRInfo (ids and NV_GET_VRR_INFO_V1 from NVIDIA's public nvapi headers). On the
//! 13900KS (XG349C on DisplayPort, global "G-SYNC mode" VRR_MODE = 2, full screen and windowed,
//! 2026-12-17) the bits read 0b10111 or 0b10010 from one second to the next: "enabled" (bit 0) and
//! "requested" (bit 2) follow whatever program asks for variable refresh at that moment, so only
//! "possible" (bit 1) and "display in VRR mode" (bit 4) are used. Not being in VRR mode doesn't mean
//! G-SYNC is off: with the driver's default VRR_MODE (full screen only) the display switches only
//! while a full-screen game runs, and a G-SYNC Compatible monitor also has a per-display switch that
//! no public setting shows. So nothing here says "turn it on". 15–20 ms per display.
//!
//! `live_nvapi_global_dump` lists every setting the global profile holds. On the 13900KS (2026-12-17)
//! all 22 were changed from the driver's defaults: the five read here, G-SYNC for full screen and
//! windowed (VRR_MODE 2), "Preferred refresh rate" = highest available, "Low latency mode" = on
//! (maximum pre-rendered frames 1) and NVIDIA App's DLSS overrides (super resolution preset K,
//! ray reconstruction, frame generation in dynamic mode up to 5 generated frames). None of the
//! others costs anything with G-SYNC on and a frame cap, so they get no tip.

use serde::Serialize;
use std::ffi::c_void;
use std::sync::{RwLock, RwLockWriteGuard};
use crate::nvml::{try_read, try_write};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::core::{HSTRING, PCSTR};

/// PREFERRED_PSTATE_ID (NvApiDriverSettings.h): the "Power management mode" setting
const PREFERRED_PSTATE: u32 = 0x1057_EB71;
/// PREFERRED_PSTATE_PREFER_MAX: "Prefer maximum performance"
pub const PREFER_MAX: u32 = 1;
/// PREFERRED_PSTATE_OPTIMAL_POWER: the driver's default, shown as "Normal" by current drivers
pub const OPTIMAL_POWER: u32 = 5;
/// FRL_FPS_ID: "Max Frame Rate" (frames per second, 0 = off, at most 1023)
const FRAME_RATE_LIMIT: u32 = 0x1083_5002;
/// NGX_DLSSG_MODE_ID: DLSS frame generation override, 4 = NGX_DLSSG_MODE_DYNAMIC
const DLSSG_MODE: u32 = 0x1030_8298;
/// PS_SHADERDISKCACHE_MAX_SIZE_ID: "Shader Cache Size" (MB), 0xFFFFFFFF = unlimited
const SHADER_CACHE_MAX: u32 = 0x00AC_8497;
/// NGX_DLSSG_DYNAMIC_TARGET_FRAME_RATE_ID: the frame rate dynamic frame generation aims for
/// (1–0xFFFFFF FPS; 0 off, 0x1000000 automatic)
const DLSSG_TARGET: u32 = 0x10CF_4125;

/// NVDRS_SETTING_V1: version, settingName (NvAPI_UnicodeString, 2048 UTF-16 units), settingId,
/// settingType, settingLocation, isCurrentPredefined, isPredefinedValid, then the predefined and
/// the current value, each a union as large as NVDRS_BINARY_SETTING (4 + 4096 bytes).
const SETTING_SIZE: usize = 0x3020;
const OFF_ID: usize = 4 + 4096;
const OFF_IS_PREDEFINED: usize = OFF_ID + 12;
const OFF_CURRENT: usize = OFF_ID + 20 + 4100;

// nvapi_QueryInterface ids (nvapi.h interface table)
const INITIALIZE: u32 = 0x0150_E828;
const UNLOAD: u32 = 0xD22B_DD7E;
const DRS_CREATE_SESSION: u32 = 0x0694_D52E;
const DRS_LOAD_SETTINGS: u32 = 0x375D_BD6B;
const DRS_GET_CURRENT_GLOBAL_PROFILE: u32 = 0x617B_FF9F;
const DRS_GET_SETTING: u32 = 0x73BF_8338;
const DRS_DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const DISP_GET_DISPLAY_ID_BY_NAME: u32 = 0xAE45_7190;
const DISP_GET_VRR_INFO: u32 = 0xDF8F_DA57;
const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const GPU_GET_BUS_ID: u32 = 0x1BE0_B8E5;
/// not in NVIDIA's headers: which memory the card carries and who made it (tables in `gddr.rs`)
const GPU_GET_RAM_TYPE: u32 = 0x57F7_CAAC;
const GPU_GET_RAM_MAKER: u32 = 0x42AE_A16A;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct PowerMode {
    /// PREFERRED_PSTATE of the driver's current global profile: 0 adaptive, 1 prefer maximum
    /// performance, 5 optimal power ("Normal", the default) …
    pub value: u32,
    /// someone changed it (the user, or a tuning or "optimizer" program); false = the driver's default
    pub user_set: bool,
    /// the global "Max Frame Rate" in FPS, 0 = off (the default)
    pub frame_cap: u32,
    /// the frame rate DLSS dynamic frame generation aims for (NVIDIA App's DLSS override), 0 when
    /// that override isn't in dynamic mode or the target is automatic
    pub fg_target: u32,
    /// "Shader Cache Size" is "Unlimited": the cache in %LOCALAPPDATA%\NVIDIA\DXCache then never
    /// drops old entries. 13900KS test PC (2026-12-17): unlimited, 28.5 GB, 27.5 GB of it not written
    /// for over 30 days (from before the current driver), with 151 GB left on the 1 TB system drive
    pub shader_cache_unlimited: bool,
    /// with `shader_cache_unlimited`: the cache's size, and the part not written for 30 days (bytes)
    pub shader_cache_bytes: u64,
    pub shader_cache_stale: u64,
    /// with PREFER_MAX: whether a card with nothing to do really keeps its full speed
    /// (`nvml::stays_fast`), None when that couldn't be seen
    pub stays_fast: Option<bool>,
    /// the reading `stays_fast` goes by: (GPU load %, core MHz, W)
    #[serde(skip)]
    pub sample: Option<(u32, u32, f64)>,
}

pub(crate) type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;

struct Api {
    /// nvapi_QueryInterface and the loaded nvapi64.dll (an HMODULE), 0 when not loaded
    qi: usize,
    module: usize,
    /// loading was tried since the start or the last driver swap
    tried: bool,
}

static API: RwLock<Api> = RwLock::new(Api { qi: 0, module: 0, tried: false });

static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn load_api() -> Option<(usize, usize)> {
    unsafe {
        let lib = LoadLibraryExW(&HSTRING::from("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let loaded = || {
            let f = GetProcAddress(lib, PCSTR(b"nvapi_QueryInterface\0".as_ptr()))?;
            let qi: QueryInterface = std::mem::transmute_copy(&f);
            let init = qi(INITIALIZE);
            if init.is_null() {
                return None;
            }
            let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(init);
            (init() == 0).then_some(f as usize)
        };
        match loaded() {
            Some(qi) => Some((qi, lib.0 as usize)),
            None => {
                let _ = FreeLibrary(lib);
                None
            }
        }
    }
}

/// Runs `f` with nvapi_QueryInterface: None without NVIDIA's driver, and at once (never waiting)
/// while `nvml::DriverSwap` holds NVAPI closed.
pub(crate) fn with_qi<R>(f: impl FnOnce(QueryInterface) -> Option<R>) -> Option<R> {
    if !crate::nvml::outside_swap::may_call() {
        return None;
    }
    // whoever asks during the first load waits for it (see `nvml::with_lib`)
    let one = LOADING.lock().unwrap_or_else(|p| p.into_inner());
    if !try_read(&API)?.tried {
        let mut g = try_write(&API)?;
        if !g.tried {
            crate::nvml::outside_swap::watch();
            (g.qi, g.module) = load_api().unwrap_or((0, 0));
            g.tried = true;
        }
    }
    let g = try_read(&API)?;
    if g.qi == 0 {
        return None;
    }
    drop(one);
    f(unsafe { std::mem::transmute::<usize, QueryInterface>(g.qi) })
}

/// NVAPI unloaded and kept closed while the NVIDIA driver is replaced (`nvml::close_for_driver_swap`).
pub(crate) struct Closed(#[allow(dead_code)] RwLockWriteGuard<'static, Api>);

pub(crate) fn close() -> Closed {
    let mut g = API.write().unwrap_or_else(|p| p.into_inner());
    if g.qi != 0 {
        let qi = unsafe { std::mem::transmute::<usize, QueryInterface>(g.qi) };
        // NvAPI_Unload pairs with NvAPI_Initialize; the module is freed only after it succeeded
        let unload: Option<unsafe extern "C" fn() -> i32> = unsafe { func(qi, UNLOAD) };
        if unload.is_some_and(|f| unsafe { f() } == 0) {
            let _ = unsafe { FreeLibrary(HMODULE(g.module as *mut c_void)) };
        }
    }
    (g.qi, g.module, g.tried) = (0, 0, false);
    Closed(g)
}

/// The driver was replaced under the loaded copy (`nvml::outside_swap`): never call it again, not even
/// to unload it. False while a call is running.
pub(crate) fn retire() -> bool {
    let Some(mut g) = try_write(&API) else { return false };
    // the old copy stays mapped, so a new load would only reach it again
    g.tried = g.qi != 0;
    (g.qi, g.module) = (0, 0);
    true
}

#[cfg(test)]
fn query_interface() -> Option<QueryInterface> {
    with_qi(Some)
}

/// One NVAPI function by its interface id, as the function type `T`.
pub(crate) unsafe fn func<T: Copy>(qi: QueryInterface, id: u32) -> Option<T> {
    let p = unsafe { qi(id) };
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
}

/// The global power management mode and frame rate cap, or None without an NVIDIA driver. A
/// setting the database doesn't hold (NVAPI_SETTING_NOT_FOUND) is the driver's default.
pub fn power_mode() -> Option<PowerMode> {
    let v = global_settings(&[PREFERRED_PSTATE, FRAME_RATE_LIMIT, DLSSG_MODE, DLSSG_TARGET, SHADER_CACHE_MAX])?;
    let (value, user_set) = v[0].unwrap_or((OPTIMAL_POWER, false));
    let frame_cap = v[1].map(|x| x.0).filter(|&f| f <= 1023).unwrap_or(0);
    let dynamic = v[2].is_some_and(|x| x.0 == 4);
    let fg_target = v[3].map(|x| x.0).filter(|&f| dynamic && (1..=0xFF_FFFF).contains(&f)).unwrap_or(0);
    let shader_cache_unlimited = v[4].is_some_and(|x| x.0 == u32::MAX);
    Some(PowerMode { value, user_set, frame_cap, fg_target, shader_cache_unlimited, ..Default::default() })
}

/// DWORD settings of the driver's current global profile, each as (value, changed from the
/// predefined value), read in one session: None for one the database doesn't hold (the driver's
/// default applies); None for all without an NVIDIA driver or on an error.
fn global_settings(ids: &[u32]) -> Option<Vec<Option<(u32, bool)>>> {
    with_qi(|qi| global_settings_with(qi, ids))
}

fn global_settings_with(qi: QueryInterface, ids: &[u32]) -> Option<Vec<Option<(u32, bool)>>> {
    type Session = *mut c_void;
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
            let mut out = Vec::new();
            for &id in ids {
                let mut b = vec![0u32; SETTING_SIZE / 4];
                b[0] = SETTING_SIZE as u32 | (1 << 16);
                out.push(match get(s, profile, id, b.as_mut_ptr()) {
                    0 => Some(decode(&b)),
                    -160 => None,
                    _ => return None,
                });
            }
            Some(out)
        };
        let r = read();
        destroy(s);
        r
    }
}

/// Variable refresh (G-SYNC / G-SYNC Compatible) of one display, as the driver reports it
/// (NV_GET_VRR_INFO_V1, NvAPI_Disp_GetVRRInfo, driver 525 and later).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Vrr {
    /// the display and the card can do it
    pub possible: bool,
    /// the display is in VRR mode now (G-SYNC on, and the desktop or a game uses it)
    pub on: bool,
}

/// VRR state of the display with this GDI name ("\\.\DISPLAY1"), None when it isn't on an NVIDIA
/// card or the driver is too old.
pub fn vrr(gdi_name: &str) -> Option<Vrr> {
    with_qi(|qi| vrr_with(qi, gdi_name))
}

fn vrr_with(qi: QueryInterface, gdi_name: &str) -> Option<Vrr> {
    let name = std::ffi::CString::new(gdi_name).ok()?;
    unsafe {
        let by_name: unsafe extern "C" fn(*const i8, *mut u32) -> i32 = func(qi, DISP_GET_DISPLAY_ID_BY_NAME)?;
        let info: unsafe extern "C" fn(u32, *mut u32) -> i32 = func(qi, DISP_GET_VRR_INFO)?;
        let mut id = 0u32;
        if by_name(name.as_ptr(), &mut id) != 0 {
            return None;
        }
        // version, the bit fields, reservedEx[4]: 24 bytes
        let mut b = [0u32; 6];
        b[0] = 24 | (1 << 16);
        (info(id, b.as_mut_ptr()) == 0).then(|| decode_vrr(b[1]))
    }
}

/// bIsVRREnabled bit 0, bIsVRRPossible 1, bIsVRRRequested 2, bIsVRRIndicatorEnabled 3,
/// bIsDisplayInVRRMode 4; bits 0 and 2 change with what programs ask for, see the module comment
fn decode_vrr(bits: u32) -> Vrr {
    Vrr { possible: bits & 2 != 0, on: bits & 16 != 0 }
}

/// (PCI bus, NV_GPU_RAM_TYPE, NV_GPU_RAM_MAKER) of every NVIDIA card; 0 for what the driver doesn't say.
/// The names behind the numbers are in `gddr.rs`.
pub fn memory() -> Vec<(u32, u32, u32)> {
    with_qi(|qi| {
        type Gpu = *mut c_void;
        unsafe {
            let list: unsafe extern "C" fn(*mut Gpu, *mut u32) -> i32 = func(qi, ENUM_PHYSICAL_GPUS)?;
            let bus: unsafe extern "C" fn(Gpu, *mut u32) -> i32 = func(qi, GPU_GET_BUS_ID)?;
            let kind: Option<unsafe extern "C" fn(Gpu, *mut u32) -> i32> = func(qi, GPU_GET_RAM_TYPE);
            let maker: Option<unsafe extern "C" fn(Gpu, *mut u32) -> i32> = func(qi, GPU_GET_RAM_MAKER);
            // NVAPI_MAX_PHYSICAL_GPUS
            let (mut gpus, mut n) = ([std::ptr::null_mut(); 64], 0u32);
            if list(gpus.as_mut_ptr(), &mut n) != 0 {
                return None;
            }
            let ask = |f: Option<unsafe extern "C" fn(Gpu, *mut u32) -> i32>, g: Gpu| {
                let mut v = 0u32;
                f.filter(|f| f(g, &mut v) == 0).map_or(0, |_| v)
            };
            Some(gpus.iter().take(n.min(64) as usize).filter_map(|&g| {
                let mut b = 0u32;
                (bus(g, &mut b) == 0).then(|| (b, ask(kind, g), ask(maker, g)))
            }).collect())
        }
    })
    .unwrap_or_default()
}

fn decode(b: &[u32]) -> (u32, bool) {
    (b[OFF_CURRENT / 4], b[OFF_IS_PREDEFINED / 4] == 0)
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
        assert_eq!(decode(&b), (PREFER_MAX, true));
        b[OFF_IS_PREDEFINED / 4] = 1;
        b[OFF_CURRENT / 4] = OPTIMAL_POWER;
        assert_eq!(decode(&b), (OPTIMAL_POWER, false));
    }

    #[test]
    fn vrr_bits() {
        // the 13900KS's XG349C, two reads a second apart: same answer
        assert_eq!(decode_vrr(0b10111), Vrr { possible: true, on: true });
        assert_eq!(decode_vrr(0b10010), Vrr { possible: true, on: true });
        assert_eq!(decode_vrr(0b00010), Vrr { possible: true, on: false });
        assert_eq!(decode_vrr(0), Vrr::default());
    }

    /// cargo test --lib live_nvapi -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvapi_power_mode() {
        let t = std::time::Instant::now();
        let m = power_mode();
        println!("power management mode: {m:?} ({} ms)", t.elapsed().as_millis());
    }

    /// Every setting the driver's current global profile holds (NvAPI_DRS_EnumSettings, read-only),
    /// with the ones someone changed marked: what "optimisation guides" and tuning programs left.
    /// cargo test --lib live_nvapi_global_dump -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvapi_global_dump() {
        const DRS_ENUM_SETTINGS: u32 = 0xAE30_39DA;
        type Session = *mut c_void;
        let qi = query_interface().expect("nvapi");
        unsafe {
            let create: unsafe extern "C" fn(*mut Session) -> i32 = func(qi, DRS_CREATE_SESSION).unwrap();
            let load: unsafe extern "C" fn(Session) -> i32 = func(qi, DRS_LOAD_SETTINGS).unwrap();
            let global: unsafe extern "C" fn(Session, *mut *mut c_void) -> i32 = func(qi, DRS_GET_CURRENT_GLOBAL_PROFILE).unwrap();
            let enumerate: unsafe extern "C" fn(Session, *mut c_void, u32, *mut u32, *mut u32) -> i32 = func(qi, DRS_ENUM_SETTINGS).unwrap();
            let destroy: unsafe extern "C" fn(Session) -> i32 = func(qi, DRS_DESTROY_SESSION).unwrap();
            let mut s: Session = std::ptr::null_mut();
            assert_eq!(create(&mut s), 0);
            assert_eq!(load(s), 0);
            let mut profile = std::ptr::null_mut();
            assert_eq!(global(s, &mut profile), 0);
            // one call for all of them: asked in pages from a start index, this driver (621.47)
            // returned the last `count` settings again once the start was past the end
            const N: usize = 128;
            let words = SETTING_SIZE / 4;
            let start = 0u32;
            {
                let mut b = vec![0u32; words * N];
                for i in 0..N {
                    b[i * words] = SETTING_SIZE as u32 | (1 << 16);
                }
                let mut count = N as u32;
                let r = enumerate(s, profile, start, &mut count, b.as_mut_ptr());
                println!("status {r}, {count} settings");
                for i in 0..count as usize {
                    let one = &b[i * words..(i + 1) * words];
                    let bytes: &[u8] = std::slice::from_raw_parts(one.as_ptr() as *const u8, SETTING_SIZE);
                    let name: Vec<u16> = bytes[4..4100].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    let id = one[OFF_ID / 4];
                    let kind = one[OFF_ID / 4 + 1];
                    let location = one[OFF_ID / 4 + 2];
                    let predefined = one[OFF_IS_PREDEFINED / 4] != 0;
                    let predef_valid = one[OFF_IS_PREDEFINED / 4 + 1] != 0;
                    let cur = one[OFF_CURRENT / 4];
                    let def = one[(OFF_ID + 20) / 4];
                    let value = if kind == 3 {
                        let w: Vec<u16> = bytes[OFF_CURRENT..OFF_CURRENT + 4096].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                        format!("{:?}", String::from_utf16_lossy(&w))
                    } else {
                        format!("{cur:#x} ({cur})")
                    };
                    let mark = if predefined { " " } else { "*" };
                    let def = if predef_valid && kind == 0 { format!(" default {def:#x}") } else { String::new() };
                    println!("{mark} {id:#010x} type {kind} loc {location} {:<48} = {value}{def}", String::from_utf16_lossy(&name));
                }
            }
            destroy(s);
        }
    }

    /// cargo test --lib live_nvapi_vrr -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_nvapi_vrr() {
        // VRR_MODE_ID ("Enable G-SYNC globally"), VRRREQUESTSTATE_ID, VRRFEATUREINDICATOR_ID
        for (name, id) in [("VRR_MODE", 0x1194_F158), ("VRRREQUESTSTATE", 0x1094_F1F7), ("VRRFEATUREINDICATOR", 0x1094_F157)] {
            println!("{name}: {:?}", global_settings(&[id]));
        }
        for i in 1..=6 {
            let n = format!("\\\\.\\DISPLAY{i}");
            let t = std::time::Instant::now();
            let qi = query_interface().expect("nvapi");
            let raw = unsafe {
                let by_name: unsafe extern "C" fn(*const i8, *mut u32) -> i32 = func(qi, DISP_GET_DISPLAY_ID_BY_NAME).unwrap();
                let info: unsafe extern "C" fn(u32, *mut u32) -> i32 = func(qi, DISP_GET_VRR_INFO).unwrap();
                let c = std::ffi::CString::new(n.clone()).unwrap();
                let mut id = 0u32;
                let r1 = by_name(c.as_ptr(), &mut id);
                let mut b = [0u32; 6];
                b[0] = 24 | (1 << 16);
                let r2 = if r1 == 0 { info(id, b.as_mut_ptr()) } else { 0 };
                (r1, id, r2, b)
            };
            println!("{n}: by_name {} id {:#x} info {} raw {:?} -> {:?} ({} ms)", raw.0, raw.1, raw.2, raw.3, vrr(&n), t.elapsed().as_millis());
        }
    }
}
