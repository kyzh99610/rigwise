//! Connected displays: which graphics adapter drives each one, the connector, the resolution and
//! the refresh rate it runs at against the highest one its driver offers at that resolution.
//! Read-only (QueryDisplayConfig, DisplayConfigGetDeviceInfo, EnumDisplaySettings), no admin needed.

use serde::Serialize;
use windows::core::PCWSTR;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE};

#[derive(Serialize, Clone, Debug, Default)]
pub struct Display {
    /// the monitor's own name from its EDID ("DELL U2723QE"), empty when it gives none
    pub name: String,
    /// "HDMI", "DisplayPort", "内置屏幕" …
    pub connection: String,
    /// DisplayPort, also through USB-C (compare this, not the translated `connection`)
    #[serde(skip)]
    pub displayport: bool,
    pub internal: bool,
    /// virtual, wireless or USB display adapters: no refresh / graphics-card advice for these
    pub indirect: bool,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    /// what it runs at now (59.94 stays 59.94)
    pub refresh: f64,
    /// the highest progressive refresh rate the driver offers at the current resolution
    pub max_refresh: u32,
    /// the graphics adapter the display is connected to
    pub gpu: String,
    pub gpu_vendor: String,
    /// the rate an overclock switched on in the monitor's own menu reaches (`osd_overclock`)
    pub osd_overclock: Option<u32>,
    /// G-SYNC / G-SYNC Compatible, for displays on an NVIDIA card (`nvapi::vrr`)
    pub vrr: Option<crate::nvapi::Vrr>,
    /// AMD FreeSync, for displays on an AMD GPU (`adlx::freesync_of`)
    pub freesync: Option<crate::adlx::FreeSync>,
    /// only for displays that support HDR
    pub hdr: Option<Hdr>,
}

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Hdr {
    /// Windows shows the desktop in HDR now (Settings → Display → Use HDR)
    pub on: bool,
    /// bits per colour channel of the signal to the display (8, 10, 12)
    pub bits: u32,
}

/// HDR of one display target. Windows 11 24H2 and later: DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2
/// (type 15, wingdi.h of SDK 10.0.26100: header, flags with highDynamicRangeSupported in bit 4,
/// colorEncoding, bitsPerColorChannel, activeColorMode 2 = HDR); there "advanced colour" also
/// covers SDR wide colour and Auto Color Management. Older Windows: the first version (type 9),
/// where advanced colour means HDR unless wideColorEnforced (bit 2) says it is wide colour on SDR.
/// The 13900KS's XG349C (DisplayHDR 400, DisplayPort, HDR on, 2026-12-17): flags 0b01110011,
/// 10 bits, mode 2; the first version 0b00000011, 10 bits.
fn hdr(adapter: windows::Win32::Foundation::LUID, id: u32) -> Option<Hdr> {
    use windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER;
    let ask = |ty: u32, words: usize| {
        let mut b = vec![0u32; words];
        (b[0], b[1], b[2], b[3], b[4]) = (ty, (words * 4) as u32, adapter.LowPart, adapter.HighPart as u32, id);
        (unsafe { DisplayConfigGetDeviceInfo(b.as_mut_ptr() as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER) } == 0).then_some(b)
    };
    if let Some(b) = ask(15, 9) {
        return decode_hdr2(b[5], b[7], b[8]);
    }
    let b = ask(9, 8)?;
    decode_hdr1(b[5], b[7])
}

fn decode_hdr2(flags: u32, bits: u32, mode: u32) -> Option<Hdr> {
    (flags & 1 << 4 != 0).then_some(Hdr { on: mode == 2, bits })
}

fn decode_hdr1(flags: u32, bits: u32) -> Option<Hdr> {
    (flags & 1 != 0 && flags & 1 << 2 == 0).then_some(Hdr { on: flags & 2 != 0, bits })
}

