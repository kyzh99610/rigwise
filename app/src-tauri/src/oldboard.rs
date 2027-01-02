//! What a mainboard left that this Windows ran on before: a card of its own under 卸载残留 (卸载软件 page),
//! for a system drive that moved to another PC, or a PC that got a new board without a new Windows.
//!
//! The maintainer asked for it on 2027-01-01. Windows keeps a record of every device it ever saw and takes
//! its driver package for needed, so the chipset, network and sound drivers of the old board stay for good.
//!
//! That a device is gone proves nothing: on the 13900KS, which has had one board only, ten device records
//! of Intel's are absent because a BIOS setting took the devices away, and the 9700X has 14 such records. So
//! it goes by the boards Windows has run on, which it notes itself under `SYSTEM\HardwareConfig`, one key per
//! board with its name and the time of the last full start on it (`LastUse`: the second Windows was started
//! on the 13900KS, the 8700G and the 7700X; a start from Fast Startup doesn't change it, 8700G). A BIOS update
//! overwrites the key and adds none (8700G, 7700X).
//! - Every device of a board turns up within a minute of the start (92 of 92 on the 13900KS). One that is gone
//!   and was seen last after the old board's last start, and before the present board's first (`times`), is the old board's.
//! - Only what sits on the board's own buses counts (PCI, ACPI) and what hangs from that (sound chips, the
//!   software parts a driver adds). A USB device may as well be a stick somebody pulled out.
//! - So does one that is gone for longer and carries the same maker's number (SUBSYS) as those: a BIOS setting
//!   took it away while the old board was in, and it names the same chipset packages.
//! - Not counted: hardware that came along, known by its hardware ID, and graphics cards, which
//!   `oldgpu.rs` looks after.
//! - A package is listed only when every device that names it is the old board's, and never one for
//!   storage controllers or firmware, one Windows needs to start, or one that filters other devices.
//!
//! The clean-up is `leftovers::clean`: a restore point, then for each package the records of its devices and
//! the package itself, without /force, so Windows refuses one that is in use. Records whose package is gone
//! already are listed by themselves, because Windows Update installs drivers for a record whose device isn't
//! there (7700X, 2026-12-28, `oldgpu.rs`).
//!
//! No PC of the maintainer's has a Windows that moved (six asked on 2027-01-01), so the tests use made-up
//! lists, and `live_old_board_as_if` shows what would be listed here if this board were the old one.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::Serialize;
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

use crate::drivers::placeholder_name;
use crate::leftovers::{self, DriverUse, Kept, Leftover, Package};
use crate::oldgpu;
use crate::system::{self, KnownDevice};
use crate::util::{self, log};

pub(crate) const KEY: &str = "old-board";
/// what the user did with the card (`leftovers::Kept`)
const STATE: &str = "old-board.json";

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct OldBoard {
    /// the boards this Windows ran on before, the last one first: "ROG STRIX Z690-A GAMING WIFI D4"
    pub boards: Vec<String>,
    /// the one that is in
    pub now: String,
}

pub(crate) struct Look {
    pub(crate) state: OldBoard,
    pub(crate) items: Vec<Leftover>,
}

/// A board Windows has run on.
#[derive(Clone, Debug, Default, PartialEq)]
struct Board {
    /// as its firmware writes it, what tells one from another
    product: String,
    /// for the window
    name: String,
    /// its last full start (FILETIME)
    last: u64,
}

/// What Windows noted about a device (FILETIME, 0 = nothing).
#[derive(Clone, Debug, Default)]
struct Seen {
    first: u64,
    last: u64,
    /// the instance ID of what it sat on, upper case
    parent: String,
}

struct Facts {
    /// the boards before the present one, the last one first; never empty
    old: Vec<Board>,
    now: Board,
    /// when this Windows was installed, or brought to a new version
    installed: u64,
    devices: Vec<KnownDevice>,
    seen: HashMap<String, Seen>,
    packages: Vec<Package>,
}

/// 100 ns, FILETIME's unit
const MINUTE: u64 = 60 * 10_000_000;

/// Device classes whose drivers stay whoever used them: storage controllers, disks and volumes (Windows
/// doesn't start without the right one, and the old board may be needed again), and firmware.
const KEPT_CLASSES: [&str; 5] = [
    "{4d36e97b-e325-11ce-bfc1-08002be10318}",
    "{4d36e96a-e325-11ce-bfc1-08002be10318}",
    "{4d36e967-e325-11ce-bfc1-08002be10318}",
    "{71a27cdd-812a-11d0-bec7-08002be2092f}",
    "{f2e7dd72-6468-4e36-b6f1-6488f42c1b52}",
];
/// The same by name, for a device's record.
const KEPT_NAMES: [&str; 5] = ["SCSIAdapter", "HDC", "DiskDrive", "Volume", "Firmware"];

// ------------------------------------------------------------------ the boards

/// "OptiPlex 7010 (0WN7Y6)" where the board has a number only, else the one name that says both.
fn shown(system: &str, product: &str) -> String {
    let (s, p) = (system.trim(), product.trim());
    let (sl, pl) = (s.to_lowercase(), p.to_lowercase());
    match () {
        _ if placeholder_name(s) || pl.contains(&sl) => p.into(),
        _ if sl.contains(&pl) => s.into(),
        _ => format!("{s} ({p})"),
    }
}

