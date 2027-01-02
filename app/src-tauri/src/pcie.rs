//! PCIe link of a device as Windows' PCI driver recorded it when the device started
//! (DEVPKEY_PciDevice_CurrentLinkSpeed / CurrentLinkWidth / MaxLinkSpeed / MaxLinkWidth).
//! Read-only, no admin rights needed.
//!
//! "Max" is what the device supports, not what the slot supports: Windows doesn't publish the
//! link capability of the port above it (checked on the 7950X3D / X870E test PC, 2026-12-16: the
//! root and switch ports carry no link properties). A slower link therefore means a slower or
//! shared slot, or a link that trained low (card not seated, riser). The values are taken when the
//! device starts, so a GPU that slows its link at idle still shows the link it came up with (NVML
//! reports the live one).
//!
//! Some graphics cards carry a PCIe switch of their own maker between the slot and the GPU: AMD
//! Radeon cards show up as GPU → "AMD PCI Express Downstream Switch Port" → "… Upstream Switch
//! Port" → the CPU's root port (checked on an RX 9070 XT, 2026-12-16; reportedly the same on Navi
//! cards since the RX 5000 series), Intel Arc cards likewise. The GPU's link is then the one to that
//! switch, at full speed whatever the slot runs at (the RX 9070 XT showed PCIe 5.0 x16 in an 8700G
//! that gives the slot PCIe 4.0 x8), so `behind_own_switch` tells `hw.rs` to get the slot link
//! elsewhere (AMD: ADLX) or show none.
//!
//! Some cards report more lanes than their board connects: every RTX 5060 Ti is a PCIe 5.0 x8 card
//! (8 lanes on the edge connector; some boards even have an x8 connector), yet its GB206 reports a
//! x16 link capability to Windows and to NVML (checked on the 9700X workstation, 2026-12-16, all
//! three cards). `board_lanes` caps the maximum for such cards, so an x8 link at full speed is not
//! called a downgrade.
use serde::Serialize;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Parent, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_BusNumber, DEVPROPTYPE, DEVPROP_TYPE_UINT32};
use windows::Win32::Foundation::DEVPROPKEY;

/// DEVPKEY_PciDevice_* property set
const PCI_PROPS: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const BASE_CLASS: u32 = 3;
const SUB_CLASS: u32 = 4;
const CUR_SPEED: u32 = 9;
const CUR_WIDTH: u32 = 10;
const MAX_SPEED: u32 = 11;
const MAX_WIDTH: u32 = 12;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Link {
    /// PCIe generation (1–6) and lane count the link runs at
    pub generation: u32,
    pub width: u32,
    /// what the device itself supports
    pub max_generation: u32,
    pub max_width: u32,
    /// "PCIe 4.0 x4"
    pub now: String,
    pub max: String,
}

/// Usable bandwidth of one lane in GB/s per direction (after 8b/10b, 128b/130b or FLIT encoding).
fn lane_gbs(generation: u32) -> f64 {
    match generation {
        1 => 0.25,
        2 => 0.5,
        3 => 0.985,
        4 => 1.969,
        5 => 3.938,
        6 => 7.563,
        _ => 0.0,
    }
}

pub fn text(generation: u32, width: u32) -> String {
    format!("PCIe {generation}.0 x{width}")
}

impl Link {
    pub fn new(generation: u32, width: u32, max_generation: u32, max_width: u32) -> Option<Link> {
        let ok = |g: u32, w: u32| (1..=6).contains(&g) && matches!(w, 1 | 2 | 4 | 8 | 12 | 16 | 32);
        (ok(generation, width) && ok(max_generation, max_width)).then(|| Link { generation, width, max_generation, max_width, now: text(generation, width), max: text(max_generation, max_width) })
    }

    /// GB/s per direction the link carries now / the device could use
    pub fn gbs(&self) -> f64 {
        lane_gbs(self.generation) * self.width as f64
    }

    pub fn max_gbs(&self) -> f64 {
        lane_gbs(self.max_generation) * self.max_width as f64
    }