/// Whether a graphics adapter is the processor's integrated graphics. None when it can't be told
/// from the name (virtual adapters, unknown makers).
pub fn integrated(name: &str, vendor: &str) -> Option<bool> {
    let n = name.to_lowercase().replace("(tm)", "").replace("(r)", "");
    match vendor {
        "NVIDIA" => Some(false),
        // APUs: "AMD Radeon(TM) Graphics", "AMD Radeon 780M Graphics", "AMD Radeon(TM) RX Vega 11 Graphics",
        // and without "Graphics" "AMD Radeon(TM) 610M" (7945HX, Adrenalin 26.8.1) or "AMD Radeon 8060S";
        // cards: "AMD Radeon RX 9070 XT", "AMD Radeon RX 6800M", "AMD Radeon PRO W7900", "AMD Radeon Pro W6600M"
        "AMD" => {
            let words: Vec<&str> = n.split_whitespace().collect();
            let card_word = words.iter().any(|w| *w == "rx" || *w == "pro" || *w == "firepro");
            // the integrated model number: three or four digits and M (mobile APU) or S (Strix Halo)
            let apu_model = words.last().is_some_and(|w| {
                let (digits, suffix) = w.split_at(w.len().saturating_sub(1));
                matches!(suffix, "m" | "s") && (3..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
            });
            Some(words.last() == Some(&"graphics") || (apu_model && !card_word))
        }
        // cards: "Intel(R) Arc(TM) A770 Graphics", "Intel(R) Arc(TM) B580 Graphics", "Intel(R) Arc(TM) Pro A60";
        // integrated: "Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) Graphics", "Intel(R) Arc(TM) 140V GPU (16GB)",
        // and Panther Lake's "Intel(R) Arc(TM) B390 GPU" / B370, numbered like the cards
        "Intel" => {
            let after = n.split_once("arc").map(|(_, r)| r.trim_start().trim_start_matches("pro").trim_start()).unwrap_or("");
            let mut c = after.chars();
            let panther_lake = matches!(after.split_whitespace().next(), Some("b390" | "b370"));
            let card = !panther_lake && matches!(c.next(), Some('a' | 'b')) && c.next().is_some_and(|d| d.is_ascii_digit());
            Some(!card && !n.contains("iris xe max"))
        }
        _ => None,
    }
}

fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(s).trim_matches(char::from(0)).trim().to_string()
}

/// LUID key -> (name, vendor) of every DXGI adapter
fn adapters() -> Vec<((i32, u32), String, String)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut out = vec![];
    let Ok(f) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
    let mut i = 0;
    while let Ok(a) = unsafe { f.EnumAdapters1(i) } {
        i += 1;
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        let vendor = match d.VendorId {
            0x10DE => "NVIDIA",
            0x1002 | 0x1022 => "AMD",
            0x8086 => "Intel",
            0x5143 => "Qualcomm",
            _ => "",
        };
        out.push(((d.AdapterLuid.HighPart, d.AdapterLuid.LowPart), wide(&d.Description), vendor.to_string()));
    }
    out
}

fn connection(tech: i32) -> (String, bool, bool) {
    // DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY
    match tech {
        0 => ("VGA".into(), false, false),
        4 => ("DVI".into(), false, false),
        5 => ("HDMI".into(), false, false),
        10 => ("DisplayPort".into(), false, false),
        18 => (tr!("USB-C（DisplayPort）"), false, false),
        6 | 11 | 13 | i32::MIN => (tr!("内置屏幕"), true, false),
        15 => (tr!("无线投屏"), false, true),
        16 => (tr!("USB 显示适配器"), false, true),
        17 => (tr!("虚拟显示器"), false, true),
        _ => (tr!("其他接口"), false, false),
    }
}

fn devmode() -> DEVMODEW {
    DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() }
}

/// Highest progressive refresh rate the driver lists for this width × height (only modes the
/// monitor accepts: EnumDisplaySettings leaves the others out unless asked for raw modes).
fn max_refresh(gdi: &[u16], width: u32, height: u32) -> u32 {
    let mut best = 0;
    for i in 0..2000u32 {
        let mut m = devmode();
        if !unsafe { EnumDisplaySettingsW(PCWSTR(gdi.as_ptr()), ENUM_DISPLAY_SETTINGS_MODE(i), &mut m) }.as_bool() {
            break;
        }
        let interlaced = unsafe { m.Anonymous2.dmDisplayFlags } & 2 != 0;
        if m.dmPelsWidth == width && m.dmPelsHeight == height && !interlaced && m.dmDisplayFrequency > 1 {
            best = best.max(m.dmDisplayFrequency);
        }
    }
    best
}