/// The boards before the present one, the last one first; None without one, or when the record doesn't fit
/// the board that is in. A name the firmware leaves unset tells no board from another.
fn before(all: Vec<Board>, now: &str) -> Option<(Vec<Board>, Board)> {
    let is = |b: &Board| b.product.trim().eq_ignore_ascii_case(now.trim());
    let present = all.iter().filter(|b| is(b)).max_by_key(|b| b.last)?.clone();
    let mut old: Vec<Board> = all.into_iter().filter(|b| !is(b) && !placeholder_name(&b.product) && b.last != 0 && b.last < present.last).collect();
    old.sort_by_key(|b| std::cmp::Reverse(b.last));
    let mut names = HashSet::new();
    old.retain(|b| names.insert(b.product.trim().to_lowercase()));
    (!old.is_empty() && !placeholder_name(now)).then_some((old, present))
}

fn boards() -> Option<(Vec<Board>, Board)> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    // Windows To Go: made to run on one PC after the other
    if hklm.open_subkey(r"SYSTEM\CurrentControlSet\Control").and_then(|k| k.get_value::<u32, _>("PortableOperatingSystem")).is_ok_and(|v| v != 0) {
        return None;
    }
    let text = |k: &RegKey, v: &str| k.get_value::<String, _>(v).unwrap_or_default();
    let now = text(&hklm.open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS").ok()?, "BaseBoardProduct");
    let configs = hklm.open_subkey(r"SYSTEM\HardwareConfig").ok()?;
    let all = util::sub_keys(&configs)
        .iter()
        // "Current" is a copy of the key of the board that is in
        .filter(|k| k.starts_with('{'))
        .filter_map(|k| configs.open_subkey(k).ok())
        .map(|k| {
            let product = text(&k, "BaseBoardProduct");
            let last = k.get_raw_value("LastUse").ok().and_then(|v| v.bytes.get(..8).and_then(|b| b.try_into().ok())).map_or(0, u64::from_le_bytes);
            Board { name: shown(&text(&k, "SystemProductName"), &product), product, last }
        })
        .collect();
    before(all, &now)
}

// ------------------------------------------------------------------ its devices

/// What a board has on its own buses. SWD\DRIVERENUM and SWC are the software parts of a driver.
fn on_board(id: &str) -> bool {
    [r"PCI\", r"ACPI\"].iter().any(|p| id.starts_with(p))
}

fn hangs_on(id: &str) -> bool {
    [r"HDAUDIO\", r"INTELAUDIO\", r"SWD\DRIVERENUM\", r"SWC\"].iter().any(|p| id.starts_with(p))
}

fn seen(id: &str) -> Option<Seen> {
    use windows::core::HSTRING;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_DevNode_PropertyW, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_SUCCESS};
    use windows::Win32::Devices::Properties::{DEVPKEY_Device_FirstInstallDate, DEVPKEY_Device_LastArrivalDate, DEVPROPTYPE, DEVPROP_TYPE_FILETIME, DEVPROP_TYPE_STRING};
    use windows::Win32::Foundation::DEVPROPKEY;
    // DEVPKEY_Device_LastKnownParent, which the windows crate leaves out
    const LAST_KNOWN_PARENT: DEVPROPKEY = DEVPROPKEY { fmtid: windows::core::GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29), pid: 10 };
    let mut n = 0u32;
    // PHANTOM: also a device that isn't there
    if unsafe { CM_Locate_DevNodeW(&mut n, &HSTRING::from(id), CM_LOCATE_DEVNODE_PHANTOM) } != CR_SUCCESS {
        return None;
    }
    let raw = |key: &DEVPROPKEY, want: DEVPROPTYPE| -> Option<Vec<u8>> {
        let mut ty = DEVPROPTYPE(0);
        let mut buf = vec![0u8; 1024];
        let mut size = buf.len() as u32;
        let r = unsafe { CM_Get_DevNode_PropertyW(n, key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) };
        buf.truncate(size as usize);
        (r == CR_SUCCESS && ty == want).then_some(buf)
    };
    let time = |key: &DEVPROPKEY| raw(key, DEVPROP_TYPE_FILETIME).and_then(|b| b.get(..8)?.try_into().ok()).map_or(0, u64::from_le_bytes);
    let parent = raw(&LAST_KNOWN_PARENT, DEVPROP_TYPE_STRING).unwrap_or_default();
    let parent: Vec<u16> = parent.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    Some(Seen { first: time(&DEVPKEY_Device_FirstInstallDate), last: time(&DEVPKEY_Device_LastArrivalDate), parent: String::from_utf16_lossy(&parent).to_uppercase() })
}

/// The times between which a device was the old board's: from a start on it to some minutes later. The last
/// start Windows noted may have been weeks before the board went (Fast Startup), and a device may turn up
/// again meanwhile, so for the last old board it goes on to shortly before the first start on the present
/// one. That shows as many new devices at once. When Windows was installed or brought to a new version after the move, those
/// dates may be that day's and tell nothing.
fn times(f: &Facts) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = f.old.iter().map(|b| (b.last.saturating_sub(2 * MINUTE), b.last + 10 * MINUTE)).collect();
    let end = out[0].1;
    if f.installed < f.old[0].last {
        let mut firsts: Vec<u64> = f.devices.iter().filter(|d| d.present && on_board(&d.id)).filter_map(|d| f.seen.get(&d.id)).map(|s| s.first).filter(|t| *t > end).collect();
        firsts.sort_unstable();
        if let Some(w) = firsts.windows(5).find(|w| w[4] - w[0] < 10 * MINUTE) {
            out[0].1 = end.max(w[0] - 2 * MINUTE);
        }
    }
    out
}