    pub fn below_max(&self) -> bool {
        self.generation < self.max_generation || self.width < self.max_width
    }

    /// The card's real maximum when its board connects fewer lanes than the chip reports.
    pub fn cap_width(mut self, lanes: Option<u32>) -> Link {
        if let Some(n) = lanes.filter(|n| *n < self.max_width) {
            self.max_width = n;
            self.max = text(self.max_generation, n);
        }
        self
    }
}

/// "PCIe 5.0 x16" with the width capped at `lanes` (NVML's maximum is kept as text).
pub fn cap_text(text: &str, lanes: Option<u32>) -> String {
    match (text.rsplit_once(" x"), lanes) {
        (Some((head, w)), Some(n)) if w.parse::<u32>().is_ok_and(|w| w > n) => format!("{head} x{n}"),
        _ => text.to_string(),
    }
}

/// Lanes a desktop graphics card's board connects, for models whose specification lists fewer
/// than 16 (the makers' published bus widths; only the RTX 5060 Ti is checked to report x16
/// anyway). None for every other card and for laptop chips, whose lanes the laptop's design sets.
/// By chip (`gpudb`) where every card on that chip has the narrower bus, else on whole words of
/// the name Windows / the driver reports, so "RTX 5060" covers the 5060 Ti and "RX 6600" not the
/// 6600M.
pub fn board_lanes(name: &str, chip: Option<&crate::gpudb::Chip>) -> Option<u32> {
    // GA106 (RTX 3060 x16, RTX 3050 x8) and Intel's DG2 (A770/A750/A580 x16, A380/A310 x8) differ
    // per card and go by name
    const CHIPS: &[(&str, u32)] = &[
        ("GB206", 8), // RTX 5060 Ti, 5060
        ("GB207", 8), // RTX 5050
        ("AD106", 8), // RTX 4060 Ti
        ("AD107", 8), // RTX 4060
        ("GA107", 8), // RTX 3050 6 GB
        ("Navi 14", 8), // RX 5500 XT, 5500, 5300
        ("Navi 23", 8), // RX 6600, 6600 XT, 6650 XT
        ("Navi 24", 4), // RX 6500 XT, 6400, 6300
        ("Navi 33", 8), // RX 7600, 7600 XT
        ("Battlemage G21", 8), // Arc B580, B570
    ];
    const CARDS: &[(&[&str], u32)] = &[
        (&["RTX", "5060"], 8), // 5060, 5060 Ti: PCIe 5.0 x8
        (&["RTX", "5050"], 8),
        (&["RTX", "4060"], 8), // 4060, 4060 Ti: PCIe 4.0 x8
        (&["RTX", "3050"], 8),
        (&["RX", "7600"], 8), // 7600, 7600 XT
        (&["RX", "6600"], 8), // 6600, 6600 XT
        (&["RX", "6650"], 8),
        (&["RX", "6500"], 4), // 6500 XT: PCIe 4.0 x4
        (&["RX", "6400"], 4),
        (&["RX", "6300"], 4),
        (&["RX", "5500"], 8), // 5500, 5500 XT
        (&["RX", "5300"], 8),
        (&["B580"], 8), // Intel Arc
        (&["B570"], 8),
        (&["A380"], 8),
        (&["A310"], 8),
    ];
    let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| w.eq_ignore_ascii_case("Laptop") || w.eq_ignore_ascii_case("Mobile")) || chip.is_some_and(|c| c.mobile) {
        return None;
    }
    if let Some(n) = chip.and_then(|c| CHIPS.iter().find(|(k, _)| *k == c.code)) {
        return Some(n.1);
    }
    CARDS.iter().find(|(k, _)| words.windows(k.len()).any(|w| w.iter().zip(k.iter()).all(|(a, b)| a.eq_ignore_ascii_case(b)))).map(|(_, n)| *n)
}

