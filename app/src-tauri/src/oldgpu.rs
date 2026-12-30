//! The driver and programs of an NVIDIA graphics card that is no longer in the PC: a card of its own under
//! 卸载残留 (卸载软件 page), for what people use DDU for after a change of card.
//!
//! The maintainer asked for it on 2026-12-25, when an Arc B580 took the place of an RTX 4060 Ti in the
//! COLORFUL X870E. NVIDIA's driver, app and services were all still there: seven driver packages in
//! Windows' driver store, a service that started with Windows, two tasks and some 1.2 GB of files.
//!
//! `judge` decides from what `facts` read, and rather lists nothing than something still needed:
//! - Never on a laptop: many switch the NVIDIA chip off to save power, and then it looks taken out.
//! - Never while any device of NVIDIA's (PCI vendor 10DE) is present, with or without a driver, nor when
//!   Windows gave no list of devices or programs, or one in which no display device is present: every PC
//!   has one, and "present" reads as false when it can't be read, which would make a card in use look gone.
//!   Before a device's record is removed Windows is asked once more, in another way, whether it is there. A card that is only unplugged (in a Thunderbolt box) or switched off in
//!   the BIOS can't be told from one that was taken out: the card on the page says so.
//!
//! Two steps, each on the user's click. First NVIDIA's own uninstallers, one by one (`uninstall.rs`), for
//! the parts of its setup named in `PROGRAMS`: they know their services, tasks and files. When the ones
//! that must go first are gone, the driver packages NVIDIA left in the driver store are listed, and
//! `leftovers::clean` removes the ticked ones after a restore point: first the records of the devices that
//! are gone, then the package, without /force, so Windows refuses one that is still in use.
//!
//! The records of the card's own devices (`records`) are listed too, also when no package is left: they often
//! name a package that NVIDIA's uninstaller has deleted already, so no package leads to them, and Windows
//! Update installs the driver again for a record whose device isn't there (7700X, 2026-12-28).
//!
//! Only packages with one of the names in `ours` count, and only third-party ones (oem*.inf): Windows'
//! own nvmedisk, nvstor, nvraid and nvdimm start with "nv" too, and none of them is a graphics card's.
//! Unknown packages of NVIDIA's (USB devices, chipsets) stay. So do CUDA, Broadcast and the like: they
//! are programs the user chose. AMD's and Intel's old drivers aren't covered: nobody could try it yet.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::leftovers::{self, Device, DriverUse, Leftover, Package};
use crate::util::{self, log};
use crate::{apps, system};

/// The key of its `LeftoverSet`; the others' are hex numbers and "asus-orphans".
pub(crate) const KEY: &str = "old-gpu-nvidia";

/// NVIDIA's setup registers each of its parts under this product code and the part's name.
const SETUP: &str = "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_";
/// The parts that belong to a graphics card, and whether they have to go before the driver packages:
/// what needs the driver first, the driver last. PhysX and FrameView may stay: old games use PhysX
/// without a card of NVIDIA's too.
const PROGRAMS: &[(&str, bool)] =
    &[("Display.NvApp", true), ("Display.GFExperience", true), ("HDAudio.Driver", true), ("Display.Driver", true), ("FrameViewSdk", false), ("Display.PhysX", false)];