/// The instance IDs of the old boards' devices.
fn gone(f: &Facts) -> HashSet<&str> {
    let times = times(f);
    let here: HashSet<&str> = f.devices.iter().filter(|d| d.present).filter_map(|d| d.ids.first()).map(String::as_str).collect();
    let in_time = |d: &KnownDevice| f.seen.get(&d.id).is_some_and(|s| times.iter().any(|(a, b)| s.last >= *a && s.last < *b));
    // the same hardware is in this PC too: it came along, or both boards have it
    let came_along = |d: &KnownDevice| d.ids.first().is_none_or(|h| here.contains(h.as_str()));
    let cards = oldgpu::cards(&f.devices);
    let away: Vec<&KnownDevice> = f.devices.iter().filter(|d| !d.present && !came_along(d) && !cards.contains(d.id.as_str())).collect();
    // a sound chip on a controller that both boards have: its own record tells, but not that of a graphics
    // card's or a processor's graphics' sound
    let chip = |d: &KnownDevice| d.id.starts_with(r"HDAUDIO\") && !["VEN_10DE", "VEN_1002", "VEN_8086"].iter().any(|v| d.id.contains(v));
    let mut out: HashSet<&str> = away.iter().filter(|d| (on_board(&d.id) || chip(d)) && in_time(d)).map(|d| d.id.as_str()).collect();
    // what the makers of the old boards wrote into their devices, and nothing in this PC has
    let other: HashSet<&str> = f.devices.iter().filter(|d| d.present).filter_map(|d| oldgpu::subsys(&d.id)).chain(["SUBSYS_00000000"]).collect();
    let number: HashSet<&str> = out.iter().filter(|id| on_board(id)).filter_map(|id| oldgpu::subsys(id)).filter(|s| !other.contains(s)).collect();
    let before = |d: &KnownDevice| f.seen.get(&d.id).is_some_and(|s| s.last != 0 && s.last < times[0].1);
    out.extend(away.iter().filter(|d| on_board(&d.id) && before(d) && oldgpu::subsys(&d.id).is_some_and(|s| number.contains(s))).map(|d| d.id.as_str()));
    loop {
        let more: Vec<&str> = away
            .iter()
            .filter(|d| hangs_on(&d.id) && !out.contains(d.id.as_str()) && f.seen.get(&d.id).is_some_and(|s| out.contains(s.parent.as_str())))
            .map(|d| d.id.as_str())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

// ------------------------------------------------------------------ what may go

/// None at once when this Windows knows only the board that is in: every look for leftovers pays for the rest.
fn facts() -> Option<Facts> {
    let (old, now) = boards()?;
    let devices = system::known_devices();
    let seen = devices.iter().filter(|d| on_board(&d.id) || (!d.present && hangs_on(&d.id))).filter_map(|d| Some((d.id.clone(), seen(&d.id)?))).collect();
    let windows = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    // not known = as if it were today: then nothing is concluded from first dates
    let installed = windows.and_then(|k| k.get_value::<u64, _>("InstallTime")).unwrap_or(u64::MAX);
    Some(Facts { old, now, installed, devices, seen, packages: leftovers::packages() })
}

/// The devices that name a package, as their driver or as an extension of it, in the PC or not.
fn users<'a>(f: &'a Facts, p: &Package) -> Vec<&'a KnownDevice> {
    f.devices.iter().filter(|d| d.infs.iter().any(|i| i.eq_ignore_ascii_case(&p.inf))).collect()
}

/// A package that may be taken away at all, whoever used it.
fn removable(p: &Package, u: &DriverUse) -> bool {
    leftovers::is_oem_inf(&p.inf)
        && !p.provider.trim().to_lowercase().starts_with("microsoft")
        && !p.class.is_empty()
        && !KEPT_CLASSES.contains(&p.class.as_str())
        && !(u.boot_own || u.filter || u.unsure)
}

/// The packages that only the old boards' devices name, with those devices.
fn packages<'a>(f: &'a Facts, gone: &HashSet<&str>, used: &dyn Fn(&Package) -> DriverUse) -> Vec<(&'a Package, Vec<&'a KnownDevice>)> {
    let theirs = |id: &str| gone.contains(id.to_uppercase().as_str());
    f.packages
        .iter()
        .map(|p| (p, users(f, p)))
        .filter(|(_, u)| !u.is_empty() && u.iter().all(|d| theirs(&d.id)))
        .filter(|(p, _)| {
            let u = used(p);
            removable(p, &u) && u.devices.iter().all(|d| theirs(&d.id))
        })
        .collect()
}

/// The old boards' records that name a package which isn't there any more.
fn records<'a>(f: &'a Facts, gone: &HashSet<&str>) -> Vec<&'a KnownDevice> {
    let there: HashSet<String> = f.packages.iter().map(|p| p.inf.to_lowercase()).collect();
    let lost = |d: &KnownDevice| d.infs.iter().any(|i| leftovers::is_oem_inf(i) && !there.contains(i));
    let all_lost = |d: &KnownDevice| d.infs.iter().all(|i| !leftovers::is_oem_inf(i) || !there.contains(i));
    f.devices.iter().filter(|d| gone.contains(d.id.as_str()) && !KEPT_NAMES.iter().any(|c| d.class.eq_ignore_ascii_case(c)) && lost(d) && all_lost(d)).collect()
}

