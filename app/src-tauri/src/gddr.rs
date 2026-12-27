//! What kind of memory chips a graphics card carries and who made them ("GDDR7", "Micron"), read-only,
//! as the maker's driver says it. Windows itself knows neither.
//!
//! - NVIDIA: NVAPI's NvAPI_GPU_GetRamType and NvAPI_GPU_GetRamMaker (`nvapi::memory`). NVIDIA doesn't
//!   document them; the numbers below are the ones two open-source bindings agree on (NvAPIWrapper's
//!   GPUMemoryMaker / GPUMemoryType, nvapi-rs' NV_GPU_RAM_MAKER / NV_GPU_RAM_TYPE). Those stop at GDDR5X:
//!   14 and 15 come from NvAPIWrapper's issue 47, 16 was read from an RTX 5070.
//! - AMD: the ADL library (atiadlxx.dll in System32, part of the driver), whose public header has the
//!   memory type as text and the vendor id (ADLvRamVendors). ADLX, which `adlx.rs` uses, has no maker.
//! - Intel: IGCL has the type and no maker (`igcl::memory_kind`).
//!
//! A number that isn't in the tables is left out, never guessed: a new kind of memory shows only its maker.

use std::ffi::{c_char, c_void};

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::core::{HSTRING, PCSTR};

/// One card's memory as its driver gives it: the kind ("GDDR6X", empty when unknown) and the chips'
/// maker (Chinese text for `i18n::t`, empty when unknown).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chips {
    pub bus: u32,
    pub kind: String,
    pub maker: &'static str,
}

/// NV_GPU_RAM_TYPE
pub fn nv_kind(n: u32) -> &'static str {
    match n {
        5 => "GDDR3",
        6 => "GDDR4",
        7 => "DDR3",
        8 => "GDDR5",
        10 => "GDDR5X",
        12 => "HBM2",
        14 => "GDDR6",
        15 => "GDDR6X",
        16 => "GDDR7",
        _ => "",
    }
}

/// NV_GPU_RAM_MAKER; AMD's ADLvRamVendors has the same numbers up to 9 and Micron at 15.
fn maker(n: u32) -> &'static str {
    match n {
        1 => tk!("Samsung 三星"),
        2 => "Qimonda",
        3 => "Elpida",
        4 => "Etron",
        5 => tk!("Nanya 南亚"),
        6 => tk!("SK hynix 海力士"),
        7 => "Mosel",
        8 => "Winbond",
        9 => "ESMT",
        _ => "",
    }
}

pub fn nv_maker(n: u32) -> &'static str {
    if n == 10 { tk!("Micron 美光") } else { maker(n) }
}

/// ADLMemoryInfo3's iVramVendorRevId: the maker in the lowest four bits, the chip's revision above them
/// (as the vender_rev_id of AMD's own VBIOS tables).
pub fn amd_maker(id: i64) -> &'static str {
    match u32::try_from(id) {
        Ok(n) if n & 15 == 15 => tk!("Micron 美光"),
        Ok(n) => maker(n & 15),
        Err(_) => "",
    }
}

/// AMD's text for the memory type, kept only when it names one ("GDDR6", "HBM2").
fn amd_kind(s: &str) -> String {
    let s = s.trim();
    let ok = ["GDDR", "HBM", "DDR"].iter().any(|p| s.starts_with(p)) && s.len() <= 12 && s.chars().all(|c| c.is_ascii_alphanumeric());
    if ok { s.to_string() } else { String::new() }
}

/// The memory chips of the card on this PCI bus, or None when its driver doesn't say.
pub fn of(vendor: &str, bus: Option<u32>) -> Option<Chips> {
    let bus = bus?;
    let c = match vendor {
        "NVIDIA" => crate::nvapi::memory().into_iter().find(|m| m.0 == bus).map(|(bus, kind, m)| Chips { bus, kind: nv_kind(kind).into(), maker: nv_maker(m) })?,
        "AMD" => amd().into_iter().find(|m| m.0 == bus).map(|(bus, kind, id)| Chips { bus, kind: amd_kind(&kind), maker: amd_maker(id) })?,
        "Intel" => Chips { bus, kind: crate::igcl::memory_kind(bus)?.into(), maker: "" },
        _ => return None,
    };
    (!c.kind.is_empty() || !c.maker.is_empty()).then_some(c)
}

const PATH: usize = 256;

/// AdapterInfo (adl_structures.h, Windows)
#[repr(C)]
#[derive(Clone, Copy)]
struct Adapter {
    size: i32,
    index: i32,
    udid: [c_char; PATH],
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    name: [c_char; PATH],
    display: [c_char; PATH],
    present: i32,
    exist: i32,
    driver: [c_char; PATH],
    driver_ext: [c_char; PATH],
    pnp: [c_char; PATH],
    os_display: i32,
}

/// ADLMemoryInfoX4; ADLMemoryInfo3 is the same without the last two numbers
#[repr(C)]
#[derive(Clone, Copy)]
struct Memory {
    size: i64,
    kind: [c_char; PATH],
    bandwidth: i64,
    hyper: i64,
    invisible: i64,
    visible: i64,
    vendor_rev: i64,
    x2: [i64; 2],
}

/// ADL asks its caller for memory in some calls (none of those used here).
unsafe extern "system" fn alloc(n: i32) -> *mut c_void {
    unsafe { CoTaskMemAlloc(n.max(0) as usize) }
}