fn node(instance: &str) -> Option<u32> {
    let w: Vec<u16> = instance.encode_utf16().chain(Some(0)).collect();
    let mut n = 0u32;
    (unsafe { CM_Locate_DevNodeW(&mut n, PCWSTR(w.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(n)
}

fn prop_u32(n: u32, pid: u32) -> Option<u32> {
    let key = DEVPROPKEY { fmtid: PCI_PROPS, pid };
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 4];
    let mut size = buf.len() as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(n, &key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) };
    (r == CR_SUCCESS && ty == DEVPROP_TYPE_UINT32 && size == 4).then(|| u32::from_le_bytes(buf))
}

/// Size of the largest memory range Windows assigned to a device (its biggest BAR), from the
/// allocated configuration (CfgMgr32, no admin rights needed). A graphics card gets the classic
/// 256 MB window unless Resizable BAR (AMD: Smart Access Memory) is on; then the range covers all of
/// its video memory. Checked on the RX 6800M in the ASUS G513QY (2026-12-17): 256 MB at
/// 0xFC00000000, the same ranges Device Manager and Win32_DeviceMemoryAddress list.
pub fn largest_bar(instance: &str) -> Option<u64> {
    mem_ranges(instance).iter().map(|r| r.2).max()
}

/// (large descriptor, base, size) of every memory range assigned to a device. Ranges above 4 GB
/// come as ResType_MemLarge, which Win32_DeviceMemoryAddress leaves out: there the RX 6800M showed
/// only its 256 MB and 1 MB ranges, here also the 16 GB one.
fn mem_ranges(instance: &str) -> Vec<(bool, u64, u64)> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        ALLOC_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle, CM_Get_First_Log_Conf, CM_Get_Next_Res_Des, CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Size, ResType_Mem,
        ResType_MemLarge,
    };
    let mut out = vec![];
    let Some(n) = node(instance) else { return out };
    let mut conf = 0usize;
    if unsafe { CM_Get_First_Log_Conf(Some(&mut conf), n, ALLOC_LOG_CONF) } != CR_SUCCESS {
        return out;
    }
    for ty in [ResType_Mem, ResType_MemLarge] {
        // the first call takes the configuration, the next ones the previous descriptor
        let mut cur = conf;
        loop {
            let mut next = 0usize;
            let r = unsafe { CM_Get_Next_Res_Des(&mut next, cur, ty, None, 0) };
            if cur != conf {
                unsafe { CM_Free_Res_Des_Handle(cur) };
            }
            if r != CR_SUCCESS {
                break;
            }
            cur = next;
            let mut size = 0u32;
            if unsafe { CM_Get_Res_Des_Data_Size(&mut size, cur, 0) } != CR_SUCCESS {
                continue;
            }
            let mut buf = vec![0u8; size as usize];
            if unsafe { CM_Get_Res_Des_Data(cur, buf.as_mut_ptr().cast(), size, 0) } == CR_SUCCESS {
                if let Some(len) = range_size(&buf) {
                    out.push((ty == ResType_MemLarge, u64::from_le_bytes(buf[8..16].try_into().unwrap_or_default()), len));
                }
            }
        }
    }
    unsafe { CM_Free_Log_Conf_Handle(conf) };
    out
}

/// Length of the range in a MEM_DES / MEM_LARGE_DES header (both packed: count, type, then the
/// allocated base and end at bytes 8 and 16).
fn range_size(d: &[u8]) -> Option<u64> {
    let base = u64::from_le_bytes(d.get(8..16)?.try_into().ok()?);
    let end = u64::from_le_bytes(d.get(16..24)?.try_into().ok()?);
    (end > base).then(|| end - base + 1)
}

/// PCI bus number of a device instance ("PCI\VEN_10DE&…"), as `accel::pci_bus` gives it for a DXGI adapter.
pub fn bus_number(instance: &str) -> Option<u32> {
    let n = node(instance)?;
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 4];
    let mut size = buf.len() as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(n, &DEVPKEY_Device_BusNumber, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) };
    (r == CR_SUCCESS && ty == DEVPROP_TYPE_UINT32 && size == 4).then(|| u32::from_le_bytes(buf))
}