pub fn displays() -> Vec<Display> {
    let (mut np, mut nm) = (0u32, 0u32);
    let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![];
    let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![];
    // the configuration can change between the two calls: retry a few times
    for _ in 0..3 {
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) } != ERROR_SUCCESS {
            return vec![];
        }
        paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let r = unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) };
        if r == ERROR_SUCCESS {
            break;
        }
        if r != ERROR_INSUFFICIENT_BUFFER {
            return vec![];
        }
    }
    paths.truncate(np as usize);
    modes.truncate(nm as usize);
    let gpus = adapters();
    // ADLX's display list only when an AMD GPU drives a display (loading ADLX takes ~0.1 s)
    let amd = if paths.iter().any(|p| gpus.iter().any(|g| g.0 == (p.targetInfo.adapterId.HighPart, p.targetInfo.adapterId.LowPart) && g.2 == "AMD")) {
        crate::adlx::displays()
    } else {
        vec![]
    };
    let mut out = vec![];
    for p in &paths {
        let t = &p.targetInfo;
        let mut tn = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        tn.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        tn.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        tn.header.adapterId = t.adapterId;
        tn.header.id = t.id;
        let named = unsafe { DisplayConfigGetDeviceInfo(&mut tn.header) } == 0;
        let tech = if named { tn.outputTechnology.0 } else { t.outputTechnology.0 };
        let (conn, internal, indirect) = connection(tech);

        let s = &p.sourceInfo;
        let mut sn = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        sn.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        sn.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        sn.header.adapterId = s.adapterId;
        sn.header.id = s.id;
        let gdi_ok = unsafe { DisplayConfigGetDeviceInfo(&mut sn.header) } == 0;

        let (mut width, mut height, mut primary) = (0, 0, false);
        let idx = unsafe { s.Anonymous.modeInfoIdx } as usize;
        if let Some(m) = modes.get(idx).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE) {
            let sm = unsafe { m.Anonymous.sourceMode };
            (width, height, primary) = (sm.width, sm.height, sm.position.x == 0 && sm.position.y == 0);
        } else if gdi_ok {
            let mut m = devmode();
            if unsafe { EnumDisplaySettingsW(PCWSTR(sn.viewGdiDeviceName.as_ptr()), ENUM_CURRENT_SETTINGS, &mut m) }.as_bool() {
                (width, height) = (m.dmPelsWidth, m.dmPelsHeight);
            }
        }
        let refresh = if t.refreshRate.Denominator > 0 { t.refreshRate.Numerator as f64 / t.refreshRate.Denominator as f64 } else { 0.0 };
        let max = if gdi_ok && width > 0 { max_refresh(&sn.viewGdiDeviceName, width, height) } else { 0 };
        let key = (t.adapterId.HighPart, t.adapterId.LowPart);
        let (gpu, gpu_vendor) = gpus.iter().find(|g| g.0 == key).map(|g| (g.1.clone(), g.2.clone())).unwrap_or_default();
        let vrr = if gdi_ok && gpu_vendor == "NVIDIA" && !indirect { crate::nvapi::vrr(&wide(&sn.viewGdiDeviceName)) } else { None };
        let hdr = if indirect { None } else { hdr(t.adapterId, t.id) };
        let name = if named { wide(&tn.monitorFriendlyDeviceName) } else { String::new() };
        // the ADLX display on the same GPU (by PCI bus; any AMD GPU when the bus can't be read) and of the same name
        let freesync = if gpu_vendor == "AMD" && !indirect && !amd.is_empty() {
            let bus = crate::accel::pci_bus(t.adapterId);
            crate::adlx::freesync_of(&amd, &name, |pnp| bus.is_none() || crate::pcie::bus_number(pnp) == bus)
        } else {
            None
        };
        out.push(Display {
            name,
            connection: conn,
            displayport: tech == 10 || tech == 18,
            internal,
            indirect,
            primary,
            width,
            height,
            refresh: (refresh * 100.0).round() / 100.0,
            max_refresh: max,
            gpu,
            gpu_vendor,
            osd_overclock: None,
            vrr,
            freesync,
            hdr,
        });
    }
    for d in &mut out {
        d.osd_overclock = osd_overclock(d);
    }
    out
}

/// A refresh rate worth raising: the driver offers clearly more (60 → 75 and up) at this resolution.
pub fn refresh_headroom(d: &Display) -> Option<u32> {
    (!d.indirect && d.refresh > 0.0 && d.max_refresh as f64 >= d.refresh.round() + 10.0).then_some(d.max_refresh)
}

/// Monitors whose top refresh rate is an overclock switched on in their own on-screen menu: until it
/// is on, the monitor's EDID stops at the lower rate and Windows never offers the higher one.
/// (EDID name, width, height, native Hz, overclocked Hz). Add a model only from its maker's spec page.
/// XG349C, checked on the 13900KS (2026-12-17): EDID range limits 48–144 Hz and one DisplayID timing,
/// 3440 × 1440 at 143.85 Hz; ASUS lists 180 Hz "(Above 144Hz)" as overclocking.
const OSD_OVERCLOCK: &[(&str, u32, u32, u32, u32)] = &[("XG349C", 3440, 1440, 144, 180)];

