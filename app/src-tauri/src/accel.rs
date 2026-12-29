//! Compute-only adapters (NPUs such as AMD Ryzen AI, Intel AI Boost, Qualcomm Hexagon) as the
//! Windows graphics kernel lists them. DXGI leaves them out, but Windows' "GPU Engine" counters
//! include them (that is where Task Manager's NPU graph comes from), keyed by the adapter LUID.
//! Read-only: D3DKMTEnumAdapters3 (looked up at run time, Windows 10 2004 and later) and
//! D3DKMTQueryAdapterInfo, no admin rights needed. D3DKMTEnumAdapters2 does not list them.

use windows::core::{s, w};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERADDRESS, D3DKMT_ADAPTERINFO, D3DKMT_ADAPTERTYPE, D3DKMT_CLOSEADAPTER,
    D3DKMT_DRIVER_DESCRIPTION, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, D3DKMT_QUERY_DEVICE_IDS, KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERTYPE,
    KMTQAITYPE_DRIVER_DESCRIPTION, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, KMTQAITYPE_WDDM_2_7_CAPS, KMTQUERYADAPTERINFOTYPE, D3DKMT_WDDM_2_7_CAPS,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

/// D3DKMT_ADAPTERTYPE bit 11 (WDDM 2.6+): no display, no 3D, compute only (MCDM driver)
const COMPUTE_ONLY: u32 = 1 << 11;
/// bit 2: software adapter (Microsoft Basic Render Driver)
const SOFTWARE: u32 = 1 << 2;

/// D3DKMT_ENUMADAPTERS3: filter (bit 0 IncludeComputeOnly, bit 1 IncludeDisplayOnly), count, array
#[repr(C)]
struct EnumAdapters3 {
    filter: u64,
    count: u32,
    adapters: *mut D3DKMT_ADAPTERINFO,
}

type EnumFn = unsafe extern "system" fn(*mut EnumAdapters3) -> i32;

#[derive(Clone, Debug, PartialEq)]
pub struct Accel {
    /// "0x00000000_0x00013c23", the form the "GPU Engine" counter instances use (lower case)
    pub luid: String,
    /// what the driver calls it, with the maker in front when the driver leaves it out
    pub name: String,
    /// PCI vendor ID (0 when the device isn't on PCI or Windows doesn't say)
    pub vendor: u32,
}

fn query<T: Default>(h: u32, kind: KMTQUERYADAPTERINFOTYPE, mut v: T) -> Option<T> {
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: h,
        Type: kind,
        pPrivateDriverData: &mut v as *mut T as *mut _,
        PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
    };
    (unsafe { D3DKMTQueryAdapterInfo(&mut q) }).is_ok().then_some(v)
}

/// Hardware-accelerated GPU scheduling (WDDM 2.7 caps): Some(on) when the adapter and its driver
/// support it, None when they don't (or the query fails). Windows' setting is the "HwSchMode" value
/// under HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers (none = Windows' default), but
/// this reads what the graphics kernel actually uses, which only changes after a restart. NVIDIA's
/// DLSS Frame Generation needs it on.
pub fn hw_scheduling(luid: LUID) -> Option<bool> {
    let mut o = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut o) }.is_err() {
        return None;
    }
    let caps = query(o.hAdapter, KMTQAITYPE_WDDM_2_7_CAPS, D3DKMT_WDDM_2_7_CAPS::default());
    let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: o.hAdapter }) };
    // bit 0 HwSchSupported, bit 1 HwSchEnabled, bit 2 HwSchEnabledByDefault
    let v = unsafe { caps?.Anonymous.Value };
    (v & 1 != 0).then_some(v & 2 != 0)
}

/// PCI bus number of a graphics adapter (DXGI's LUID), the key that ties DXGI, NVML and Windows' device
/// list together when several identical cards are installed. None when the adapter isn't on PCI.
pub fn pci_bus(luid: LUID) -> Option<u32> {
    let mut o = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut o) }.is_err() {
        return None;
    }
    let a = query(o.hAdapter, KMTQAITYPE_ADAPTERADDRESS, D3DKMT_ADAPTERADDRESS::default());
    let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: o.hAdapter }) };
    // 0xFFFFFFFF = not a PCI device (WARP, indirect display)
    a.map(|a| a.BusNumber).filter(|b| *b != u32::MAX)
}

/// D3DKMT_ADAPTERTYPE bit 6, IndirectDisplayDevice: a display that a program makes up
const INDIRECT_DISPLAY: u32 = 1 << 6;