fn link_of(n: u32) -> Option<Link> {
    Link::new(prop_u32(n, CUR_SPEED)?, prop_u32(n, CUR_WIDTH)?, prop_u32(n, MAX_SPEED)?, prop_u32(n, MAX_WIDTH)?)
}

/// Link of a PCI device by its instance id ("PCI\VEN_10DE&DEV_2203…").
pub fn of_device(instance: &str) -> Option<Link> {
    if !instance.to_ascii_uppercase().starts_with("PCI\\") {
        return None;
    }
    link_of(node(instance)?)
}

fn parent(n: u32) -> Option<u32> {
    let mut p = 0u32;
    (unsafe { CM_Get_Parent(&mut p, n, 0) } == CR_SUCCESS).then_some(p)
}

/// The instance ids of everything a present device sits on, the nearest first, upper case.
#[cfg(test)]
pub(crate) fn above(instance: &str) -> Vec<String> {
    std::iter::successors(node(instance).and_then(parent), |n| parent(*n)).filter_map(id_of).collect()
}

fn id_of(n: u32) -> Option<String> {
    let mut buf = [0u16; 512];
    if unsafe { CM_Get_Device_IDW(n, &mut buf, 0) } != CR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]).to_ascii_uppercase())
}

/// "1002" from a PCI instance id "PCI\VEN_1002&DEV_…"
fn vendor_of(n: u32) -> Option<String> {
    let id = id_of(n)?;
    let v: String = id.strip_prefix("PCI\\VEN_")?.chars().take(4).collect();
    (v.len() == 4).then_some(v)
}

/// PCI-to-PCI bridge (class 06, subclass 04): root, switch and chipset ports
fn is_bridge(n: u32) -> bool {
    prop_u32(n, BASE_CLASS) == Some(6) && prop_u32(n, SUB_CLASS) == Some(4)
}

/// The device's parent and grandparent are bridges of the device's own maker: the downstream and
/// upstream port of a switch on the card (see the top of this file). Ports of the CPU or chipset
/// have a different vendor ID than a graphics card (AMD's are 1022, Radeon is 1002); only used for
/// graphics, since an Intel CPU's ports share Intel's vendor ID with Intel devices.
pub fn behind_own_switch(instance: &str) -> bool {
    (|| {
        let n = node(instance)?;
        let v = vendor_of(n)?;
        let down = parent(n)?;
        let up = parent(down)?;
        Some(is_bridge(down) && is_bridge(up) && vendor_of(down)? == v && vendor_of(up)? == v)
    })()
    .unwrap_or(false)
}

fn prop_text(n: u32, key: &DEVPROPKEY) -> Option<String> {
    use windows::Win32::Devices::Properties::DEVPROP_TYPE_STRING;
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u16; 256];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(n, key, &mut ty, Some(buf.as_mut_ptr().cast()), &mut size, 0) };
    if r != CR_SUCCESS || ty != DEVPROP_TYPE_STRING {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]).trim().to_string()).filter(|s| !s.is_empty())
}

fn name_of(n: u32) -> Option<String> {
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName};
    prop_text(n, &DEVPKEY_Device_FriendlyName).or_else(|| prop_text(n, &DEVPKEY_Device_DeviceDesc))
}

fn children(n: u32) -> Vec<u32> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Child, CM_Get_Sibling};
    let mut out = vec![];
    let mut kid = 0u32;
    let mut ok = unsafe { CM_Get_Child(&mut kid, n, 0) } == CR_SUCCESS;
    while ok && out.len() < 256 {
        out.push(kid);
        let cur = kid;
        ok = unsafe { CM_Get_Sibling(&mut kid, cur, 0) } == CR_SUCCESS;
    }
    out
}