/// One of NVIDIA's programs, as the installed list has it (`uninstall::Target`).
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Program {
    pub key_name: String,
    pub scope: String,
    pub x86: bool,
    pub name: String,
    /// has to go before the driver packages are listed
    pub first: bool,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct OldCard {
    /// "NVIDIA GeForce RTX 4060 Ti"; "" when Windows has no record of it any more
    pub card: String,
    /// "programs": NVIDIA's own uninstallers come first; "drivers": its driver packages and the records of
    /// its devices are listed
    pub phase: &'static str,
    pub programs: Vec<Program>,
}

pub(crate) struct Look {
    pub(crate) state: OldCard,
    pub(crate) items: Vec<Leftover>,
}

struct Facts {
    laptop: bool,
    devices: Vec<system::KnownDevice>,
    /// Windows' list of installed programs could be read
    apps_read: bool,
    programs: Vec<Program>,
    packages: Vec<Package>,
}

/// A package of NVIDIA's graphics driver by its own INF: the display driver under its several names, the
/// card's sound, its power and USB-C controllers and the virtual sound card of its app, as they were on
/// the COLORFUL X870E (drivers 610.88 and 621.47, 2026-12-26).
fn ours(p: &Package) -> bool {
    let name = p.name.to_lowercase();
    p.provider.to_lowercase().starts_with("nvidia") && ((name.starts_with("nv_disp") && name.ends_with(".inf")) || ["nvhda.inf", "nvpcf.inf", "nvppc.inf", "nvvad.inf"].contains(&name.as_str()))
}

fn nvidia(d: &system::KnownDevice) -> bool {
    d.id.to_uppercase().contains("VEN_10DE")
}

/// Whether the PC certainly has no device of NVIDIA's.
fn none_present(devices: &[system::KnownDevice]) -> bool {
    let mut present = devices.iter().filter(|d| d.present);
    // a list without a present display device can't be right
    present.clone().any(|d| d.class.eq_ignore_ascii_case("Display")) && !present.any(nvidia)
}

fn judge(f: &Facts) -> Option<OldCard> {
    if f.laptop || !f.apps_read || !none_present(&f.devices) {
        return None;
    }
    let before = f.programs.iter().any(|p| p.first);
    if !before && !f.packages.iter().any(ours) && records(&f.devices).is_empty() {
        return None;
    }
    let mut names: Vec<&str> = vec![];
    for d in f.devices.iter().filter(|d| nvidia(d) && d.class.eq_ignore_ascii_case("Display") && !d.name.is_empty()) {
        if !names.contains(&d.name.as_str()) {
            names.push(&d.name);
        }
    }
    Some(OldCard { card: names.join(", "), phase: if before { "programs" } else { "drivers" }, programs: f.programs.clone() })
}

/// "SUBSYS_891D1043": the maker's number of the card, which every part of it on the PCI bus carries.
fn subsys(id: &str) -> Option<&str> {
    id.split(['&', '\\']).find(|p| p.starts_with("SUBSYS_"))
}

/// Windows' records of the card's own devices that aren't in the PC: the card, the parts beside it on the
/// PCI bus (sound, USB-C) and the sound device on top of them, which comes first because it sits below
/// one of those. NVIDIA's mainboard chips of old have no card's number and stay.
fn records(devices: &[system::KnownDevice]) -> Vec<&system::KnownDevice> {
    let gone = || devices.iter().filter(|d| !d.present);
    let on_pci = |d: &&system::KnownDevice| d.id.starts_with(r"PCI\VEN_10DE&");
    let cards: Vec<&str> = gone().filter(on_pci).filter(|d| d.class.eq_ignore_ascii_case("Display")).filter_map(|d| subsys(&d.id)).collect();
    let sound = gone().filter(|d| d.id.starts_with(r"HDAUDIO\") && d.id.contains("&VEN_10DE&"));
    sound.chain(gone().filter(on_pci).filter(|d| d.class.eq_ignore_ascii_case("Display") || subsys(&d.id).is_some_and(|s| cards.contains(&s)))).collect()
}

/// "NVIDIA GeForce RTX 4060 Ti (PCI\VEN_10DE&DEV_2805)": without the numbers of this one card.
fn record_shown(d: &system::KnownDevice) -> String {
    let kind: Vec<&str> = d.id.split('\\').nth(1).unwrap_or("").split('&').filter(|p| p.starts_with("VEN_") || p.starts_with("DEV_")).collect();
    let id = format!(r"{}\{}", d.id.split('\\').next().unwrap_or(""), kind.join("&"));
    if d.name.is_empty() { id } else { format!("{} ({id})", d.name) }
}

/// The virtual sound card of NVIDIA's app (nvvad.inf), by its hardware ID. It is made by software and so
/// stays when the card is taken out.
fn virtual_sound(hardware_id: &str, instance: &str) -> bool {
    hardware_id.eq_ignore_ascii_case(r"USB\VID_0955&PID_9000") && instance.to_uppercase().starts_with(r"ROOT\")
}

/// Whether a device with a problem is only what the card that was taken out left, and goes with the card
/// under 卸载残留. NVIDIA's uninstaller switches the virtual sound card's service off and leaves the
/// device: Windows then reports code 32, and the overview sent the owner to look for a driver (7700X,
/// 2026-12-28).
pub(crate) fn left_behind(hardware_id: &str, instance: &str) -> bool {
    // while only the card's records are left, nothing under 卸载残留 takes that device along
    let goes = |l: &Look| l.state.phase == "programs" || l.items.iter().any(|x| x.kind == "driver");
    virtual_sound(hardware_id, instance) && look().is_some_and(|l| goes(&l) && !hidden(&l.state.card))
}

/// Whether a package may go: NVIDIA's, and nothing in the PC uses it. A software-made device (the app's
/// virtual sound card, `ROOT\…`) counts as part of the package.
fn may_go(p: &Package, u: &DriverUse, present: &HashSet<String>) -> bool {
    let free = |id: &str| !present.contains(id) || id.starts_with(r"ROOT\");
    ours(p) && leftovers::is_oem_inf(&p.inf) && !(u.boot || u.filter || u.net || u.unsure) && u.devices.iter().all(|d| free(&d.id.to_uppercase()))
}

fn programs(all: &[apps::InstalledApp]) -> Vec<Program> {
    let part = |a: &&apps::InstalledApp, name: &str| a.removable && a.key_name.strip_prefix(SETUP).is_some_and(|p| p.eq_ignore_ascii_case(name));
    PROGRAMS
        .iter()
        .flat_map(|(name, first)| all.iter().filter(move |a| part(a, name)).map(move |a| Program { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86, name: a.name.clone(), first: *first }))
        .collect()
}

/// None at once on a laptop and where a card of NVIDIA's is: the rest takes longer to read, and every look
/// for leftovers would pay for it.
fn facts() -> Option<Facts> {
    let laptop = crate::hw::is_laptop();
    if laptop {
        return None;
    }
    let devices = system::known_devices();
    if !none_present(&devices) {
        return None;
    }
    let all = apps::installed_apps();
    Some(Facts { laptop, devices, apps_read: !all.is_empty(), programs: programs(&all), packages: leftovers::packages() })
}

/// The packages that may go now, with what uses them.
fn removable(f: &Facts) -> Vec<(&Package, DriverUse)> {
    let present: HashSet<String> = f.devices.iter().filter(|d| d.present).map(|d| d.id.to_uppercase()).collect();
    f.packages.iter().filter(|p| ours(p)).map(|p| (p, leftovers::driver_use(p))).filter(|(p, u)| may_go(p, u, &present)).collect()
}

pub(crate) fn look() -> Option<Look> {
    let f = facts()?;
    let state = judge(&f)?;
    let items: Vec<Leftover> = if state.phase == "drivers" {
        let store = PathBuf::from(util::windir()).join(r"System32\DriverStore\FileRepository");
        let item = |(p, u): &(&Package, DriverUse)| {
            let (size, files) = util::dir_size(&store.join(&p.key));
            Leftover { size, files, ..leftovers::item("driver", &p.inf, &leftovers::driver_shown(p, u), true) }
        };
        let record = |d: &system::KnownDevice| leftovers::item("device", &d.id, &record_shown(d), true);
        removable(&f).iter().map(item).chain(records(&f.devices).into_iter().map(record)).collect()
    } else {
        vec![]
    };
    (state.phase == "programs" || !items.is_empty()).then_some(Look { state, items })
}

/// The first of a package's devices that is in the PC (`there`); software-made ones go with the package.
fn in_the_pc<'a>(devices: &'a [Device], there: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    devices.iter().map(|d| d.id.as_str()).find(|id| !id.to_uppercase().starts_with(r"ROOT\") && there(id))
}

/// Remove one of the packages `look` lists. Everything is looked at again first. Also says whether Windows
/// wants a restart.
pub(crate) fn remove(inf: &str) -> (bool, Result<(), String>) {
    let in_use = || tr!("现在有别的设备在用这个驱动，没有删除");
    let Some(f) = facts().filter(|f| judge(f).is_some_and(|s| s.phase == "drivers")) else { return (false, Err(in_use())) };
    let Some((p, u)) = removable(&f).into_iter().find(|(p, _)| p.inf.eq_ignore_ascii_case(inf)) else { return (false, Err(in_use())) };
    // asked again, of Windows' device tree instead of the list: it finds only devices that are there.
    // /remove-device would take a card in use, and nothing of pnputil's stops it
    if let Some(id) = in_the_pc(&u.devices, &system::is_there) {
        log(&format!("old graphics card: {} stays, {id} is in the PC", p.inf));
        return (false, Err(in_use()));
    }
    let mut reboot = false;
    let mut run = |args: &[&str]| leftovers::pnputil(args).map(|r| reboot |= r);
    // the devices' records first: Windows keeps a package that one of them names, present or not
    let gone = u.devices.iter().try_for_each(|d| {
        if in_the_pc(std::slice::from_ref(d), &system::is_there).is_some() { Err(in_use()) } else { run(&["/remove-device", &d.id]) }
    });
    let done = gone.and_then(|_| run(&["/delete-driver", &p.inf]));
    (reboot, done)
}

/// Whether the record of a device may go now: Some(false) when it went already (with its package just
/// before), None when it has to stay. `there` asks Windows' device tree, see `remove`.
fn record_goes(devices: &[system::KnownDevice], id: &str, there: &dyn Fn(&str) -> bool) -> Option<bool> {
    if !none_present(devices) {
        return None;
    }
    if !devices.iter().any(|d| d.id == id) {
        return Some(false);
    }
    (records(devices).iter().any(|d| d.id == id) && !there(id)).then_some(true)
}

/// Remove the record of one of the card's devices (`look` lists its instance ID). Everything is looked at
/// again first. Also says whether Windows wants a restart.
pub(crate) fn remove_record(id: &str) -> (bool, Result<(), String>) {
    match if crate::hw::is_laptop() { None } else { record_goes(&system::known_devices(), id, &system::is_there) } {
        Some(true) => {}
        Some(false) => return (false, Ok(())),
        None => {
            log(&format!("old graphics card: the record of {id} stays, the device may be in the PC"));
            return (false, Err(tr!("这个设备可能还在电脑里，没有删除它的记录")));
        }
    }
    match leftovers::pnputil(&["/remove-device", id]) {
        Ok(reboot) => (reboot, Ok(())),
        Err(e) => (false, Err(e)),
    }
}

// ------------------------------------------------------------------ what the user did with the card

#[derive(Serialize, Deserialize, Default)]
struct Kept {
    /// 不用了 was clicked for this card (its name)
    #[serde(default)]
    hidden: Option<String>,
    /// packages and records removed so far, and when last ("2026-12-26 02:05")
    #[serde(default)]
    cleaned: usize,
    #[serde(default)]
    when: String,
}

fn file() -> Option<PathBuf> {
    util::private_dir().map(|d| d.join("old-gpu.json"))
}

fn load() -> Kept {
    file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change(f: impl FnOnce(&mut Kept)) {
    let mut k = load();
    f(&mut k);
    let saved = file().map(|p| util::write_atomic(&p, serde_json::to_string_pretty(&k).unwrap_or_default()));
    if let Some(Err(e)) = saved {
        log(&format!("old graphics card: the state wasn't saved: {e}"));
    }
}

/// 不用了: this card isn't mentioned again; another one that is taken out later is.
pub(crate) fn hide() {
    let card = facts().and_then(|f| judge(&f)).map(|s| s.card).unwrap_or_default();
    change(|k| k.hidden = Some(card));
}

/// `card` is "" once NVIDIA's uninstaller took the device's record along: then it is still the same one.
pub(crate) fn hidden(card: &str) -> bool {
    load().hidden.is_some_and(|h| h == card || card.is_empty())
}

pub(crate) fn note_cleaned(n: usize) {
    change(|k| {
        k.cleaned += n;
        k.when = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
    });
}

/// How many packages and records went within the last day: the card says so even when nothing is left to list.
pub(crate) fn cleaned_lately() -> usize {
    let k = load();
    let day_ago = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d %H:%M").to_string();
    if k.when >= day_ago { k.cleaned } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, class: &str, name: &str, present: bool) -> system::KnownDevice {
        system::KnownDevice { id: id.into(), class: class.into(), name: name.into(), present, ..Default::default() }
    }

    fn package(inf: &str, name: &str, provider: &str) -> Package {
        Package { inf: inf.into(), name: name.into(), provider: provider.into(), ..Default::default() }
    }

    /// The device as Windows had it on the 7700X (2026-12-28), and a USB device of NVIDIA's, which is real.
    #[test]
    fn only_the_virtual_sound_card_is_left_behind() {
        assert!(virtual_sound(r"USB\VID_0955&PID_9000", r"ROOT\UNNAMED_DEVICE\0000"));
        assert!(!virtual_sound(r"USB\VID_0955&PID_9000", r"USB\VID_0955&PID_9000\5&1&0&1"));
        assert!(!virtual_sound(r"USB\VID_0955&PID_7321", r"ROOT\UNNAMED_DEVICE\0000"));
        assert!(!virtual_sound("", r"ROOT\UNNAMED_DEVICE\0000"));
    }

    fn driver() -> Program {
        Program { key_name: format!("{SETUP}Display.Driver"), scope: "machine".into(), name: "NVIDIA Graphics Driver 621.47".into(), first: true, ..Default::default() }
    }

    /// The COLORFUL X870E on 2026-12-26: the RTX 4060 Ti is out, an Arc B580 in.
    fn swapped() -> Facts {
        Facts {
            laptop: false,
            devices: vec![
                device(r"PCI\VEN_10DE&DEV_2805&SUBSYS_891D1043&REV_A1\4&1", "Display", "NVIDIA GeForce RTX 4060 Ti", false),
                device(r"HDAUDIO\FUNC_01&VEN_10DE&DEV_00A6\5&1", "MEDIA", "NVIDIA High Definition Audio", false),
                device(r"PCI\VEN_8086&DEV_E20B&SUBSYS_60201849&REV_00\6&1", "Display", "Intel(R) Arc(TM) B580 Graphics", true),
            ],
            apps_read: true,
            programs: vec![driver()],
            packages: vec![package("oem29.inf", "nv_dispi.inf", "NVIDIA"), package("oem72.inf", "iigd_dch_d.inf", "Intel Corporation")],
        }
    }

    #[test]
    fn uninstallers_first_then_the_packages() {
        let s = judge(&swapped()).unwrap();
        assert_eq!((s.card.as_str(), s.phase), ("NVIDIA GeForce RTX 4060 Ti", "programs"));
        let s = judge(&Facts { programs: vec![], ..swapped() }).unwrap();
        assert_eq!(s.phase, "drivers");
        // PhysX alone may stay: it holds nothing up, and is no reason for a card by itself
        let physx = Program { first: false, ..driver() };
        assert_eq!(judge(&Facts { programs: vec![physx.clone()], ..swapped() }).unwrap().phase, "drivers");
        let nothing = |mut f: Facts| {
            f.devices.retain(|d| d.present);
            f
        };
        assert!(judge(&nothing(Facts { programs: vec![physx], packages: vec![], ..swapped() })).is_none());
        // only the records are left (7700X, 2026-12-30): they are a reason for the card too
        assert_eq!(judge(&Facts { programs: vec![], packages: vec![], ..swapped() }).unwrap(), OldCard { card: "NVIDIA GeForce RTX 4060 Ti".into(), phase: "drivers", programs: vec![] });
        // NVIDIA's uninstaller took the device's record along: the packages alone are enough
        let mut f = Facts { programs: vec![], ..swapped() };
        f.devices.retain(|d| d.present);
        assert_eq!(judge(&f).unwrap(), OldCard { phase: "drivers", ..Default::default() });
    }

    #[test]
    fn nothing_while_a_card_may_be_there() {
        assert!(judge(&Facts { laptop: true, ..swapped() }).is_none());
        assert!(judge(&Facts { devices: vec![], ..swapped() }).is_none());
        // whether devices are present couldn't be read: every one of them says no, a card in use as well
        let mut f = Facts { programs: vec![], ..swapped() };
        f.devices.iter_mut().for_each(|d| d.present = false);
        assert!(judge(&f).is_none());
        // no list of programs: that NVIDIA's driver program is gone isn't known
        assert!(judge(&Facts { programs: vec![], apps_read: false, ..swapped() }).is_none());
        // the card is in, but runs without its driver
        let mut f = swapped();
        f.devices.push(device(r"PCI\VEN_10DE&DEV_2F04\4&2", "Display", "Microsoft Basic Display Adapter", true));
        assert!(judge(&f).is_none());
        // another maker's package is none of its leftovers
        let mut f = Facts { programs: vec![], packages: vec![package("oem72.inf", "iigd_dch_d.inf", "Intel Corporation")], ..swapped() };
        f.devices.retain(|d| d.present);
        assert!(judge(&f).is_none());
    }

    /// The records as they were on the 7700X (2026-12-30), whose own graphics chip is AMD's, in Windows' order.
    #[test]
    fn the_cards_records_the_sound_device_first() {
        let mut all = vec![
            device(r"PCI\VEN_10DE&DEV_22BD&SUBSYS_891D1043&REV_A1\4&1", "System", "High Definition Audio Controller", false),
            device(r"PCI\VEN_10DE&DEV_2805&SUBSYS_891D1043&REV_A1\4&0", "Display", "NVIDIA GeForce RTX 4060 Ti", false),
            device(r"HDAUDIO\FUNC_01&VEN_10DE&DEV_00A6&SUBSYS_1043891D&REV_1001\5&1", "MEDIA", "NVIDIA High Definition Audio", false),
            device(r"SWD\MMDEVAPI\{0.0.0.00000000}", "AudioEndpoint", "Monitor (NVIDIA High Definition Audio)", false),
            device(r"PCI\VEN_1002&DEV_164E&SUBSYS_88771043&REV_C1\4&2", "Display", "AMD Radeon(TM) Graphics", true),
            device(r"HDAUDIO\FUNC_01&VEN_1002&DEV_AA01&SUBSYS_00AA0100&REV_1008\5&2", "MEDIA", "AMD High Definition Audio Device", false),
            // NVIDIA's chips on mainboards of 2008, and something without a card's number
            device(r"PCI\VEN_10DE&DEV_0AA2&SUBSYS_82E71043&REV_B1\3&1", "System", "NVIDIA nForce System Management Controller", false),
            device(r"PCI\VEN_10DE&DEV_1ADB\4&3", "USB", "NVIDIA USB Type-C", false),
        ];
        let shown = |all: &[system::KnownDevice]| records(all).into_iter().map(record_shown).collect::<Vec<_>>();
        assert_eq!(shown(&all), [
            r"NVIDIA High Definition Audio (HDAUDIO\VEN_10DE&DEV_00A6)",
            r"High Definition Audio Controller (PCI\VEN_10DE&DEV_22BD)",
            r"NVIDIA GeForce RTX 4060 Ti (PCI\VEN_10DE&DEV_2805)",
        ]);
        // a device that is there is never among them, and without its card a part of it isn't known as one
        all[1].present = true;
        assert_eq!(shown(&all), [r"NVIDIA High Definition Audio (HDAUDIO\VEN_10DE&DEV_00A6)"]);
        assert!(!none_present(&all));
        assert_eq!(record_shown(&device(r"PCI\VEN_10DE&DEV_2805&SUBSYS_891D1043&REV_A1\4&0", "Display", "", false)), r"PCI\VEN_10DE&DEV_2805");
    }

    #[test]
    fn a_record_goes_only_while_its_device_is_out() {
        let mut all = swapped().devices;
        let (card, intel) = (all[0].id.clone(), all[2].id.clone());
        assert_eq!(record_goes(&all, &card, &|_| false), Some(true));
        // the device tree finds it, or it isn't one of the card's
        assert_eq!(record_goes(&all, &card, &|_| true), None);
        assert_eq!(record_goes(&all, &intel, &|_| false), None);
        assert_eq!(record_goes(&all, r"PCI\VEN_10DE&DEV_2805\GONE", &|_| false), Some(false));
        // no device list, or a card is back in: nothing goes, not even what isn't in the list
        assert_eq!(record_goes(&[], &card, &|_| false), None);
        all[0].present = true;
        let sound = all[1].id.clone();
        for id in [card.as_str(), sound.as_str(), "GONE"] {
            assert_eq!(record_goes(&all, id, &|_| false), None);
        }
    }

    #[test]
    fn only_the_cards_own_packages_go() {
        let uses = |ids: &[&str]| DriverUse { devices: ids.iter().map(|i| Device { id: i.to_string(), name: String::new() }).collect(), ..Default::default() };
        let present = HashSet::from([r"PCI\VEN_10DE&DEV_1\1".to_string(), r"ROOT\UNNAMED_DEVICE\0000".to_string()]);
        let disp = package("oem29.inf", "nv_dispi.inf", "NVIDIA");
        assert!(may_go(&disp, &uses(&[]), &present) && may_go(&disp, &uses(&[r"PCI\VEN_10DE&DEV_2805\4&1"]), &present));
        assert!(!may_go(&disp, &uses(&[r"PCI\VEN_10DE&DEV_2805\4&1", r"pci\ven_10de&dev_1\1"]), &present));
        assert!(may_go(&package("oem31.inf", "nvvad.inf", "NVIDIA"), &uses(&[r"ROOT\UNNAMED_DEVICE\0000"]), &present));
        for u in [DriverUse { boot: true, ..Default::default() }, DriverUse { filter: true, ..Default::default() }, DriverUse { net: true, ..Default::default() }, DriverUse { unsure: true, ..Default::default() }] {
            assert!(!may_go(&disp, &u, &present), "{u:?}");
        }
        // Windows' own drivers whose names start with "nv", other makers', and NVIDIA's that no card needs
        for p in [package("nvmedisk.inf", "nvmedisk.inf", "Microsoft"), package("oem5.inf", "nvstor.inf", "NVIDIA"), package("oem6.inf", "nv_dispi.inf", "Somebody"), package("nv_dispi.inf", "nv_dispi.inf", "NVIDIA"), package("oem7.inf", "nvusb.inf", "NVIDIA")] {
            assert!(!may_go(&p, &uses(&[]), &present), "{p:?}");
        }
    }

    /// One device that is there keeps the whole package, whatever the list said before.
    #[test]
    fn a_device_in_the_pc_stops_the_removal() {
        let d = |id: &str| Device { id: id.into(), name: String::new() };
        let all = [d(r"PCI\VEN_10DE&DEV_2805\4&1"), d(r"ROOT\UNNAMED_DEVICE\0000"), d(r"PCI\VEN_10DE&DEV_2F04\4&2")];
        assert_eq!(in_the_pc(&all, &|_| false), None);
        assert_eq!(in_the_pc(&all, &|id| id.contains("2F04")), Some(r"PCI\VEN_10DE&DEV_2F04\4&2"));
        assert_eq!(in_the_pc(&all[1..2], &|_| true), None);
    }

    /// What the card would show on this PC; reads only:
    /// cargo test --lib live_old_gpu -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_old_gpu() {
        let t = std::time::Instant::now();
        let devices = system::known_devices();
        println!("no device of NVIDIA's present: {}; records of a card that is out:", none_present(&devices));
        for d in records(&devices) {
            println!("  {} | {} | in the device tree {} | {:?}", record_shown(d), d.class, system::is_there(&d.id), d.infs);
        }
        let Some(f) = facts() else {
            println!("no card: a laptop, a device of NVIDIA's is there, or no device list ({:?})", t.elapsed());
            return;
        };
        println!("{} devices, programs read {}, {} packages, read in {:?}", f.devices.len(), f.apps_read, f.packages.len(), t.elapsed());
        for d in f.devices.iter().filter(|d| nvidia(d) || d.class.eq_ignore_ascii_case("Display")) {
            println!("  {} present {} in the device tree {}", d.name, d.present, system::is_there(&d.id));
        }
        println!("{:#?}", judge(&f));
        let present: HashSet<String> = f.devices.iter().filter(|d| d.present).map(|d| d.id.to_uppercase()).collect();
        for p in f.packages.iter().filter(|p| p.provider.to_lowercase().starts_with("nvidia")) {
            let u = leftovers::driver_use(p);
            println!("{} {} ours {} may go {} boot {} filter {} net {} unsure {} devices {:?}", p.inf, p.name, ours(p), may_go(p, &u, &present), u.boot, u.filter, u.net, u.unsure, u.devices);
        }
        match look() {
            Some(l) => println!("card: {} {} with {} items: {:?}", l.state.phase, l.state.card, l.items.len(), l.items.iter().map(|i| format!("{} {} {}", i.path, i.target, util::fmt_size(i.size))).collect::<Vec<_>>()),
            None => println!("no card"),
        }
        println!("all in {:?}", t.elapsed());
    }
}