/// Whether an adapter is a program's virtual display (MuMu, ToDesk, Parsec …). It draws nothing itself, and
/// DXGI lists it under the name and ids of the card that draws for it, so one RTX 4070 Ti beside MuMu's and
/// ToDesk's displays counted as three cards (a 5800X3D PC, 2026-12-28).
pub fn virtual_display(luid: LUID) -> bool {
    let mut o = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut o) }.is_err() {
        return false;
    }
    let ty = query(o.hAdapter, KMTQAITYPE_ADAPTERTYPE, D3DKMT_ADAPTERTYPE::default()).map(|t| unsafe { t.Anonymous.Value });
    let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: o.hAdapter }) };
    ty.is_some_and(|t| t & INDIRECT_DISPLAY != 0)
}

fn maker(vendor: u32) -> &'static str {
    match vendor {
        0x1022 | 0x1002 => "AMD",
        0x8086 => "Intel",
        0x17CB | 0x5143 => "Qualcomm",
        _ => "",
    }
}

/// "NPU Compute Accelerator Device" (AMD's driver) -> "AMD NPU Compute Accelerator Device"
pub fn display_name(desc: &str, vendor: u32) -> String {
    let m = maker(vendor);
    let d = desc.trim();
    if m.is_empty() || d.to_lowercase().contains(&m.to_lowercase()) {
        d.to_string()
    } else {
        format!("{m} {d}")
    }
}

fn enum_fn() -> Option<EnumFn> {
    let lib = unsafe { LoadLibraryExW(w!("gdi32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
    let f = unsafe { GetProcAddress(lib, s!("D3DKMTEnumAdapters3")) }?;
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, EnumFn>(f) })
}

/// Every compute-only hardware adapter Windows knows about. Empty on machines without one and on
/// Windows versions without D3DKMTEnumAdapters3.
pub fn compute_only() -> Vec<Accel> {
    let Some(enumerate) = enum_fn() else { return vec![] };
    let mut e = EnumAdapters3 { filter: 1, count: 0, adapters: std::ptr::null_mut() };
    if unsafe { enumerate(&mut e) } < 0 || e.count == 0 {
        return vec![];
    }
    let mut list = vec![D3DKMT_ADAPTERINFO::default(); e.count as usize];
    e.adapters = list.as_mut_ptr();
    if unsafe { enumerate(&mut e) } < 0 {
        return vec![];
    }
    list.truncate(e.count as usize);
    let mut out = vec![];
    for a in &list {
        let ty = query(a.hAdapter, KMTQAITYPE_ADAPTERTYPE, D3DKMT_ADAPTERTYPE::default()).map(|t| unsafe { t.Anonymous.Value }).unwrap_or(0);
        if ty & COMPUTE_ONLY != 0 && ty & SOFTWARE == 0 {
            let desc = query(a.hAdapter, KMTQAITYPE_DRIVER_DESCRIPTION, D3DKMT_DRIVER_DESCRIPTION::default())
                .map(|d| String::from_utf16_lossy(&d.DriverDescription).trim_matches(char::from(0)).trim().to_string())
                .unwrap_or_default();
            let vendor = query(a.hAdapter, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS, D3DKMT_QUERY_DEVICE_IDS::default()).map(|d| d.DeviceIds.VendorID).unwrap_or(0);
            out.push(Accel {
                luid: format!("0x{:08x}_0x{:08x}", a.AdapterLuid.HighPart as u32, a.AdapterLuid.LowPart),
                name: display_name(if desc.is_empty() { "NPU" } else { &desc }, vendor),
                vendor,
            });
        }
        let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter }) };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(display_name("NPU Compute Accelerator Device", 0x1022), "AMD NPU Compute Accelerator Device");
        assert_eq!(display_name("Intel(R) AI Boost", 0x8086), "Intel(R) AI Boost");
        assert_eq!(display_name("Snapdragon(R) X Elite - Qualcomm(R) Hexagon(TM) NPU", 0), "Snapdragon(R) X Elite - Qualcomm(R) Hexagon(TM) NPU");
        assert_eq!(std::mem::size_of::<EnumAdapters3>(), 24);
    }

    #[test]
    #[ignore]
    fn live_accel() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let f: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let mut i = 0;
        while let Ok(a) = unsafe { f.EnumAdapters1(i) } {
            i += 1;
            let d = unsafe { a.GetDesc1() }.unwrap();
            let name = String::from_utf16_lossy(&d.Description).trim_matches(char::from(0)).to_string();
            println!("{name}: hardware GPU scheduling {:?}, PCI bus {:?}, virtual display {}", hw_scheduling(d.AdapterLuid), pci_bus(d.AdapterLuid), virtual_display(d.AdapterLuid));
        }
        println!("EnumAdapters3 present: {}", enum_fn().is_some());
        for a in compute_only() {
            println!("{a:?}");
        }
    }
}