/// (bus, device, function) of a PCI device node.
fn bdf(n: u32) -> Option<(u32, u32, u32)> {
    use windows::Win32::Devices::Properties::DEVPKEY_Device_Address;
    let u32_of = |key: &DEVPROPKEY| {
        let (mut ty, mut buf) = (DEVPROPTYPE(0), [0u8; 4]);
        let mut size = buf.len() as u32;
        let r = unsafe { CM_Get_DevNode_PropertyW(n, key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) };
        (r == CR_SUCCESS && ty == DEVPROP_TYPE_UINT32 && size == 4).then(|| u32::from_le_bytes(buf))
    };
    // DEVPKEY_Device_Address of a PCI device: device number in the high word, function in the low one
    let addr = u32_of(&DEVPKEY_Device_Address)?;
    Some((u32_of(&DEVPKEY_Device_BusNumber)?, addr >> 16, addr & 0xFFFF))
}

/// What else uses the processor's graphics lanes beside a card. A board that splits the graphics x16
/// (x8 / x4 / x4, for M.2 slots or a second slot) brings the other parts out as further functions of
/// the card's root port's PCI device: same bus, same device number. On AM4, AM5 and Intel's desktop
/// chips such functions exist only when the x16 is split; the processor's own M.2 and chipset links
/// have device numbers of their own (AM5: 0:2.x; AM4: 0:1.x beside the graphics port 0:3.1; Intel:
/// 0:6.0). Checked on the 9800X3D / ROG CROSSHAIR X670E EXTREME (2026-12-20): the RTX 5070 Ti on
/// 0:1.1 runs PCIe 5.0 x8 of x16 with the ZHITAI TiPro9000 on 0:1.2 and the WD_BLACK SN850X on 0:1.4
/// (x4 each), while the Crucial T705 sits on 0:2.2 and the chipset on 0:2.1. A drive is named by its
/// disk (the NVMe controller's child), anything else by its own name. Read-only, no admin rights.
pub fn lane_sharers(instance: &str) -> Vec<String> {
    (|| {
        let card = node(instance)?;
        let port = parent(card)?;
        if !is_bridge(port) {
            return None;
        }
        let (bus, dev, func) = bdf(port)?;
        let mut out = vec![];
        for sib in children(parent(port)?).into_iter().filter(|&s| s != port && is_bridge(s)) {
            if bdf(sib).is_none_or(|(b, d, f)| b != bus || d != dev || f == func) {
                continue;
            }
            for e in children(sib).into_iter().filter(|&e| !is_bridge(e)) {
                let nvme = prop_u32(e, BASE_CLASS) == Some(1) && prop_u32(e, SUB_CLASS) == Some(8);
                let name = if nvme { children(e).into_iter().find_map(name_of).or_else(|| name_of(e)) } else { name_of(e) };
                out.extend(name);
            }
        }
        Some(out)
    })()
    .unwrap_or_default()
}

fn nvme_class(base: Option<u32>, sub: Option<u32>) -> bool {
    (base, sub) == (Some(1), Some(8))
}

/// The NVMe controller a disk hangs on. Only the direct parent counts: behind Intel VMD / RST or AMD RAID
/// it is the RAID controller, whose link says nothing about the SSD.
fn nvme_parent(disk_instance: &str) -> Option<u32> {
    if disk_instance.is_empty() {
        return None;
    }
    let p = parent(node(disk_instance)?)?;
    nvme_class(prop_u32(p, BASE_CLASS), prop_u32(p, SUB_CLASS)).then_some(p)
}

/// Link of the NVMe controller a disk sits on, from the disk's instance id ("SCSI\\DISK&VEN_NVME…").
pub fn of_nvme_disk(disk_instance: &str) -> Option<Link> {
    link_of(nvme_parent(disk_instance)?)
}

/// The interface paths of the disks that are there. Nothing is opened.
pub fn disk_interfaces() -> Vec<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW};
    use windows::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;
    // the list can grow between the two calls
    for _ in 0..3 {
        let mut len = 0u32;
        if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVINTERFACE_DISK, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS {
            break;
        }
        let mut buf = vec![0u16; len as usize + 256];
        if unsafe { CM_Get_Device_Interface_ListW(&GUID_DEVINTERFACE_DISK, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } == CR_SUCCESS {
            let mut v: Vec<String> = buf.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
            v.sort();
            return v;
        }
    }
    vec![]
}