/// "Intel(R) SMBus - 7AA3, Intel(R) SPI - 7AA4, … (alderlakepch-ssystem.inf)"
fn package_shown(p: &Package, users: &[&KnownDevice]) -> String {
    let mut names: Vec<&str> = vec![];
    for n in users.iter().map(|d| d.name.trim()).filter(|n| !n.is_empty()) {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let more = if names.len() > 3 { ", …" } else { "" };
    if names.is_empty() { p.name.clone() } else { format!("{}{more} ({})", names[..names.len().min(3)].join(", "), p.name) }
}

/// "Realtek PCIe 2.5GbE Family Controller (PCI\VEN_10EC&DEV_8125)": without what names this one device.
fn record_shown(d: &KnownDevice) -> String {
    let mut parts = d.id.split('\\');
    let (bus, hardware) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let kind: Vec<&str> = hardware.split('&').filter(|p| !["SUBSYS_", "REV_"].iter().any(|x| p.starts_with(x))).collect();
    let id = format!(r"{bus}\{}", kind.join("&"));
    if d.name.is_empty() { id } else { format!("{} ({id})", d.name) }
}

fn look_at(f: &Facts, used: &dyn Fn(&Package) -> DriverUse) -> Option<Look> {
    let gone = gone(f);
    let store = PathBuf::from(util::windir()).join(r"System32\DriverStore\FileRepository");
    let mut items: Vec<Leftover> = packages(f, &gone, used)
        .into_iter()
        .map(|(p, users)| {
            let (size, files) = util::dir_size(&store.join(&p.key));
            Leftover { size, files, ..leftovers::item("driver", &p.inf, &package_shown(p, &users), true) }
        })
        .collect();
    items.extend(records(f, &gone).into_iter().map(|d| leftovers::item("device", &d.id, &record_shown(d), true)));
    items.sort_by_key(|i| (i.kind == "device", i.target.to_lowercase()));
    let state = OldBoard { boards: f.old.iter().map(|b| b.name.clone()).collect(), now: f.now.name.clone() };
    (!items.is_empty()).then_some(Look { state, items })
}

/// What the old boards left; None when there is nothing, or no other board on record.
pub(crate) fn look() -> Option<Look> {
    look_at(&facts()?, &leftovers::driver_use)
}

// ------------------------------------------------------------------ removing

/// The package `look` listed a moment ago (`leftovers::clean`), when it may still go: whose it is was decided
/// there and can't be asked again, because a package before it took records along. What is asked again is
/// what makes a removal wrong: a device that names it and is in the PC, by the list and by the device tree.
fn still_free<'a>(f: &'a Facts, inf: &str, used: &dyn Fn(&Package) -> DriverUse, there: &dyn Fn(&str) -> bool) -> Option<(&'a Package, Vec<String>)> {
    let p = f.packages.iter().find(|p| p.inf.eq_ignore_ascii_case(inf))?;
    let (named, u) = (users(f, p), used(p));
    let mut ids: Vec<String> = named.iter().map(|d| d.id.clone()).collect();
    for d in &u.devices {
        if !ids.iter().any(|i| i.eq_ignore_ascii_case(&d.id)) {
            ids.push(d.id.clone());
        }
    }
    (removable(p, &u) && named.iter().all(|d| !d.present) && !ids.iter().any(|i| there(i))).then_some((p, ids))
}

/// Remove one of the packages `look` lists, its devices' records first: Windows keeps a package that one of
/// them names. Also says whether Windows wants a restart.
pub(crate) fn remove(inf: &str) -> (bool, Result<(), String>) {
    let in_use = || tr!("现在有别的设备在用这个驱动，没有删除");
    let Some(f) = facts() else { return (false, Err(in_use())) };
    let Some((p, ids)) = still_free(&f, inf, &leftovers::driver_use, &system::is_there) else {
        log(&format!("old mainboard: {inf} stays, something needs it now"));
        return (false, Err(in_use()));
    };
    let mut reboot = false;
    let mut step = |r: Result<bool, String>| r.map(|r| reboot |= r);
    // asked once more right before each: /remove-device would take a device in use too
    let gone = ids.iter().try_for_each(|id| if system::is_there(id) { Err(in_use()) } else { step(leftovers::remove_device(id)) });
    let done = gone.and_then(|_| step(leftovers::pnputil(&["/delete-driver", &p.inf])));
    (reboot, done)
}

/// Remove the record of one device `look` lists by its instance ID. One that went with a package just before
/// counts as done.
pub(crate) fn remove_record(id: &str) -> (bool, Result<(), String>) {
    let here = || tr!("这个设备可能还在电脑里，没有删除它的记录");
    let Some(f) = facts() else { return (false, Err(here())) };
    match f.devices.iter().find(|d| d.id == id) {
        None => return (false, Ok(())),
        Some(d) if d.present || system::is_there(id) => {
            log(&format!("old mainboard: the record of {} stays, the device may be in the PC", record_shown(d)));
            return (false, Err(here()));
        }
        Some(_) => {}
    }
    match leftovers::remove_device(id) {
        Ok(reboot) => (reboot, Ok(())),
        Err(e) => (false, Err(e)),
    }
}

// ------------------------------------------------------------------ what the user did with the card

/// 不用了: these boards aren't mentioned again; another one that is replaced later is.
pub(crate) fn hide() {
    if let Some((old, _)) = boards() {
        Kept::hide(STATE, &named(&old));
    }
}

fn named(old: &[Board]) -> String {
    old.iter().map(|b| b.product.trim()).collect::<Vec<_>>().join(" | ")
}

pub(crate) fn hidden() -> bool {
    boards().is_some_and(|(old, _)| Kept::load(STATE).hidden.is_some_and(|h| h == named(&old)))
}

pub(crate) fn note_cleaned(n: usize) {
    Kept::note_cleaned(STATE, n);
}