/// The rate a monitor reaches once overclocking is on in its own menu, while it is still off.
pub fn osd_overclock(d: &Display) -> Option<u32> {
    let &(_, w, h, native, oc) = OSD_OVERCLOCK.iter().find(|m| d.name.trim().eq_ignore_ascii_case(m.0))?;
    (!d.indirect && d.width == w && d.height == h && d.max_refresh > 0 && d.max_refresh <= native).then_some(oc)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// cargo test --lib live_display_color -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_display_color() {
        use windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER;
        let (mut np, mut nm) = (0u32, 0u32);
        let _ = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let _ = unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) };
        for p in paths.iter().take(np as usize) {
            let t = &p.targetInfo;
            for (ty, words) in [(9i32, 8usize), (15, 9)] {
                let mut b = vec![0u32; words];
                b[0] = ty as u32;
                b[1] = (words * 4) as u32;
                b[2] = t.adapterId.LowPart;
                b[3] = t.adapterId.HighPart as u32;
                b[4] = t.id;
                let r = unsafe { DisplayConfigGetDeviceInfo(b.as_mut_ptr() as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER) };
                println!("target {} type {ty}: result {r} flags {:#010b} encoding {} bits {} {}", t.id, b[5], b[6], b[7], if ty == 15 { format!("mode {}", b[8]) } else { String::new() });
            }
        }
    }

    #[test]
    fn hdr_flags() {
        // the 13900KS's XG349C with HDR on, both versions
        assert_eq!(decode_hdr2(0b0111_0011, 10, 2), Some(Hdr { on: true, bits: 10 }));
        assert_eq!(decode_hdr1(0b0000_0011, 10), Some(Hdr { on: true, bits: 10 }));
        // HDR off; an SDR monitor with Auto Color Management (wide colour only); no advanced colour
        assert_eq!(decode_hdr2(0b0101_0001, 8, 0), Some(Hdr { on: false, bits: 8 }));
        assert_eq!(decode_hdr2(0b0100_0011, 8, 1), None);
        assert_eq!(decode_hdr1(0b0000_0111, 8), None);
        assert_eq!(decode_hdr1(0, 8), None);
    }

    #[test]
    fn overclock_in_the_monitors_menu() {
        // the 13900KS test PC's XG349C with overclocking off
        let d = Display { name: "XG349C".into(), connection: "DisplayPort".into(), displayport: true, width: 3440, height: 1440, refresh: 143.85, max_refresh: 144, ..Default::default() };
        assert_eq!(osd_overclock(&d), Some(180));
        // switched on: the driver offers 180 Hz (or a step in between)
        assert_eq!(osd_overclock(&Display { max_refresh: 180, ..d.clone() }), None);
        assert_eq!(osd_overclock(&Display { max_refresh: 165, ..d.clone() }), None);
        // another resolution, another monitor
        assert_eq!(osd_overclock(&Display { width: 2560, height: 1080, max_refresh: 60, ..d.clone() }), None);
        assert_eq!(osd_overclock(&Display { name: "XG349C2".into(), ..d }), None);
    }

    #[test]
    fn integrated_by_name() {
        assert_eq!(integrated("AMD Radeon 780M Graphics", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon(TM) Graphics", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon(TM) RX Vega 11 Graphics", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon RX 9070 XT", "AMD"), Some(false));
        assert_eq!(integrated("AMD Radeon PRO W7900", "AMD"), Some(false));
        // APU graphics named without "Graphics" (the 7945HX's 610M on Adrenalin 26.8.1)
        assert_eq!(integrated("AMD Radeon(TM) 610M", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon 680M", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon 8060S", "AMD"), Some(true));
        assert_eq!(integrated("AMD Radeon RX 6800M", "AMD"), Some(false));
        assert_eq!(integrated("AMD Radeon Pro W6600M", "AMD"), Some(false));
        assert_eq!(integrated("AMD Radeon 530", "AMD"), Some(false));
        assert_eq!(integrated("Intel(R) UHD Graphics 770", "Intel"), Some(true));
        assert_eq!(integrated("Intel(R) Arc(TM) Graphics", "Intel"), Some(true));
        assert_eq!(integrated("Intel(R) Arc(TM) 140V GPU (16GB)", "Intel"), Some(true));
        assert_eq!(integrated("Intel(R) Arc(TM) B390 GPU", "Intel"), Some(true));
        assert_eq!(integrated("Intel(R) Arc(TM) A770 Graphics", "Intel"), Some(false));
        assert_eq!(integrated("Intel(R) Arc(TM) B580 Graphics", "Intel"), Some(false));
        assert_eq!(integrated("Intel(R) Arc(TM) Pro A60 Graphics", "Intel"), Some(false));
        assert_eq!(integrated("NVIDIA GeForce RTX 4090", "NVIDIA"), Some(false));
        assert_eq!(integrated("Parsec Virtual Display Adapter", ""), None);
    }

    #[test]
    fn headroom() {
        let d = |refresh: f64, max: u32| Display { refresh, max_refresh: max, ..Default::default() };
        assert_eq!(refresh_headroom(&d(60.0, 120)), Some(120));
        assert_eq!(refresh_headroom(&d(59.94, 144)), Some(144));
        assert_eq!(refresh_headroom(&d(59.94, 60)), None);
        assert_eq!(refresh_headroom(&d(144.0, 144)), None);
        assert_eq!(refresh_headroom(&d(60.0, 0)), None);
    }

    #[test]
    #[ignore]
    fn live_displays() {
        for d in displays() {
            println!("{d:?}");
        }
    }
}