/// The instance id of the device behind an interface path.
pub fn interface_instance(path: &str) -> Option<String> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::CM_Get_Device_Interface_PropertyW;
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROP_TYPE_STRING};
    let (mut ty, mut buf) = (DEVPROPTYPE(0), [0u16; 512]);
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe { CM_Get_Device_Interface_PropertyW(&windows::core::HSTRING::from(path), &DEVPKEY_Device_InstanceId, &mut ty, Some(buf.as_mut_ptr() as *mut u8), &mut size, 0) };
    if r != CR_SUCCESS || ty != DEVPROP_TYPE_STRING {
        return None;
    }
    Some(String::from_utf16_lossy(buf.split(|c| *c == 0).next()?)).filter(|s| !s.is_empty())
}

/// The driver (its service name) of the device a disk hangs on directly: the storage controller, or the
/// USB bridge. Only properties Windows keeps are read, the disk isn't opened.
pub fn disk_driver(disk_instance: &str) -> Option<String> {
    use windows::Win32::Devices::Properties::DEVPKEY_Device_Service;
    if disk_instance.is_empty() {
        return None; // CM_Locate_DevNode would give the root of the tree
    }
    prop_text(parent(node(disk_instance)?)?, &DEVPKEY_Device_Service)
}

/// The instance id, upper case, of the device `disk_driver` reads: for a USB disk the enclosure's bridge.
pub fn disk_parent(disk_instance: &str) -> Option<String> {
    if disk_instance.is_empty() {
        return None;
    }
    id_of(parent(node(disk_instance)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_nvme_controller_is_one() {
        assert!(nvme_class(Some(1), Some(8)));
        assert!(!nvme_class(Some(1), Some(4))); // RAID
        assert!(!nvme_class(Some(1), Some(6))); // SATA
        assert!(!nvme_class(Some(12), Some(3))); // USB
        assert!(!nvme_class(None, None));
        assert!(of_nvme_disk("").is_none() && disk_driver("").is_none());
    }

    /// `cargo test --lib live_mem_ranges -- --ignored --nocapture`: every display adapter's ranges.
    #[test]
    #[ignore]
    fn live_mem_ranges() {
        let w = crate::system::wmi().unwrap();
        for g in crate::system::gpus(&w) {
            println!("{} ({})", g.name, g.pnp);
            for (large, base, size) in mem_ranges(&g.pnp) {
                println!("  {} {base:#x} {} MB", if large { "MemLarge" } else { "Mem     " }, size >> 20);
            }
        }
    }

    #[test]
    fn memory_range_size() {
        // MEM_DES as CM_Get_Res_Des_Data returns it: count, type, base, end, flags, reserved
        let des = |base: u64, end: u64| [1u32.to_le_bytes().to_vec(), 0u32.to_le_bytes().to_vec(), base.to_le_bytes().to_vec(), end.to_le_bytes().to_vec(), vec![0; 8]].concat();
        // RX 6800M (ASUS G513QY, 2026-12-17): 0xFC00000000 - 0xFC0FFFFFFF
        assert_eq!(range_size(&des(0xFC_0000_0000, 0xFC_0FFF_FFFF)), Some(256 << 20));
        assert_eq!(range_size(&des(0x8_0000_0000, 0xB_FFFF_FFFF)), Some(16 << 30));
        assert_eq!(range_size(&des(5, 5)), None);
        assert_eq!(range_size(&[0u8; 20]), None);
    }

    #[test]
    fn link_text_and_bandwidth() {
        let l = Link::new(3, 4, 4, 4).unwrap();
        assert_eq!((l.now.as_str(), l.max.as_str()), ("PCIe 3.0 x4", "PCIe 4.0 x4"));
        assert!(l.below_max());
        assert!((l.gbs() - 3.94).abs() < 0.01 && (l.max_gbs() - 7.876).abs() < 0.01);
        assert!(!Link::new(4, 16, 4, 16).unwrap().below_max());
        assert!(Link::new(4, 8, 4, 16).unwrap().below_max());
        // what a driver reports before the link is up, or garbage
        assert_eq!(Link::new(0, 4, 4, 4), None);
        assert_eq!(Link::new(4, 3, 4, 4), None);
    }

    #[test]
    fn boards_with_fewer_lanes_than_the_chip_reports() {
        // the 9700X workstation: Windows and NVML report x16 for every RTX 5060 Ti, an x8 card
        assert_eq!(board_lanes("NVIDIA GeForce RTX 5060 Ti", None), Some(8));
        assert_eq!(board_lanes("NVIDIA GeForce RTX 5060 Ti #3", None), Some(8));
        assert_eq!(board_lanes("NVIDIA GeForce RTX 4060", None), Some(8));
        assert_eq!(board_lanes("AMD Radeon RX 6500 XT", None), Some(4));
        assert_eq!(board_lanes("Intel(R) Arc(TM) B580 Graphics", None), Some(8));
        assert_eq!(board_lanes("NVIDIA GeForce RTX 5070", None), None);
        assert_eq!(board_lanes("NVIDIA GeForce RTX 3050 Ti Laptop GPU", None), None);
        assert_eq!(board_lanes("AMD Radeon RX 6600M", None), None);
        assert_eq!(board_lanes("AMD Radeon RX 9070 XT", None), None);
        // by chip: an RX 5500 XT on Navi 14, an RX 7650 GRE on Navi 33 that the name table doesn't know
        let chip = |v, d| crate::gpudb::chip(v, d);
        assert_eq!(board_lanes("AMD Radeon RX 5500 XT", chip(0x1002, 0x7340).as_ref()), Some(8));
        assert_eq!(board_lanes("AMD Radeon RX 7650 GRE", chip(0x1002, 0x7480).as_ref()), Some(8));
        assert_eq!(board_lanes("AMD Radeon RX 9070 XT", chip(0x1002, 0x7550).as_ref()), None);
        // a notebook chip never gets a desktop board's lanes
        assert_eq!(board_lanes("NVIDIA GeForce RTX 2080", chip(0x10DE, 0x1E90).as_ref()), None);
        let l = Link::new(5, 8, 5, 16).unwrap().cap_width(board_lanes("NVIDIA GeForce RTX 5060 Ti", None));
        assert_eq!((l.max.as_str(), l.below_max()), ("PCIe 5.0 x8", false));
        let l = Link::new(4, 4, 5, 16).unwrap().cap_width(Some(8));
        assert_eq!((l.max.as_str(), l.below_max()), ("PCIe 5.0 x8", true));
        assert_eq!(cap_text("PCIe 5.0 x16", Some(8)), "PCIe 5.0 x8");
        assert_eq!(cap_text("PCIe 1.1 x16", Some(8)), "PCIe 1.1 x8");
        assert_eq!((cap_text("PCIe 4.0 x4", Some(8)), cap_text("PCIe 5.0 x16", None), cap_text("", Some(8))), ("PCIe 4.0 x4".into(), "PCIe 5.0 x16".into(), String::new()));
        // a board never raises what the chip reports
        assert_eq!(Link::new(4, 4, 4, 4).unwrap().cap_width(Some(8)).max_width, 4);
    }

    #[test]
    #[ignore]
    fn live_pcie() {
        let w = crate::system::wmi().expect("wmi");
        for g in crate::system::gpus(&w) {
            println!("GPU {} {} → {:?} behind its own switch: {}", g.name, g.pnp, of_device(&g.pnp), behind_own_switch(&g.pnp));
            println!("  sharing the graphics lanes: {:?}", lane_sharers(&g.pnp));
        }
        let o = crate::util::powershell("Get-CimInstance Win32_DiskDrive | ForEach-Object { \"$($_.Index)|$($_.Model)|$($_.PNPDeviceID)\" }", &[], std::time::Duration::from_secs(60)).unwrap();
        for l in o.stdout.lines().filter(|l| !l.trim().is_empty()) {
            let p: Vec<&str> = l.trim().splitn(3, '|').collect();
            println!("disk {} {} → {:?}", p[0], p[1], of_nvme_disk(p[2]));
        }
    }
}