pub(crate) fn cleaned_lately() -> usize {
    Kept::cleaned_lately(STATE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leftovers::Device;

    const DAY: u64 = 24 * 60 * MINUTE;
    /// the last start on the old board, and the first on the present one
    const LAST: u64 = 1000 * DAY;
    const MOVED: u64 = LAST + 9 * DAY;
    const TODAY: u64 = LAST + 60 * DAY;

    fn board(product: &str, last: u64) -> Board {
        Board { product: product.into(), name: product.into(), last }
    }

    struct Pc(Facts);

    impl Pc {
        fn device(mut self, id: &str, class: &str, infs: &[&str], present: bool, first: u64, last: u64, parent: &str) -> Pc {
            // the hardware ID is the instance ID without its last part
            let hardware = id.rsplit_once('\\').unwrap().0.to_lowercase();
            self.0.devices.push(KnownDevice { id: id.into(), name: format!("Device {}", self.0.devices.len()), class: class.into(), ids: vec![hardware], present, infs: infs.iter().map(|i| i.to_string()).collect(), ..Default::default() });
            self.0.seen.insert(id.into(), Seen { first, last, parent: parent.into() });
            self
        }

        fn old(self, id: &str, class: &str, infs: &[&str]) -> Pc {
            self.device(id, class, infs, false, 900 * DAY, LAST + MINUTE / 2, "")
        }

        fn here(self, id: &str, class: &str, infs: &[&str]) -> Pc {
            self.device(id, class, infs, true, MOVED, TODAY, "")
        }

        fn package(mut self, inf: &str, name: &str, class: &str) -> Pc {
            self.0.packages.push(Package { inf: inf.into(), name: name.into(), provider: "Sample".into(), class: class.into(), ..Default::default() });
            self
        }

        fn listed(&self) -> Vec<String> {
            self.listed_with(&|_| DriverUse::default())
        }

        fn listed_with(&self, used: &dyn Fn(&Package) -> DriverUse) -> Vec<String> {
            look_at(&self.0, used).map(|l| l.items.into_iter().map(|i| i.path).collect()).unwrap_or_default()
        }
    }

    const SYSTEM: &str = "{4d36e97d-e325-11ce-bfc1-08002be10318}";
    const NET: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";
    const MEDIA: &str = "{4d36e96c-e325-11ce-bfc1-08002be10318}";
    const SOFTWARE: &str = "{5c4c3332-344d-483c-8739-259e934c9cc8}";

    const SMBUS: &str = r"PCI\VEN_8086&DEV_7AA3&SUBSYS_86941043&REV_11\3&11583659&0&FC";
    const LAN: &str = r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\4&1";
    const MANAGER: &str = r"ACPI\INTC10A0\1";
    const AUDIO: &str = r"PCI\VEN_8086&DEV_7AD0&SUBSYS_87FB1043&REV_11\3&1";
    const CODEC: &str = r"HDAUDIO\FUNC_01&VEN_10EC&DEV_0897&SUBSYS_104387FB&REV_1004\4&1";
    const PART: &str = r"SWD\DRIVERENUM\HSA&1";

    /// A Windows that moved from an Intel board (the 13900KS's device IDs) to one of AMD's.
    fn moved() -> Pc {
        let f = Facts { old: vec![board("ROG STRIX Z690-A GAMING WIFI D4", LAST)], now: board("B850MPOWER (MS-7E83)", TODAY), installed: 800 * DAY, devices: vec![], seen: HashMap::new(), packages: vec![] };
        let mut pc = Pc(f);
        for n in 0..6 {
            pc = pc.here(&format!(r"PCI\VEN_1022&DEV_14D{n}&SUBSYS_7E831462&REV_00\3&2&0&{n}"), "System", &["machine.inf"]);
        }
        pc.here(r"PCI\VEN_10EC&DEV_8125&SUBSYS_7E831462&REV_05\4&9", "Net", &["oem90.inf"])
            .package("oem90.inf", "rt640x64.inf", NET)
            .old(SMBUS, "System", &["oem27.inf"])
            .package("oem27.inf", "alderlakepch-ssystem.inf", SYSTEM)
            .old(LAN, "Net", &["oem31.inf"])
            .package("oem31.inf", "e2f.inf", NET)
            .old(MANAGER, "System", &["oem2.inf"])
            .package("oem2.inf", "ipf_acpi.inf", SYSTEM)
            .old(AUDIO, "System", &["hdaudbus.inf"])
            .device(CODEC, "MEDIA", &["oem40.inf", "oem41.inf"], false, 900 * DAY, LAST - 30 * DAY, AUDIO)
            .package("oem40.inf", "hdxasus.inf", MEDIA)
            .package("oem41.inf", "hdx_asusext_rtk.inf", "{e2f84ce7-8efa-411c-aa69-97454ca4cb57}")
            .device(PART, "SoftwareComponent", &["oem42.inf"], false, 900 * DAY, LAST - 30 * DAY, CODEC)
            .package("oem42.inf", "realtekhsa.inf", SOFTWARE)
    }

    const ALL: [&str; 6] = ["oem2.inf", "oem27.inf", "oem31.inf", "oem40.inf", "oem41.inf", "oem42.inf"];

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn the_old_boards_drivers_are_listed() {
        assert_eq!(sorted(moved().listed()), ALL);
        let l = look_at(&moved().0, &|_| DriverUse::default()).unwrap();
        assert_eq!(l.state, OldBoard { boards: vec!["ROG STRIX Z690-A GAMING WIFI D4".into()], now: "B850MPOWER (MS-7E83)".into() });
        assert!(l.items.iter().all(|i| i.kind == "driver" && i.default_on && i.admin));
    }

    #[test]
    fn only_one_board_means_nothing() {
        let here = board("X870E VALKYRIE", TODAY);
        assert_eq!(before(vec![here.clone()], "X870E VALKYRIE"), None);
        // another entry of the same board (a firmware with a new ID), one whose name says nothing
        assert_eq!(before(vec![here.clone(), board("x870e valkyrie ", LAST), board("Default string", LAST), board("", LAST)], "X870E VALKYRIE"), None);
        // the board that is in isn't on record, isn't the last one, or has no name
        assert_eq!(before(vec![board("A", LAST)], "X870E VALKYRIE"), None);
        assert_eq!(before(vec![here.clone(), board("A", TODAY + DAY)], "X870E VALKYRIE"), None);
        assert_eq!(before(vec![board("Default string", TODAY), board("A", LAST)], "Default string"), None);
        // no time noted
        assert_eq!(before(vec![here.clone(), board("A", 0)], "X870E VALKYRIE"), None);
        let (old, now) = before(vec![board("A", LAST), here, board("B", LAST + DAY), board("a", 5)], "X870E VALKYRIE").unwrap();
        assert_eq!((old, now.product.as_str()), (vec![board("B", LAST + DAY), board("A", LAST)], "X870E VALKYRIE"));
    }

    #[test]
    fn what_the_window_calls_a_board() {
        for (system, product, want) in [
            ("System Product Name", "ROG STRIX Z690-A GAMING WIFI D4", "ROG STRIX Z690-A GAMING WIFI D4"),
            ("MS-7E83", "B850MPOWER (MS-7E83)", "B850MPOWER (MS-7E83)"),
            ("ROG Strix G513QY_G513QY", "G513QY", "ROG Strix G513QY_G513QY"),
            ("OptiPlex 7010", "0WN7Y6", "OptiPlex 7010 (0WN7Y6)"),
        ] {
            assert_eq!(shown(system, product), want);
        }
    }

    /// As on the 13900KS: a BIOS setting of the present board takes devices away, some time after the move.
    #[test]
    fn what_went_on_the_present_board_stays() {
        let id = r"PCI\VEN_1022&DEV_1649&SUBSYS_7E831462&REV_00\3&2&0&9";
        let pc = || moved().package("oem95.inf", "amdpsp.inf", SYSTEM);
        let with = |last: u64| pc().device(id, "System", &["oem95.inf"], false, MOVED, last, "").listed();
        assert!(!with(MOVED + MINUTE).contains(&"oem95.inf".into()));
        assert!(!with(TODAY - DAY).contains(&"oem95.inf".into()));
        // or went long before the old board did: it was no longer that board's either, as far as anyone can tell
        assert!(!with(LAST - 30 * DAY).contains(&"oem95.inf".into()));
        assert!(with(LAST + 3 * DAY).contains(&"oem95.inf".into()));
    }

    /// As the 13900KS's root port #13, which a BIOS setting of the old board took away months before it went.
    #[test]
    fn what_the_old_board_had_switched_off_goes_with_it() {
        let root = r"PCI\VEN_8086&DEV_7AB4&SUBSYS_86941043&REV_11\3&1";
        let pc = |id: &str| moved().device(id, "System", &["oem27.inf", "oem96.inf"], false, 1, LAST - 200 * DAY, "").package("oem96.inf", "pch.inf", SYSTEM);
        let l = pc(root).listed();
        assert!(l.contains(&"oem27.inf".into()) && l.contains(&"oem96.inf".into()), "{l:?}");
        // a card with a number of its own that was pulled out earlier is not the board's, and keeps its driver
        for id in [r"PCI\VEN_8086&DEV_7AB4&SUBSYS_00018086&REV_11\3&1", r"PCI\VEN_8086&DEV_7AB4&SUBSYS_00000000&REV_11\3&1", r"ACPI\INTC1099\2"] {
            let l = pc(id).listed();
            assert!(!l.contains(&"oem27.inf".into()) && !l.contains(&"oem96.inf".into()) && l.len() == ALL.len() - 1, "{id}: {l:?}");
        }
        // nor is anything known by a number the present board has as well
        let l = pc(root).here(r"PCI\VEN_8086&DEV_0001&SUBSYS_86941043&REV_11\3&1", "System", &["machine.inf"]).listed();
        assert!(!l.contains(&"oem27.inf".into()), "{l:?}");
    }

    /// The last start that Windows noted may be days before the move (Fast Startup, 8700G), but that tells
    /// only while the devices' first dates are the move's.
    #[test]
    fn how_long_the_old_board_was_in() {
        assert_eq!(times(&moved().0), [(LAST - 2 * MINUTE, MOVED - 2 * MINUTE)]);
        let short = [(LAST - 2 * MINUTE, LAST + 10 * MINUTE)];
        let mut pc = moved();
        pc.0.installed = MOVED + DAY;
        assert_eq!(times(&pc.0), short);
        pc.0.installed = u64::MAX;
        assert_eq!(times(&pc.0), short);
        // a few new devices are a card, not a board
        let mut pc = moved();
        pc.0.devices.retain(|d| !d.id.contains("DEV_14D") || d.id.contains("DEV_14D0"));
        assert_eq!(times(&pc.0), short);
        // two old boards: what was seen between them belongs to the later one only up to some minutes
        let mut pc = moved();
        pc.0.old.push(board("X", LAST - 50 * DAY));
        assert_eq!(times(&pc.0), [(LAST - 2 * MINUTE, MOVED - 2 * MINUTE), (LAST - 50 * DAY - 2 * MINUTE, LAST - 50 * DAY + 10 * MINUTE)]);
    }

    #[test]
    fn what_something_else_needs_stays() {
        let without = |pc: Pc, inf: &str| {
            let l = sorted(pc.listed());
            assert!(!l.contains(&inf.to_string()) && l.len() == ALL.len() - 1, "{inf}: {l:?}");
        };
        // a device that is in names it, or one that is only unplugged
        without(moved().here(r"PCI\VEN_8086&DEV_15F2&SUBSYS_1&REV_03\4&2", "Net", &["oem31.inf"]), "oem31.inf");
        without(moved().device(r"USB\VID_8087&PID_0033\5&1", "Net", &["oem31.inf"], false, 1, LAST, ""), "oem31.inf");
        // the same hardware is on the present board too, or the card came along
        without(moved().here(r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\6&7", "Net", &["netinbox.inf"]), "oem31.inf");
        // Windows needs it to start, it filters other devices, or its use couldn't be read
        for u in [DriverUse { boot: true, boot_own: true, ..Default::default() }, DriverUse { filter: true, ..Default::default() }, DriverUse { unsure: true, ..Default::default() }] {
            let l = moved().listed_with(&|p| if p.inf == "oem27.inf" { u.clone() } else { DriverUse::default() });
            assert!(!l.contains(&"oem27.inf".into()) && l.len() == ALL.len() - 1, "{l:?}");
        }
        // that its devices run on Windows' own pci.sys holds no chipset package back
        assert_eq!(sorted(moved().listed_with(&|_| DriverUse { boot: true, ..Default::default() })), ALL);
        // a device only the registry knows of
        let other = |p: &Package| DriverUse { devices: if p.inf == "oem2.inf" { vec![Device { id: r"ROOT\SYSTEM\0001".into(), name: "x".into() }] } else { vec![] }, ..Default::default() };
        assert!(!moved().listed_with(&other).contains(&"oem2.inf".into()));
    }

    #[test]
    fn storage_firmware_microsofts_and_unknown_packages_stay() {
        let raid = r"PCI\VEN_8086&DEV_A77F&SUBSYS_86941043&REV_00\3&7";
        for class in KEPT_CLASSES.iter().chain(&[""]) {
            assert_eq!(sorted(moved().old(raid, "SCSIAdapter", &["oem50.inf"]).package("oem50.inf", "iastorvd.inf", class).listed()), ALL);
        }
        // not its record either once the package is gone
        assert_eq!(sorted(moved().old(raid, "SCSIAdapter", &["oem50.inf"]).listed()), ALL);
        let mut pc = moved();
        pc.0.packages[1].provider = "Microsoft".into();
        assert!(!pc.listed().contains(&"oem27.inf".into()));
        // one that no device names may be for a printer or a network component
        assert_eq!(sorted(moved().package("oem51.inf", "x.inf", SYSTEM).listed()), ALL);
    }

    #[test]
    fn graphics_cards_are_left_to_their_own_card() {
        let display = "{4d36e968-e325-11ce-bfc1-08002be10318}";
        let card = r"PCI\VEN_10DE&DEV_2805&SUBSYS_891D1043&REV_A1\4&5";
        let sound = r"HDAUDIO\FUNC_01&VEN_10DE&DEV_00A6&SUBSYS_1043891D&REV_1001\5&1";
        let pc = moved().old(card, "Display", &["oem60.inf"]).package("oem60.inf", "nv_dispi.inf", display);
        let pc = pc.device(sound, "MEDIA", &["oem61.inf"], false, 1, LAST, card).package("oem61.inf", "nvhda.inf", MEDIA);
        // the graphics of the old processor are nobody else's business
        let uhd = r"PCI\VEN_8086&DEV_4680&SUBSYS_86941043&REV_0C\3&10";
        let mut pc = pc.old(uhd, "Display", &["oem62.inf"]).package("oem62.inf", "iigd_dch.inf", display);
        pc.0.devices.last_mut().unwrap().name = "Intel(R) UHD Graphics 770".into();
        let l = pc.listed();
        assert!(l.contains(&"oem62.inf".into()) && !l.contains(&"oem60.inf".into()) && !l.contains(&"oem61.inf".into()), "{l:?}");
    }

    /// Both boards have the same sound controller, as AMD's do: the chip on it is the old board's all the same.
    #[test]
    fn a_sound_chip_on_a_controller_both_boards_have() {
        let hda = r"PCI\VEN_1022&DEV_15E3&SUBSYS_1&REV_00\4&1";
        let chip = |vendor: &str, last: u64| {
            let id = format!(r"HDAUDIO\FUNC_01&VEN_{vendor}&DEV_0B00&SUBSYS_10438799&REV_1001\5&1");
            moved().here(hda, "System", &["hdaudbus.inf"]).device(&id, "MEDIA", &["oem70.inf"], false, 1, last, hda).package("oem70.inf", "hdx.inf", MEDIA).listed().contains(&"oem70.inf".to_string())
        };
        assert!(chip("10EC", LAST + 1) && !chip("10EC", TODAY - DAY));
        // a processor's graphics have a sound chip there as well
        assert!(!chip("1002", LAST + 1));
    }

    #[test]
    fn a_record_without_its_package_is_listed_by_itself() {
        let id = r"PCI\VEN_8086&DEV_7AE8&SUBSYS_86941043&REV_11\3&5";
        let l = moved().old(id, "System", &["oem80.inf"]).listed();
        assert!(l.len() == ALL.len() + 1 && l.last().unwrap() == id, "{l:?}");
        // on a driver of Windows' own there is nothing Windows Update would bring back
        assert_eq!(sorted(moved().old(id, "System", &["machine.inf"]).listed()), ALL);
        assert_eq!(record_shown(&moved().0.devices[8]).split_once(" (").unwrap().1, r"PCI\VEN_8086&DEV_15F3)");
    }

    #[test]
    fn asked_again_right_before_it_goes() {
        let none = |_: &Package| DriverUse::default();
        let out = |_: &str| false;
        let pc = moved();
        let (p, ids) = still_free(&pc.0, "OEM40.inf", &none, &out).unwrap();
        assert_eq!((p.inf.as_str(), ids), ("oem40.inf", vec![CODEC.to_string()]));
        // an extension's device went with the driver before it: nothing names it any more, and it goes
        let mut later = moved();
        later.0.devices.retain(|d| d.id != CODEC);
        assert!(still_free(&later.0, "oem41.inf", &none, &out).is_some_and(|(_, ids)| ids.is_empty()));
        // the device tree or the list says that a device is in
        assert!(still_free(&pc.0, "oem40.inf", &none, &|id| id == CODEC).is_none());
        let mut back = moved();
        back.0.devices.iter_mut().filter(|d| d.id == CODEC).for_each(|d| d.present = true);
        assert!(still_free(&back.0, "oem40.inf", &none, &out).is_none());
        // a device that only the registry names with it
        let known = |_: &Package| DriverUse { devices: vec![Device { id: LAN.into(), name: "x".into() }], ..Default::default() };
        assert_eq!(still_free(&pc.0, "oem40.inf", &known, &out).unwrap().1, [CODEC, LAN]);
        assert!(still_free(&pc.0, "oem40.inf", &known, &|id| id == LAN).is_none());
        assert!(still_free(&pc.0, "oem40.inf", &|_| DriverUse { boot_own: true, ..Default::default() }, &out).is_none());
        assert!(still_free(&pc.0, "oem99.inf", &none, &out).is_none());
    }

    #[test]
    fn a_package_by_its_devices_names() {
        let d = |n: &str| KnownDevice { name: n.into(), ..Default::default() };
        let all = ["A", "B", "A", "", "C", "D"].map(d);
        let p = Package { name: "x.inf".into(), ..Default::default() };
        let show = |n: usize| package_shown(&p, &all.iter().take(n).collect::<Vec<_>>());
        assert_eq!([show(0), show(1), show(5), show(6)], ["x.inf", "A (x.inf)", "A, B, C (x.inf)", "A, B, C, … (x.inf)"]);
    }

    fn print(f: &Facts) {
        let gone = gone(f);
        println!("{} devices, {} looked at, {} the old board's, {} packages", f.devices.len(), f.seen.len(), gone.len(), f.packages.len());
        for p in &f.packages {
            let who = users(f, p);
            if who.iter().any(|d| gone.contains(d.id.as_str())) {
                let u = leftovers::driver_use(p);
                let stay: Vec<String> = who.iter().filter(|d| !gone.contains(d.id.as_str())).map(|d| format!("{}{}", record_shown(d), if d.present { "" } else { " (out)" })).collect();
                println!("  {} {} {} boot {} filter {} unsure {} | also named by {stay:?}", p.inf, p.name, p.class, u.boot_own, u.filter, u.unsure);
            }
        }
        match look_at(f, &leftovers::driver_use) {
            Some(l) => {
                println!("{:?}: {} items, {}", l.state, l.items.len(), util::fmt_size(l.items.iter().map(|i| i.size).sum()));
                for i in &l.items {
                    // a device's path is its instance ID, which names this one device
                    println!("  LISTED {} | {} | {} | {}", i.kind, if i.kind == "device" { "" } else { &i.path }, i.target, util::fmt_size(i.size));
                }
            }
            None => println!("nothing to list"),
        }
    }

    /// The boards this Windows has run on, and what the card would list; reads only:
    /// cargo test --lib live_old_board -- --exact oldboard::tests::live_old_board --ignored --nocapture
    #[test]
    #[ignore]
    fn live_old_board() {
        let t = std::time::Instant::now();
        println!("boards: {:?} in {:?}", boards(), t.elapsed());
        match facts() {
            Some(f) => print(&f),
            None => println!("no other board on record: no card"),
        }
        println!("{:?}", t.elapsed());
    }

    /// What would be listed if this PC's board were the old one: all that sits on its buses counts as gone in
    /// the lists that were read, except graphics cards and drives, which would come along. Reads only;
    /// nothing here can remove anything.
    /// cargo test --lib -- --exact oldboard::tests::live_old_board_as_if --ignored --nocapture
    #[test]
    #[ignore]
    fn live_old_board_as_if() {
        let t = std::time::Instant::now();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let config = hklm.open_subkey(r"SYSTEM\HardwareConfig\Current").unwrap();
        let last = u64::from_le_bytes(config.get_raw_value("LastUse").unwrap().bytes[..8].try_into().unwrap());
        let name: String = config.get_value("BaseBoardProduct").unwrap();
        let windows = hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        println!("LastUse {last}, InstallTime {:?}", windows.get_value::<u64, _>("InstallTime"));
        let mut devices = system::known_devices();
        let cards: HashSet<String> = oldgpu::cards(&devices).into_iter().map(String::from).collect();
        let seen: HashMap<String, Seen> = devices.iter().filter(|d| on_board(&d.id) || hangs_on(&d.id)).filter_map(|d| Some((d.id.clone(), seen(&d.id)?))).collect();
        // a storage controller with a number of its own is an SSD
        let number = |d: &KnownDevice| oldgpu::subsys(&d.id).is_some_and(|s| devices.iter().any(|x| x.class == "System" && oldgpu::subsys(&x.id) == Some(s)));
        let comes_along = |d: &KnownDevice| cards.contains(&d.id) || (d.class.eq_ignore_ascii_case("SCSIAdapter") && !number(d));
        let mut out: HashSet<String> = devices.iter().filter(|d| d.present && on_board(&d.id) && !comes_along(d)).map(|d| d.id.clone()).collect();
        loop {
            let more: Vec<String> = devices.iter().filter(|d| hangs_on(&d.id) && !out.contains(&d.id) && seen.get(&d.id).is_some_and(|s| out.contains(&s.parent))).map(|d| d.id.clone()).collect();
            if more.is_empty() {
                break;
            }
            out.extend(more);
        }
        devices.iter_mut().filter(|d| out.contains(&d.id)).for_each(|d| d.present = false);
        println!("{} devices would be gone", out.len());
        let f = Facts { old: vec![Board { product: name.clone(), name, last }], now: board("Stand-in", u64::MAX), installed: u64::MAX, devices, seen, packages: leftovers::packages() };
        print(&f);
        println!("{:?}", t.elapsed());
    }
}