fn text(s: &[c_char]) -> String {
    let b: Vec<u8> = s.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&b).trim().to_string()
}

/// (PCI bus, memory type, iVramVendorRevId) of every AMD card, empty without AMD's driver. The library
/// is loaded for this one question and let go again, so it never holds a file of the driver.
fn amd() -> Vec<(u32, String, i64)> {
    let Ok(lib) = (unsafe { LoadLibraryExW(&HSTRING::from("atiadlxx.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }) else { return vec![] };
    let v = unsafe { ask_amd(lib) }.unwrap_or_default();
    let _ = unsafe { FreeLibrary(lib) };
    v
}

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = format!("{name}\0");
    let f = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr())) }?;
    Some(unsafe { std::mem::transmute_copy(&f) })
}

unsafe fn ask_amd(lib: HMODULE) -> Option<Vec<(u32, String, i64)>> {
    type Ctx = *mut c_void;
    unsafe {
        let create: unsafe extern "C" fn(unsafe extern "system" fn(i32) -> *mut c_void, i32, *mut Ctx) -> i32 = sym(lib, "ADL2_Main_Control_Create")?;
        let destroy: unsafe extern "C" fn(Ctx) -> i32 = sym(lib, "ADL2_Main_Control_Destroy")?;
        let count: unsafe extern "C" fn(Ctx, *mut i32) -> i32 = sym(lib, "ADL2_Adapter_NumberOfAdapters_Get")?;
        let list: unsafe extern "C" fn(Ctx, *mut Adapter, i32) -> i32 = sym(lib, "ADL2_Adapter_AdapterInfo_Get")?;
        let memory: unsafe extern "C" fn(Ctx, i32, *mut Memory) -> i32 =
            sym(lib, "ADL2_Adapter_MemoryInfoX4_Get").or_else(|| sym(lib, "ADL2_Adapter_MemoryInfo3_Get"))?;
        let mut ctx: Ctx = std::ptr::null_mut();
        // 1 = only adapters that are there now
        if create(alloc, 1, &mut ctx) != 0 || ctx.is_null() {
            return None;
        }
        let read = || {
            let mut n = 0;
            if count(ctx, &mut n) != 0 || !(1..=512).contains(&n) {
                return None;
            }
            let mut a: Vec<Adapter> = vec![std::mem::zeroed(); n as usize];
            if list(ctx, a.as_mut_ptr(), n * std::mem::size_of::<Adapter>() as i32) != 0 {
                return None;
            }
            // one card is listed once per display output
            let mut out: Vec<(u32, String, i64)> = vec![];
            for a in a.iter().filter(|a| a.present != 0 && a.bus >= 0) {
                if out.iter().any(|o| o.0 == a.bus as u32) {
                    continue;
                }
                let mut m: Memory = std::mem::zeroed();
                if memory(ctx, a.index, &mut m) == 0 {
                    out.push((a.bus as u32, text(&m.kind), m.vendor_rev));
                }
            }
            Some(out)
        };
        let r = read();
        destroy(ctx);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        // the 13900KS's RTX 5070 (driver 621.47): type 16, maker 10
        assert_eq!((nv_kind(16), nv_maker(10)), ("GDDR7", "Micron 美光"));
        assert_eq!((nv_maker(1), nv_maker(6)), ("Samsung 三星", "SK hynix 海力士"));
        // nothing is made up for a number nobody has listed
        assert_eq!((nv_kind(11), nv_kind(17), nv_maker(0), nv_maker(15)), ("", "", "", ""));
        // AMD: the revision stands above the maker, and Micron is 15 there
        assert_eq!((amd_maker(0x01), amd_maker(0x16), amd_maker(0x2F)), ("Samsung 三星", "SK hynix 海力士", "Micron 美光"));
        assert_eq!((amd_maker(0), amd_maker(10), amd_maker(-1)), ("", "", ""));
        assert_eq!((amd_kind("GDDR6").as_str(), amd_kind(" HBM2 ").as_str(), amd_kind("Unknown").as_str(), amd_kind("").as_str()), ("GDDR6", "HBM2", "", ""));
    }

    #[test]
    fn layout() {
        // sizeof(AdapterInfo) and sizeof(ADLMemoryInfoX4) with Microsoft's compiler
        assert_eq!((std::mem::size_of::<Adapter>(), std::mem::size_of::<Memory>()), (1572, 320));
        assert_eq!((std::mem::offset_of!(Adapter, bus), std::mem::offset_of!(Memory, vendor_rev)), (264, 296));
    }

    /// cargo test --lib live_gddr -- --ignored --nocapture (reads only)
    #[test]
    #[ignore]
    fn live_gddr() {
        println!("NVIDIA (bus, type, maker): {:?}", crate::nvapi::memory());
        for (bus, kind, id) in amd() {
            println!("AMD: bus {bus}, type {kind:?}, vendor and revision {id:#x}");
        }
        for g in crate::hw::gpus() {
            let t = std::time::Instant::now();
            println!("{} on bus {:?}: {:?} in {} ms; shown: {:?} {:?}", g.name, g.bus, of(&g.vendor, g.bus), t.elapsed().as_millis(), g.mem_kind, g.mem_maker);
        }
    }
}
