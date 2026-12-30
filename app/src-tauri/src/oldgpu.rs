//! What a graphics card that is no longer in the PC left behind, NVIDIA's, AMD's or Intel's: a card of its
//! own under 卸载残留 (卸载软件 page), for what people use DDU for after a change of card.
//!
//! The maintainer asked for it on 2026-12-25, when an Arc B580 took the place of an RTX 4060 Ti in the
//! COLORFUL X870E. NVIDIA's driver, app and services were all still there: seven driver packages in
//! Windows' driver store, a service that started with Windows, two tasks and some 1.2 GB of files. AMD's
//! and Intel's cards, and the folders, settings and tasks NVIDIA's uninstallers leave, came on 2026-12-30.
//!
//! `out` and `judge` decide from what `facts` read, and rather list nothing than something still needed:
//! - Never on a laptop: many switch the graphics chip off to save power, and then it looks taken out.
//! - Never while a card of that maker is present (for NVIDIA: any device of theirs), with or without a
//!   driver, nor when Windows gave no list of devices or programs, or one in which no display device is
//!   present: every PC has one, and "present" reads as false when it can't be read, which would make a card
//!   in use look gone. Before a device's record is removed Windows is asked once more, in another way,
//!   whether it is there. A card that is only unplugged (in a Thunderbolt box) or switched off in the BIOS
//!   can't be told from one that was taken out: the card on the page says so.
//! - AMD's and Intel's processors have graphics of their own, which use the same software and often the same
//!   driver package. While Windows knows any, present or switched off in the BIOS (`shared`), only the records
//!   of the card's own devices and the packages that nothing but the card used are listed (`removable`).
//!   Which is which tells the chip (`gpudb`), for older ones the name (`kind`: "RX 580", "Vega 8 Graphics");
//!   with a chip that neither tells, in the PC or remembered, nothing is listed.
//!
//! Two steps, each on the user's click. First the maker's own uninstallers, one by one (`uninstall.rs`),
//! for the programs named in `programs`: they know their services, tasks and files. When the ones that
//! must go first are gone, what they left is listed, and `leftovers::clean` removes what is ticked after a
//! restore point:
//! - The driver packages in the driver store: first the records of the devices that are gone, then the
//!   package, without /force, so Windows refuses one that is still in use. Only third-party ones (oem*.inf)
//!   with one of the names in `ours`, or of class Display: Windows' own nvmedisk, nvstor, nvraid and nvdimm
//!   start with "nv" too, and none of them is a graphics card's. Unknown packages (USB devices, chipsets) stay.
//! - The records of the card's own devices (`records`), also when no package is left: they often name a
//!   package that the maker's uninstaller has deleted already, so no package leads to them, and Windows
//!   Update installs the driver again for a record whose device isn't there (7700X, 2026-12-28).
//! - Folders, settings, tasks and services (`rest`), by names known to be the driver's or its app's
//!   (`PARTS`, `KEYS`): an unknown one stays, and so does a folder that holds it. PhysX and FrameView may
//!   stay installed; their uninstallers run from `Installer2`, so that stays with them (`Level`).
//!   For AMD and Intel only the shader caches: their other folders also serve chipset and processor tools.
//!
//! CUDA, Broadcast and the like are programs the user chose: while one is installed, nothing but the
//! shader caches is listed besides drivers and records.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::leftovers::{self, Device, DriverUse, Leftover, Package};
use crate::util::{self, log};
use crate::{apps, gpudb, system};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Maker {
    Nvidia,
    Amd,
    Intel,
}

impl Maker {
    pub(crate) const ALL: [Maker; 3] = [Maker::Nvidia, Maker::Amd, Maker::Intel];

    /// The key of its `LeftoverSet`; the others' are hex numbers and "asus-orphans".
    pub(crate) fn key(self) -> &'static str {
        match self {
            Maker::Nvidia => "old-gpu-nvidia",
            Maker::Amd => "old-gpu-amd",
            Maker::Intel => "old-gpu-intel",
        }
    }

    pub(crate) fn by_key(key: &str) -> Option<Maker> {
        Maker::ALL.into_iter().find(|m| m.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Maker::Nvidia => "NVIDIA",
            Maker::Amd => "AMD",
            Maker::Intel => "Intel",
        }
    }

    fn vendor(self) -> &'static str {
        match self {
            Maker::Nvidia => "VEN_10DE",
            Maker::Amd => "VEN_1002",
            Maker::Intel => "VEN_8086",
        }
    }
}

/// NVIDIA's setup registers each of its parts under this product code and the part's name.
const SETUP: &str = "{B2FE1952-0186-46C3-BAEC-A80AA35AC5B8}_";
/// The parts that belong to a graphics card, and whether they have to go before the driver packages:
/// what needs the driver first, the driver last. PhysX and FrameView may stay: old games use PhysX
/// without a card of NVIDIA's too.
const PROGRAMS: &[(&str, bool)] =
    &[("Display.NvApp", true), ("Display.GFExperience", true), ("HDAudio.Driver", true), ("Display.Driver", true), ("FrameViewSdk", false), ("Display.PhysX", false)];
/// The uninstall entry of AMD Software, driver and app in one (7700X, 26.12.1). "AMD Install Manager" stays:
/// it also updates the chipset package.
const AMD_SOFTWARE: &str = "AMD Catalyst Install Manager";
/// The uninstall entry of Intel's graphics driver setup (13900KS, 1.0.1254.0).
const INTEL_DRIVER: &str = "Intel(R) Graphics Software & Drivers";

/// One of the maker's programs, as the installed list has it (`uninstall::Target`).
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
    /// "NVIDIA", "AMD", "Intel"
    pub maker: &'static str,
    /// "NVIDIA GeForce RTX 4060 Ti"; "" when Windows has no record of it any more
    pub card: String,
    /// "programs": the maker's own uninstallers come first; "drivers": what they left is listed
    pub phase: &'static str,
    pub programs: Vec<Program>,
    /// graphics in the processor need the maker's software too, and maybe the same driver: only what is the
    /// card's alone is listed
    pub shared: bool,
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
    apps: Vec<apps::InstalledApp>,
    /// the key names of NVIDIA's uninstall entries, hidden ones too; None when they couldn't be read
    nvidia: Option<Vec<String>>,
    packages: Vec<Package>,
}

/// Windows' device class of graphics.
const DISPLAY_CLASS: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";

/// A package of the maker's graphics driver, by its own INF or its class. NVIDIA's: the display driver, whose name
/// is another one for each PC maker (nv_dispi.inf, nvgbi.inf on the AERO 15), the card's sound, its power and USB-C controllers and the virtual sound card of its app,
/// as they were on the COLORFUL X870E (drivers 610.88 and 621.47, 2026-12-26). AMD names the display driver
/// after each release (u0206915.inf), so its class tells; the others are what AMD Software put on the 7700X and
/// the 8700G (2026-12-30): sound, streaming sound, controller emulation, OpenCL, OpenGL, Vulkan, noise
/// suppression, crash defender and Windows support. The NPU's (kipudrv.inf) and the chipset's stay, and so do
/// amdsdw* and amdafd, which aren't known to be a card's alone.
fn ours(m: Maker, p: &Package) -> bool {
    let (name, provider) = (p.name.to_lowercase(), provider(p));
    let any = |l: &[&str]| l.contains(&name.as_str());
    match m {
        Maker::Nvidia => makes(m, &provider) && (p.class == DISPLAY_CLASS || (name.starts_with("nv_disp") && name.ends_with(".inf")) || any(&["nvhda.inf", "nvpcf.inf", "nvppc.inf", "nvvad.inf"])),
        Maker::Amd => {
            makes(m, &provider)
                && (p.class == DISPLAY_CLASS || name.starts_with("amdwin-u") || any(&["atihdwt6.inf", "amdsafd.inf", "amdxe.inf", "amdocl.inf", "amdogl.inf", "amdvlk.inf", "amdfdans.inf", "amdfendr.inf"]))
        }
        // a card's driver, not the one of older processors' graphics (iigd_dch.inf)
        Maker::Intel => makes(m, &provider) && ((p.class == DISPLAY_CLASS && name.starts_with("iigd_dch_d")) || any(&["intcdaud.inf"])),
    }
}

fn provider(p: &Package) -> String {
    p.provider.trim().to_lowercase()
}

fn makes(m: Maker, provider: &str) -> bool {
    match m {
        Maker::Nvidia => provider.starts_with("nvidia"),
        Maker::Amd => provider == "amd" || provider.starts_with("advanced micro devices"),
        Maker::Intel => provider.starts_with("intel"),
    }
}

fn of(m: Maker, d: &system::KnownDevice) -> bool {
    d.id.to_uppercase().contains(m.vendor())
}

fn display(d: &system::KnownDevice) -> bool {
    d.class.eq_ignore_ascii_case("Display")
}

/// "PCI\VEN_1002&DEV_7550&…" → 0x7550
fn chip_id(id: &str) -> Option<u16> {
    let at = id.find("DEV_")? + 4;
    u16::from_str_radix(id.get(at..at + 4)?, 16).ok()
}

/// "AMD Radeon RX 580 Series", "Radeon (TM) RX 480 Graphics", but not "AMD Radeon(TM) RX Vega 11 Graphics",
/// which is a processor's.
fn named_card(name: &str) -> bool {
    let mut words = name.split_whitespace().skip_while(|w| !w.eq_ignore_ascii_case("RX")).skip(1);
    words.next().is_some_and(|w| w.len() >= 3 && w.chars().take(3).all(|c| c.is_ascii_digit()))
}

/// "AMD Radeon(TM) Graphics", "AMD Radeon 780M Graphics", "AMD Radeon(TM) RX Vega 11 Graphics": the name ends
/// so. "Radeon (TM) Pro WX 7100 Graphics" and "Radeon RX Vega 64" are cards, whose names don't tell enough.
fn named_processor(name: &str) -> bool {
    let low = name.to_lowercase().replace("(tm)", " ").replace("(r)", " ");
    let words: Vec<&str> = low.split_whitespace().collect();
    match words.as_slice() {
        [.., "vega", n, "graphics"] => n.parse::<u32>().is_ok_and(|n| n <= 11),
        [.., "radeon", n, "graphics"] => n.len() == 4 && n.ends_with('m') && n[..3].chars().all(|c| c.is_ascii_digit()),
        [.., "radeon", "graphics"] => true,
        _ => false,
    }
}

/// Whether a display device is a card of its own (true) or graphics in a processor (false), by its chip or
/// its name; None when neither tells, such as an R9 or a Vega 56, which must not pass for the processor's.
fn kind(m: Maker, d: &system::KnownDevice) -> Option<bool> {
    let code = |v: u16| chip_id(&d.id).and_then(|c| gpudb::chip(v, c)).map(|c| c.code);
    match m {
        Maker::Nvidia => Some(true),
        Maker::Amd => match code(0x1002) {
            Some(c) => Some(c.starts_with("Navi")),
            None if named_card(&d.name) => Some(true),
            None => named_processor(&d.name).then_some(false),
        },
        // the list has Intel's cards only; "Arc B580" and "Arc Pro A60" are cards, "Arc 140V GPU" isn't
        Maker::Intel => {
            let letter = |w: &str| w.len() >= 3 && w.starts_with(['A', 'B']) && w[1..].chars().all(|c| c.is_ascii_digit());
            let card = code(0x8086).is_some() || (d.name.contains("Arc") && d.name.split_whitespace().any(letter));
            if card { Some(true) } else { d.name.starts_with("Intel").then_some(false) }
        }
    }
}

fn discrete(m: Maker, d: &system::KnownDevice) -> bool {
    kind(m, d) == Some(true)
}

/// A display device's name, from the chip list when it ran without the maker's driver ("Microsoft Basic
/// Display Adapter", what is remembered of a card whose driver went first); "" when that doesn't know it.
fn card_name(m: Maker, d: &system::KnownDevice) -> String {
    let low = d.name.to_lowercase();
    if ["nvidia", "amd", "radeon", "intel"].iter().any(|n| low.contains(n)) {
        return d.name.clone();
    }
    let vendor = u16::from_str_radix(&m.vendor()[4..], 16).unwrap_or(0);
    chip_id(&d.id).and_then(|c| gpudb::model(vendor, c)).map(|n| format!("{} {n}", m.name())).unwrap_or_default()
}

/// Whether the maker's card is certainly not in the PC: None when it may be, else whether graphics in the
/// processor may use the same driver. NVIDIA makes none for desktop PCs: any device of theirs counts as a card.
fn out(m: Maker, devices: &[system::KnownDevice]) -> Option<bool> {
    let present = || devices.iter().filter(|d| d.present);
    // a list without a present display device can't be right
    if !present().any(display) {
        return None;
    }
    let kinds: Vec<Option<bool>> = devices.iter().filter(|d| of(m, d) && display(d)).map(|d| kind(m, d)).collect();
    if kinds.contains(&None) {
        return None;
    }
    let shared = kinds.contains(&Some(false));
    // by its chip too: a card without its driver has no class
    let card = || present().any(|d| of(m, d) && discrete(m, d));
    let there = match m {
        Maker::Nvidia => present().any(|d| of(m, d)),
        _ if shared => card(),
        Maker::Amd => present().any(|d| of(m, d)),
        // an Intel board is full of Intel's devices
        Maker::Intel => card() || present().any(|d| of(m, d) && display(d)),
    };
    (!there).then_some(shared)
}

fn judge(m: Maker, f: &Facts) -> Option<OldCard> {
    if f.laptop || !f.apps_read {
        return None;
    }
    let shared = out(m, &f.devices)?;
    let cards: Vec<&system::KnownDevice> = f.devices.iter().filter(|d| of(m, d) && display(d) && !d.present && discrete(m, d)).collect();
    // AMD's and Intel's software also comes with a processor or a board: without a record of the card its
    // display driver has to be there (their uninstallers may take the record along, as NVIDIA's do)
    let driver = |p: &Package| ours(m, p) && p.class == DISPLAY_CLASS;
    if m != Maker::Nvidia && cards.is_empty() && (shared || !f.packages.iter().any(driver)) {
        return None;
    }
    let mut names: Vec<String> = vec![];
    for n in cards.iter().map(|d| card_name(m, d)) {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    let programs = if shared { vec![] } else { programs(m, &f.apps) };
    let phase = if programs.iter().any(|p| p.first) { "programs" } else { "drivers" };
    Some(OldCard { maker: m.name(), card: names.join(", "), phase, programs, shared })
}

/// "SUBSYS_891D1043": the maker's number of the card, which every part of it on the PCI bus carries. A PC maker
/// may give one number to the whole PC instead (`records`).
fn subsys(id: &str) -> Option<&str> {
    id.split(['&', '\\']).find(|p| p.starts_with("SUBSYS_"))
}

/// A part of a Radeon that carries AMD's number instead of the card's: 1478 / 1479 are its own PCIe switch,
/// AB40 is an RX 9070 XT's sound (8700G), AB28 an RX 6800M's; a processor's sound is 1640 or 1637.
fn radeon_part(id: &str) -> bool {
    matches!(chip_id(id), Some(0x1478 | 0x1479 | 0xAA00..=0xABFF))
}

/// Windows' records of the card's own devices that aren't in the PC: the card, the parts beside it on the
/// PCI bus (sound, USB-C) and the sound device on top of them, which comes first because it sits below one of
/// those, and a card's own switch last, which everything sits on. NVIDIA's mainboard chips of old have another number and stay. The sound device of a processor's graphics
/// looks like the card's, so with those it stays too.
/// Where the maker also makes processors, the number tells nothing once a device that is still in, or the
/// processor's graphics, has it as well: ASUS gave a whole laptop one number, the graphics and the sound of its
/// processor included (5980HX, 2026-12-30).
fn records(m: Maker, devices: &[system::KnownDevice]) -> Vec<&system::KnownDevice> {
    let gone = || devices.iter().filter(|d| !d.present && of(m, d));
    let on_pci = |d: &&system::KnownDevice| d.id.starts_with(r"PCI\");
    let card = |d: &system::KnownDevice| display(d) && discrete(m, d);
    let cards: Vec<&str> = gone().filter(on_pci).filter(|d| card(d)).filter_map(|d| subsys(&d.id)).collect();
    let whole_pc = |s: &str| m != Maker::Nvidia && devices.iter().any(|d| subsys(&d.id) == Some(s) && (d.present || (of(m, d) && display(d) && !discrete(m, d))));
    let part = |d: &system::KnownDevice| !display(d) && subsys(&d.id).is_some_and(|s| cards.contains(&s) && !whole_pc(s));
    let radeon = |d: &system::KnownDevice| m == Maker::Amd && !cards.is_empty() && radeon_part(&d.id);
    let sound = out(m, devices) == Some(false) && (m == Maker::Nvidia || !cards.is_empty());
    let sound = gone().filter(move |d| sound && d.id.starts_with(r"HDAUDIO\"));
    let mut all: Vec<&system::KnownDevice> = sound.chain(gone().filter(on_pci).filter(|d| card(d) || part(d) || radeon(d))).collect();
    all.sort_by_key(|d| match chip_id(&d.id) {
        Some(0x1479) if m == Maker::Amd => 1,
        Some(0x1478) if m == Maker::Amd => 2,
        _ => 0,
    });
    all
}

/// "NVIDIA GeForce RTX 4060 Ti (PCI\VEN_10DE&DEV_2805)": without the numbers of this one card.
fn record_shown(d: &system::KnownDevice) -> String {
    let kind: Vec<&str> = d.id.split('\\').nth(1).unwrap_or("").split('&').filter(|p| p.starts_with("VEN_") || p.starts_with("DEV_")).collect();
    let id = format!(r"{}\{}", d.id.split('\\').next().unwrap_or(""), kind.join("&"));
    let name = Maker::ALL.into_iter().find(|m| display(d) && of(*m, d)).map(|m| card_name(m, d)).unwrap_or_else(|| d.name.clone());
    if name.is_empty() { id } else { format!("{name} ({id})") }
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
    // only while something under 卸载残留 takes that device along
    let goes = |l: &Look| l.state.phase == "programs" || l.items.iter().any(|x| x.kind == "driver");
    virtual_sound(hardware_id, instance) && look(Maker::Nvidia).is_some_and(|l| goes(&l) && !hidden(Maker::Nvidia, &l.state.card))
}

/// Whether one of the maker's packages may go: nothing in the PC uses it. A software-made device (the app's
/// virtual sound card, `ROOT\…`) counts as part of the package.
fn may_go(p: &Package, u: &DriverUse, present: &HashSet<String>) -> bool {
    let free = |id: &str| !present.contains(id) || id.starts_with(r"ROOT\");
    leftovers::is_oem_inf(&p.inf) && !(u.boot || u.filter || u.net || u.unsure) && u.devices.iter().all(|d| free(&d.id.to_uppercase()))
}

fn programs(m: Maker, all: &[apps::InstalledApp]) -> Vec<Program> {
    let program = |a: &apps::InstalledApp, first: bool| Program { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86, name: a.name.clone(), first };
    let mine = |test: &dyn Fn(&apps::InstalledApp) -> bool| -> Vec<Program> { all.iter().filter(|a| a.removable && a.scope == "machine" && test(a)).map(|a| program(a, true)).collect() };
    match m {
        Maker::Nvidia => {
            let part = |a: &&apps::InstalledApp, name: &str| a.removable && a.key_name.strip_prefix(SETUP).is_some_and(|p| p.eq_ignore_ascii_case(name));
            PROGRAMS.iter().flat_map(|(name, first)| all.iter().filter(move |a| part(a, name)).map(move |a| program(a, *first))).collect()
        }
        Maker::Amd => mine(&|a| a.key_name.eq_ignore_ascii_case(AMD_SOFTWARE)),
        Maker::Intel => {
            // "Intel® Graphics Software", whose key changes with every version; the driver's setup comes last
            let app = |a: &apps::InstalledApp| a.name.starts_with("Intel") && a.name.trim_end().ends_with("Graphics Software") && a.publisher.to_lowercase().starts_with("intel");
            [mine(&app), mine(&|a| a.key_name.eq_ignore_ascii_case(INTEL_DRIVER))].concat()
        }
    }
}

/// None at once on a laptop and where every maker's card is in: the rest takes longer to read, and every look
/// for leftovers would pay for it.
fn facts(makers: &[Maker]) -> Option<Facts> {
    let laptop = crate::hw::is_laptop();
    if laptop {
        return None;
    }
    let devices = system::known_devices();
    if makers.iter().all(|m| out(*m, &devices).is_none()) {
        return None;
    }
    let apps = apps::installed_apps();
    Some(Facts { laptop, devices, apps_read: !apps.is_empty(), apps, nvidia: apps::publisher_entries("nvidia"), packages: leftovers::packages() })
}

/// The card's packages: the ones known by name or class, and the maker's others that a record of the card
/// names (an extension of its driver). A record of a Radeon's switch doesn't count, to be on the safe side: a
/// package for a bridge could be the chipset's. On the 8700G it is the card's (amdpcibridgeextension.inf names
/// only 1478 and 1479 and came with graphics drivers); it stays there as a harmless leftover.
fn packages(m: Maker, f: &Facts) -> Vec<&Package> {
    let named: HashSet<&str> = records(m, &f.devices).into_iter().filter(|d| m != Maker::Amd || !radeon_part(&d.id)).flat_map(|d| d.infs.iter().map(|i| i.as_str())).collect();
    f.packages.iter().filter(|p| ours(m, p) || (makes(m, &provider(p)) && named.contains(p.inf.to_lowercase().as_str()))).collect()
}

/// The devices that name a package, as their driver or as an extension of it, also ones that aren't in the PC.
/// `driver_use` sees only the driver.
fn users<'a>(f: &'a Facts, p: &Package) -> Vec<&'a system::KnownDevice> {
    f.devices.iter().filter(|d| d.infs.iter().any(|i| i.eq_ignore_ascii_case(&p.inf))).collect()
}

/// `may_go` for one package on this PC.
fn unused(f: &Facts, p: &Package, u: &DriverUse) -> bool {
    let present: HashSet<String> = f.devices.iter().filter(|d| d.present).map(|d| d.id.to_uppercase()).collect();
    may_go(p, u, &present) && users(f, p).iter().all(|d| !d.present || d.id.to_uppercase().starts_with(r"ROOT\"))
}

/// The card's packages, less those that may be the processor's graphics' too: Windows Update and AMD give an
/// old chip and a new card drivers of their own, a newer pair shares one (8700G). Only a package that records
/// of the card name and nothing else does is the card's alone, and AMD's support package with the same number
/// goes with its display driver ("u0206915.inf", "amdwin-u0206915.inf"; 7700X, 8700G).
fn own_packages(m: Maker, f: &Facts, shared: bool) -> Vec<&Package> {
    let mut all = packages(m, f);
    if shared {
        let records: HashSet<&str> = records(m, &f.devices).into_iter().map(|d| d.id.as_str()).collect();
        let alone = |p: &Package| {
            let users = users(f, p);
            !users.is_empty() && users.iter().all(|d| records.contains(d.id.as_str()))
        };
        let support: HashSet<String> = all.iter().filter(|p| p.class == DISPLAY_CLASS && alone(p)).map(|p| format!("amdwin-{}", p.name.to_lowercase())).collect();
        all.retain(|p| alone(p) || support.contains(&p.name.to_lowercase()));
    }
    all
}

/// The packages that may go now, with what uses them.
fn removable(m: Maker, f: &Facts, shared: bool) -> Vec<(&Package, DriverUse)> {
    own_packages(m, f, shared).into_iter().map(|p| (p, leftovers::driver_use(p))).filter(|(p, u)| unused(f, p, u)).collect()
}

/// What `m`'s card left, None when there is nothing or it may still be in.
pub(crate) fn look(m: Maker) -> Option<Look> {
    look_at(m, &facts(&[m])?)
}

/// `look` for every maker, with one reading of Windows' lists.
pub(crate) fn looks() -> Vec<(Maker, Option<Look>)> {
    let f = facts(&Maker::ALL);
    Maker::ALL.into_iter().map(|m| (m, f.as_ref().and_then(|f| look_at(m, f)))).collect()
}

fn look_at(m: Maker, f: &Facts) -> Option<Look> {
    let state = judge(m, f)?;
    let mut items: Vec<Leftover> = vec![];
    if state.phase == "drivers" {
        let store = PathBuf::from(util::windir()).join(r"System32\DriverStore\FileRepository");
        items.extend(removable(m, f, state.shared).iter().map(|(p, u)| {
            let (size, files) = util::dir_size(&store.join(&p.key));
            Leftover { size, files, ..leftovers::item("driver", &p.inf, &leftovers::driver_shown(p, u), true) }
        }));
        items.extend(records(m, &f.devices).into_iter().map(|d| leftovers::item("device", &d.id, &record_shown(d), true)));
        if !state.shared {
            items.extend(rest(m, f.nvidia.as_deref().map_or(Level::Other, level)));
        }
    }
    (state.phase == "programs" || items.iter().any(tells)).then_some(Look { state, items })
}

/// Whether an item shows that the maker's driver was here. Games bring some of NVIDIA's folders and settings
/// to PCs that never had a card of theirs (`PARTS_KEPT`), and then nothing is said.
fn tells(x: &Leftover) -> bool {
    let known = |n: &str| PARTS.contains(&n.to_lowercase().as_str()) || CACHES.contains(&n.to_lowercase().as_str());
    let path = Path::new(&x.path);
    match x.kind.as_str() {
        "key" => false,
        "folder" => path.file_name().is_some_and(|n| known(&n.to_string_lossy())) || names_in(path).is_some_and(|n| n.iter().any(|n| known(n))),
        _ => true,
    }
}

// ------------------------------------------------------------------ folders, settings, tasks, services

/// Which of NVIDIA's programs are left, which decides what of its folders and settings may go.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Level {
    /// none
    Free,
    /// PhysX or FrameView only: theirs stays, and `Installer2`, which their uninstallers run from
    Kept,
    /// something the user chose (Broadcast, CUDA, GeForce NOW …), or a part nobody knows
    Other,
}

/// From the key names of NVIDIA's uninstall entries, hidden ones too.
fn level(entries: &[String]) -> Level {
    let mut kept = false;
    for e in entries {
        match e.strip_prefix(SETUP) {
            // the setup itself, which has no uninstaller of its own
            Some("installer") => {}
            Some(p) if p.starts_with("Display.PhysX") || p.starts_with("FrameViewSdk") => kept = true,
            _ => return Level::Other,
        }
    }
    if kept { Level::Kept } else { Level::Free }
}

/// Folders of NVIDIA's driver and app inside its `NVIDIA Corporation` and `NVIDIA` folders, lower case, as they
/// are on the 13900KS with the card in and were on the 7700X after it was taken out (2026-12-30), and
/// GeForce Experience's, the app's predecessor.
const PARTS: &[&str] = &[
    "nvidia app", "nvidia overlay", "nvidia geforce experience", "geforce experience", "nvcontainer", "nvtelemetry", "nvbackend", "shadowplay", "shared store", "nvdriverupdatecheck",
    "nvprofileupdaterplugin", "gamesessiontelemetry", "displaydriverras", "drs", "nvtopps", "nvvad", "umdlogs", "crashdumps", "vgpu licensing", "ngx", "dxcache", "glcache", "computecache",
];
/// What PhysX, FrameView and their uninstallers use, and a part of games for GeForce NOW.
const PARTS_KEPT: &[&str] = &["installer2", "physx", "frameviewsdk", "gfnruntimesdk"];
/// The same for the keys in `SOFTWARE\NVIDIA Corporation`.
const KEYS: &[&str] = &["global", "nvcontainer", "nvdisplay.container", "uxd", "ansel", "nvcontrolpanel2", "nvbackend"];
const KEYS_KEPT: &[&str] = &["installer2", "parameters", "physxupdateloader", "physx_systemsoftware"];
/// The shader caches a game's next start fills again.
const CACHES: &[&str] = &["dxcache", "dxccache", "dx9cache", "glcache", "oglcache", "vkcache", "computecache", "shadercache"];

/// What of a folder or key may go, from the names in it: the whole of it (true) when every one is known, else
/// the known ones. Nothing in it is nothing to clean.
fn pick(names: &[String], known: &dyn Fn(&str) -> bool) -> (bool, Vec<String>) {
    let ok: Vec<String> = names.iter().filter(|n| known(&n.to_lowercase())).cloned().collect();
    (!ok.is_empty() && ok.len() == names.len(), ok)
}

fn is_log(name: &str) -> bool {
    name.ends_with(".log") || name.contains(".log_backup") || name == "grid-third-party-licenses.txt"
}

/// The names in a folder; None for a link, a file and what can't be read.
fn names_in(dir: &Path) -> Option<Vec<String>> {
    if !dir.is_dir() || leftovers::is_link(dir) {
        return None;
    }
    std::fs::read_dir(dir).ok()?.map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string())).collect()
}

/// The folders to list for one of the maker's: itself, or the known ones in it.
fn folders_of(dir: &Path, known: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let Some(names) = names_in(dir) else { return vec![] };
    let (whole, some) = pick(&names, known);
    if whole {
        return vec![dir.to_path_buf()];
    }
    some.iter().map(|n| dir.join(n)).filter(|p| p.is_dir() && !leftovers::is_link(p)).collect()
}

/// The maker's folders of the driver and its app, without what programs of theirs need that are still there.
/// The caller made sure that no card and no program that has to go first is there.
fn rest(m: Maker, level: Level) -> Vec<Leftover> {
    let at = |var: &str, sub: &str| Some(util::env(var)).filter(|v| v.len() > 3).map(|v| PathBuf::from(v).join(sub));
    let low = |sub: &str| at("USERPROFILE", &format!(r"AppData\LocalLow\{sub}"));
    let cache = |n: &str| CACHES.contains(&n);
    let caches = |dirs: Vec<Option<PathBuf>>| -> Vec<PathBuf> {
        dirs.into_iter().flatten().filter_map(|d| names_in(&d).map(|n| (d, n))).flat_map(|(d, n)| pick(&n, &cache).1.into_iter().map(move |c| d.join(c))).filter(|p| p.is_dir() && !leftovers::is_link(p)).collect()
    };
    let nv = |dirs: Vec<Option<PathBuf>>| -> Vec<PathBuf> {
        let known = |n: &str| PARTS.contains(&n) || is_log(n) || (level == Level::Free && PARTS_KEPT.contains(&n));
        dirs.into_iter().flatten().flat_map(|d| folders_of(&d, &known)).collect()
    };
    let user = || vec![at("LOCALAPPDATA", "NVIDIA"), at("APPDATA", "NVIDIA"), low("NVIDIA")];
    let folders = match m {
        Maker::Amd => caches(vec![at("LOCALAPPDATA", "AMD"), low("AMD")]),
        Maker::Intel => caches(vec![at("LOCALAPPDATA", "Intel"), low("Intel")]),
        Maker::Nvidia if level == Level::Other => caches(user()),
        Maker::Nvidia => {
            let mut all = vec![at("ProgramFiles", "NVIDIA Corporation"), at("ProgramFiles(x86)", "NVIDIA Corporation"), at("ProgramData", "NVIDIA"), at("ProgramData", "NVIDIA Corporation"), at("LOCALAPPDATA", "NVIDIA Corporation")];
            all.extend(user());
            nv(all)
        }
    };
    let mut out: Vec<Leftover> = vec![];
    if m == Maker::Nvidia && level != Level::Other {
        // tasks and services of programs in the known folders, whether those are still there or not
        let parts: Vec<&str> = PARTS.iter().chain(PARTS_KEPT.iter().filter(|_| level == Level::Free)).copied().collect();
        let programs = |root: &str| at(root, "NVIDIA Corporation").map(|d| parts.iter().map(|p| d.join(p)).collect::<Vec<_>>()).unwrap_or_default();
        out.extend(leftovers::started_from(&[programs("ProgramFiles"), programs("ProgramFiles(x86)")].concat()));
    }
    out.extend(folders.iter().map(|d| leftovers::folder_item(d, true)).filter(|x| x.files > 0));
    if m == Maker::Nvidia && level != Level::Other {
        let known = |n: &str| KEYS.contains(&n) || (level == Level::Free && KEYS_KEPT.contains(&n));
        for software in [r"HKEY_LOCAL_MACHINE\SOFTWARE", r"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node", r"HKEY_CURRENT_USER\Software"] {
            let full = format!(r"{software}\NVIDIA Corporation");
            let (whole, some) = pick(&leftovers::key_names(&full), &known);
            let keys = if whole { vec![full] } else { some.iter().map(|n| format!(r"{full}\{n}")).collect() };
            out.extend(keys.iter().map(|k| Leftover { group: "settings".into(), admin: k.starts_with("HKEY_LOCAL_MACHINE"), ..leftovers::item("key", k, "", true) }));
        }
    }
    for x in out.iter_mut().filter(|x| x.kind == "folder") {
        x.admin = !leftovers::in_profile(&x.path);
    }
    out
}

/// Asked right before one of `rest` goes: whether the maker's card is still out.
pub(crate) fn still_out(m: Maker) -> bool {
    !crate::hw::is_laptop() && out(m, &system::known_devices()) == Some(false)
}

// ------------------------------------------------------------------ removing drivers and records

/// The first of a package's devices that is in the PC (`there`); software-made ones go with the package.
fn in_the_pc<'a>(devices: &'a [Device], there: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    devices.iter().map(|d| d.id.as_str()).find(|id| !id.to_uppercase().starts_with(r"ROOT\") && there(id))
}

/// The package `look` listed a moment ago (`leftovers::clean`), when it may still go: whose it is was decided
/// there and can't be asked again, because the packages and records before it took that along. What is asked
/// again is what makes a removal wrong: a card that is back, a program that needs it, a device that names it.
fn still_free<'a>(m: Maker, f: &'a Facts, inf: &str) -> Option<&'a Package> {
    let shared = out(m, &f.devices)?;
    if f.laptop || !f.apps_read || (!shared && programs(m, &f.apps).iter().any(|p| p.first)) {
        return None;
    }
    let p = f.packages.iter().find(|p| p.inf.eq_ignore_ascii_case(inf) && makes(m, &provider(p)))?;
    // graphics in the processor, also ones that are switched off in the BIOS
    let other = |d: &system::KnownDevice| of(m, d) && display(d) && !discrete(m, d);
    (!shared || !users(f, p).into_iter().any(other)).then_some(p)
}

/// Remove one of the packages `look` lists. Everything is looked at again first. Also says whether Windows
/// wants a restart.
pub(crate) fn remove(m: Maker, inf: &str) -> (bool, Result<(), String>) {
    let in_use = || tr!("现在有别的设备在用这个驱动，没有删除");
    let Some(f) = facts(&[m]) else { return (false, Err(in_use())) };
    let Some((p, u)) = still_free(m, &f, inf).map(|p| (p, leftovers::driver_use(p))).filter(|(p, u)| unused(&f, p, u)) else { return (false, Err(in_use())) };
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

/// Whether the record of a device, which `look` listed a moment ago, may go now: Some(false) when it went
/// already (with its package just before), None when it has to stay. That it is the card's can't be asked
/// again, see `still_free`: the card's own record may be gone by now. `there` asks Windows' device tree.
fn record_goes(m: Maker, devices: &[system::KnownDevice], id: &str, there: &dyn Fn(&str) -> bool) -> Option<bool> {
    out(m, devices)?;
    let Some(d) = devices.iter().find(|d| d.id == id) else { return Some(false) };
    (of(m, d) && !d.present && !there(id)).then_some(true)
}

/// Remove the record of one of the card's devices (`look` lists its instance ID). Everything is looked at
/// again first. Also says whether Windows wants a restart.
pub(crate) fn remove_record(m: Maker, id: &str) -> (bool, Result<(), String>) {
    match if crate::hw::is_laptop() { None } else { record_goes(m, &system::known_devices(), id, &system::is_there) } {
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
    /// items removed so far, and when last ("2026-12-26 02:05")
    #[serde(default)]
    cleaned: usize,
    #[serde(default)]
    when: String,
}

fn file(m: Maker) -> Option<PathBuf> {
    let name = match m {
        Maker::Nvidia => "old-gpu.json",
        Maker::Amd => "old-gpu-amd.json",
        Maker::Intel => "old-gpu-intel.json",
    };
    util::private_dir().map(|d| d.join(name))
}

fn load(m: Maker) -> Kept {
    file(m).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn change(m: Maker, f: impl FnOnce(&mut Kept)) {
    let mut k = load(m);
    f(&mut k);
    let saved = file(m).map(|p| util::write_atomic(&p, serde_json::to_string_pretty(&k).unwrap_or_default()));
    if let Some(Err(e)) = saved {
        log(&format!("old graphics card: the state wasn't saved: {e}"));
    }
}

/// 不用了: this card isn't mentioned again; another one that is taken out later is.
pub(crate) fn hide(m: Maker) {
    let card = facts(&[m]).and_then(|f| judge(m, &f)).map(|s| s.card).unwrap_or_default();
    change(m, |k| k.hidden = Some(card));
}

/// `card` is "" once the maker's uninstaller took the device's record along: then it is still the same one.
pub(crate) fn hidden(m: Maker, card: &str) -> bool {
    load(m).hidden.is_some_and(|h| h == card || card.is_empty())
}

pub(crate) fn note_cleaned(m: Maker, n: usize) {
    change(m, |k| {
        k.cleaned += n;
        k.when = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
    });
}

/// How many items went within the last day: the card says so even when nothing is left to list.
pub(crate) fn cleaned_lately(m: Maker) -> usize {
    let k = load(m);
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

    fn graphics(inf: &str, name: &str, provider: &str) -> Package {
        Package { class: DISPLAY_CLASS.into(), ..package(inf, name, provider) }
    }

    fn entry(key_name: &str, name: &str, publisher: &str) -> apps::InstalledApp {
        apps::InstalledApp { key_name: key_name.into(), scope: "machine".into(), name: name.into(), publisher: publisher.into(), removable: true, ..Default::default() }
    }

    fn physx() -> apps::InstalledApp {
        entry(&format!("{SETUP}Display.PhysX"), "NVIDIA PhysX System Software 9.26.0703", "NVIDIA Corporation")
    }

    /// The device as Windows had it on the 7700X (2026-12-28), and a USB device of NVIDIA's, which is real.
    #[test]
    fn only_the_virtual_sound_card_is_left_behind() {
        assert!(virtual_sound(r"USB\VID_0955&PID_9000", r"ROOT\UNNAMED_DEVICE\0000"));
        assert!(!virtual_sound(r"USB\VID_0955&PID_9000", r"USB\VID_0955&PID_9000\5&1&0&1"));
        assert!(!virtual_sound(r"USB\VID_0955&PID_7321", r"ROOT\UNNAMED_DEVICE\0000"));
        assert!(!virtual_sound("", r"ROOT\UNNAMED_DEVICE\0000"));
    }

    fn driver() -> apps::InstalledApp {
        entry(&format!("{SETUP}Display.Driver"), "NVIDIA Graphics Driver 621.47", "NVIDIA Corporation")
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
            apps: vec![driver()],
            nvidia: None,
            packages: vec![package("oem29.inf", "nv_dispi.inf", "NVIDIA"), graphics("oem72.inf", "iigd_dch_d.inf", "Intel Corporation")],
        }
    }

    const NV: Maker = Maker::Nvidia;

    #[test]
    fn uninstallers_first_then_the_packages() {
        let s = judge(NV, &swapped()).unwrap();
        assert_eq!((s.maker, s.card.as_str(), s.phase), ("NVIDIA", "NVIDIA GeForce RTX 4060 Ti", "programs"));
        assert_eq!(s.programs, [Program { key_name: driver().key_name, scope: "machine".into(), x86: false, name: driver().name, first: true }]);
        let s = judge(NV, &Facts { apps: vec![], ..swapped() }).unwrap();
        assert_eq!((s.phase, s.shared, s.programs.len()), ("drivers", false, 0));
        // PhysX alone may stay: it holds nothing up
        assert_eq!(judge(NV, &Facts { apps: vec![physx()], ..swapped() }).unwrap().phase, "drivers");
        // the card that is in is Intel's, and AMD never had one
        assert!(judge(Maker::Intel, &swapped()).is_none() && judge(Maker::Amd, &swapped()).is_none());
    }

    #[test]
    fn nothing_while_a_card_may_be_there() {
        let none = |f: &Facts| Maker::ALL.iter().all(|m| judge(*m, f).is_none());
        assert!(none(&Facts { laptop: true, ..swapped() }));
        assert!(none(&Facts { devices: vec![], ..swapped() }));
        // whether devices are present couldn't be read: every one of them says no, a card in use as well
        let mut f = Facts { apps: vec![], ..swapped() };
        f.devices.iter_mut().for_each(|d| d.present = false);
        assert!(none(&f));
        // no list of programs: that NVIDIA's driver program is gone isn't known
        assert!(none(&Facts { apps: vec![], apps_read: false, ..swapped() }));
        // the card is in, but runs without its driver
        let mut f = swapped();
        f.devices.push(device(r"PCI\VEN_10DE&DEV_2F04\4&2", "Display", "Microsoft Basic Display Adapter", true));
        assert!(none(&f));
        // or has no class at all
        f.devices.last_mut().unwrap().class = String::new();
        assert!(none(&f));
    }

    const XT: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_54231849&REV_C0\6&1";

    /// The 8700G with its RX 9070 XT (2026-12-30), whose processor's 780M runs on the same driver.
    fn radeon(card: bool, graphics_in_processor: bool) -> Facts {
        let mut devices = vec![
            device(r"HDAUDIO\FUNC_01&VEN_1002&DEV_AA01&SUBSYS_00AA0100&REV_1008\5&1", "MEDIA", "AMD High Definition Audio Device", true),
            device(r"PCI\VEN_1002&DEV_1640&SUBSYS_7E831462&REV_00\4&1", "System", "High Definition Audio Bus", true),
            device(r"PCI\VEN_1002&DEV_15BF&SUBSYS_7E831462&REV_06\4&2", "Display", "AMD Radeon 780M Graphics", true),
        ];
        if !graphics_in_processor {
            devices.clear();
        }
        devices.extend([
            device(r"PCI\VEN_1002&DEV_1479&SUBSYS_14791002&REV_24\5&2", "System", "AMD PCI Express Downstream Switch Port", card),
            device(XT, "Display", "AMD Radeon RX 9070 XT", card),
            device(r"HDAUDIO\FUNC_01&VEN_1002&DEV_AA01&SUBSYS_00AA0100&REV_100A\7&1", "MEDIA", "AMD High Definition Audio Device", card),
            device(r"PCI\VEN_1002&DEV_AB40&SUBSYS_AB401002&REV_00\6&2", "System", "High Definition Audio Bus", card),
            device(r"PCI\VEN_1002&DEV_1478&SUBSYS_14781849&REV_24\4&3", "System", "AMD PCI Express Upstream Switch Port", card),
            device(r"PCI\VEN_10DE&DEV_2F04&SUBSYS_1\4&9", "Display", "NVIDIA GeForce RTX 5070", true),
        ]);
        let apps = vec![
            entry(AMD_SOFTWARE, "AMD Software", "Advanced Micro Devices, Inc."),
            entry("AMD_Chipset_IODrivers", "AMD Chipset Software", "Advanced Micro Devices, Inc."),
            entry("{3859E3AD-CAA3-407D-A61F-3693899182C9}", "AMD Install Manager", "Advanced Micro Devices, Inc."),
            entry("{050F54BA-064E-4A0A-A2E7-857939DA9170}", "HIP SDK Core", "Advanced Micro Devices, Inc."),
        ];
        Facts { laptop: false, devices, apps_read: true, apps, nvidia: Some(vec![]), packages: vec![graphics("oem23.inf", "u0206916.inf", "Advanced Micro Devices, Inc.")] }
    }

    #[test]
    fn a_radeon_beside_the_processors_graphics() {
        const AMD: Maker = Maker::Amd;
        assert!(judge(AMD, &radeon(true, true)).is_none() && judge(AMD, &radeon(true, false)).is_none());
        // the processor's graphics use the driver and AMD Software: only the card's records are listed
        let f = radeon(false, true);
        let s = judge(AMD, &f).unwrap();
        assert_eq!(s, OldCard { maker: "AMD", card: "AMD Radeon RX 9070 XT".into(), phase: "drivers", programs: vec![], shared: true });
        let shown = |f: &Facts| records(AMD, &f.devices).into_iter().map(record_shown).collect::<Vec<_>>();
        let own = [
            r"AMD Radeon RX 9070 XT (PCI\VEN_1002&DEV_7550)",
            r"High Definition Audio Bus (PCI\VEN_1002&DEV_AB40)",
            r"AMD PCI Express Downstream Switch Port (PCI\VEN_1002&DEV_1479)",
            r"AMD PCI Express Upstream Switch Port (PCI\VEN_1002&DEV_1478)",
        ];
        assert_eq!(shown(&f), own);
        // the same with the processor's graphics switched off in the BIOS, whose own record stays
        let mut off = radeon(false, true);
        off.devices.iter_mut().filter(|d| d.id.contains("AMD") || d.id.contains("VEN_1002")).for_each(|d| d.present = false);
        assert!(judge(AMD, &off).unwrap().shared);
        assert_eq!(shown(&off), own);
        // graphics in the processor alone are no card
        off.devices.retain(|d| !d.id.contains("DEV_7550"));
        assert!(judge(AMD, &off).is_none() && shown(&off).is_empty());

        // no other graphics of AMD's: AMD Software first, and nothing of the chipset's or the owner's tools
        let s = judge(AMD, &radeon(false, false)).unwrap();
        assert_eq!((s.phase, s.shared), ("programs", false));
        assert_eq!(s.programs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["AMD Software"]);
        assert_eq!(shown(&radeon(false, false))[0], r"AMD High Definition Audio Device (HDAUDIO\VEN_1002&DEV_AA01)");
        // its uninstaller took the records along: the display driver alone is enough, AMD Software alone isn't
        let mut f = radeon(false, false);
        f.devices.retain(|d| d.present);
        assert_eq!(judge(AMD, &f).unwrap().card, "");
        f.packages = vec![package("oem1.inf", "amdsdwc.inf", "AMD"), package("oem2.inf", "amdocl.inf", "Advanced Micro Devices, Inc.")];
        assert!(judge(AMD, &f).is_none());
    }

    /// ASUS's laptop with a 5980HX and an RX 6800M (2026-12-30), as if it were a desktop PC: one number for all of
    /// it, a driver package for each of the two, and one for both sound controllers.
    #[test]
    fn one_number_for_the_whole_pc() {
        const AMD: Maker = Maker::Amd;
        let id = |dev: &str, n: u32| format!(r"PCI\VEN_1002&DEV_{dev}&SUBSYS_16C21043&REV_00\{n}");
        let pc = |graphics_in_processor: bool| {
            let mut f = radeon(false, false);
            f.devices = vec![
                device(&id("73DF", 1), "Display", "AMD Radeon RX 6800M", false),
                device(&id("AB28", 2), "System", "High Definition Audio Bus", false),
                device(&id("1638", 3), "Display", "AMD Radeon(TM) Graphics", graphics_in_processor),
                device(&id("1637", 4), "System", "High Definition Audio Bus", graphics_in_processor),
                device(r"PCI\VEN_10DE&DEV_2F04&SUBSYS_1\4&9", "Display", "NVIDIA GeForce RTX 5070", true),
            ];
            let amd = "Advanced Micro Devices, Inc.";
            f.packages = vec![graphics("oem357.inf", "u0206915.inf", amd), graphics("oem344.inf", "u0206598.inf", amd), package("oem119.inf", "amdafd.inf", amd), package("oem359.inf", "amdwin-u0206915.inf", amd)];
            for (dev, infs) in [("DEV_73DF", ["oem357.inf", "oem117.inf"]), ("DEV_1638", ["oem344.inf", "oem117.inf"]), ("DEV_AB28", ["oem119.inf", ""]), ("DEV_1637", ["oem119.inf", ""])] {
                uses(&mut f, dev, &infs);
            }
            f
        };
        let shown = |f: &Facts| records(AMD, &f.devices).into_iter().map(record_shown).collect::<Vec<_>>();
        let own = [r"AMD Radeon RX 6800M (PCI\VEN_1002&DEV_73DF)", r"High Definition Audio Bus (PCI\VEN_1002&DEV_AB28)"];
        let packages = |f: &Facts| own_packages(AMD, f, true).into_iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        // also with the processor's graphics switched off, whose records stay
        for on in [true, false] {
            let f = pc(on);
            assert!(judge(AMD, &f).unwrap().shared);
            assert_eq!(shown(&f), own, "{on}");
            assert_eq!(packages(&f), ["u0206915.inf", "amdwin-u0206915.inf"], "{on}");
        }
        // Windows forgot the graphics in the processor: another device that is in has the number
        let mut f = pc(false);
        f.devices.retain(|d| !d.id.contains("DEV_1638"));
        f.devices.push(device(r"PCI\VEN_1022&DEV_1630&SUBSYS_16C21043&REV_00\5", "System", "PCI standard host CPU bridge", true));
        assert_eq!(shown(&f), own);
        // a number of the card's own tells its other parts, such as the USB-C port
        let mut f = radeon(false, true);
        let number = subsys(XT).unwrap();
        f.devices.push(device(&format!(r"PCI\VEN_1002&DEV_73A6&{number}&REV_00\6&4"), "USB", "USB xHCI", false));
        assert!(shown(&f).iter().any(|x| x.contains("DEV_73A6")));
    }

    /// Which devices name which package.
    fn uses(f: &mut Facts, id: &str, infs: &[&str]) {
        f.devices.iter_mut().find(|d| d.id.contains(id)).unwrap().infs = infs.iter().map(|i| i.to_string()).collect();
    }

    /// The 780M and the RX 9070 XT share u0206916.inf (8700G); with a driver of its own the card's may go.
    #[test]
    fn a_driver_of_the_cards_own_beside_the_processors_graphics() {
        const AMD: Maker = Maker::Amd;
        let maker = "Advanced Micro Devices, Inc.";
        for processors_on in [true, false] {
            let mut f = radeon(false, true);
            f.devices.iter_mut().find(|d| d.id.contains("DEV_15BF")).unwrap().present = processors_on;
            f.packages = vec![
                graphics("oem23.inf", "u0206916.inf", maker),
                package("oem27.inf", "amdwin-u0206916.inf", maker),
                graphics("oem91.inf", "u0420529.inf", maker),
                package("oem82.inf", "amdwin-u0420529.inf", maker),
                package("oem24.inf", "amdocl.inf", maker),
                package("oem30.inf", "amdext.inf", "AMD"),
                package("oem31.inf", "amdext.inf", "AMD"),
            ];
            let listed = |f: &Facts| own_packages(AMD, f, true).iter().map(|p| p.inf.clone()).collect::<Vec<_>>();
            // one package for both: nothing of it goes
            uses(&mut f, "DEV_7550", &["oem23.inf", "oem30.inf"]);
            uses(&mut f, "DEV_15BF", &["oem23.inf", "oem30.inf"]);
            assert!(listed(&f).is_empty(), "{:?}", listed(&f));
            assert!(still_free(AMD, &f, "oem23.inf").is_none());
            // two packages: the card's, the support package with its number and its own extension, not the shared one
            uses(&mut f, "DEV_7550", &["oem23.inf", "oem30.inf", "oem31.inf"]);
            uses(&mut f, "DEV_15BF", &["oem91.inf", "oem30.inf"]);
            assert_eq!(listed(&f), ["oem23.inf", "oem27.inf", "oem31.inf"]);
            for inf in ["oem23.inf", "oem27.inf", "oem31.inf"] {
                assert!(still_free(AMD, &f, inf).is_some(), "{inf}");
            }
            assert!(still_free(AMD, &f, "oem91.inf").is_none() && still_free(AMD, &f, "oem30.inf").is_none());
            // an extension that a device in the PC names is in use, although no device's driver
            let p = f.packages[5].clone();
            assert_eq!(unused(&f, &p, &DriverUse::default()), !processors_on);
        }
    }

    /// A whole clean-up on sample data, as `leftovers::clean` runs it: packages with their devices' records
    /// first, then the records. What went before must not stop what comes after.
    #[test]
    fn nothing_stops_half_way() {
        let nvidia = || {
            let mut f = Facts { apps: vec![], ..swapped() };
            f.devices.push(device(r"PCI\VEN_10DE&DEV_22BD&SUBSYS_891D1043&REV_A1\4&2", "System", "High Definition Audio Controller", false));
            f.packages.push(package("oem30.inf", "nvhda.inf", "NVIDIA Corporation"));
            uses(&mut f, "DEV_2805", &["oem29.inf"]);
            f
        };
        let amd = |processor: bool| {
            let mut f = Facts { apps: vec![], ..radeon(false, processor) };
            f.packages.push(package("oem27.inf", "amdwin-u0206916.inf", "Advanced Micro Devices, Inc."));
            f.packages.push(package("oem40.inf", "amdext.inf", "AMD"));
            uses(&mut f, "DEV_7550", &["oem23.inf", "oem40.inf"]);
            f
        };
        for (m, mut f, packages, devices) in [(NV, nvidia(), 2, 3), (Maker::Amd, amd(false), 3, 5), (Maker::Amd, amd(true), 3, 4)] {
            let shared = judge(m, &f).unwrap().shared;
            let infs: Vec<String> = own_packages(m, &f, shared).iter().map(|p| p.inf.clone()).collect();
            let ids: Vec<String> = records(m, &f.devices).iter().map(|d| d.id.clone()).collect();
            assert_eq!((infs.len(), ids.len()), (packages, devices), "{m:?} {infs:?} {ids:?}");
            for inf in infs {
                assert!(still_free(m, &f, &inf).is_some_and(|p| unused(&f, p, &DriverUse::default())), "{m:?} {inf}");
                f.devices.retain(|d| d.present || d.infs.first() != Some(&inf));
                f.packages.retain(|p| p.inf != inf);
            }
            for id in ids {
                assert!(record_goes(m, &f.devices, &id, &|_| false).is_some(), "{m:?} {id}");
                f.devices.retain(|d| d.id != id);
            }
            assert!(records(m, &f.devices).is_empty());
        }
    }

    #[test]
    fn an_arc_card_and_the_graphics_in_a_processor() {
        const INTEL: Maker = Maker::Intel;
        let mut f = swapped();
        f.devices[0].present = true;
        assert!(judge(INTEL, &f).is_none());
        f.devices[2].present = false;
        f.apps = vec![
            entry(INTEL_DRIVER, "Intel(R) Graphics Software & Drivers", "Intel Corporation"),
            entry("{7b1e}", "Intel® Graphics Software", "Intel Corporation"),
            entry("{8c2f}", "Intel® Driver & Support Assistant", "Intel"),
        ];
        let s = judge(INTEL, &f).unwrap();
        assert_eq!((s.maker, s.card.as_str(), s.phase, s.shared), ("Intel", "Intel(R) Arc(TM) B580 Graphics", "programs", false));
        assert_eq!(s.programs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Intel® Graphics Software", "Intel(R) Graphics Software & Drivers"]);
        // UHD 770 in the processor: its driver and Intel's app stay
        f.devices.push(device(r"PCI\VEN_8086&DEV_4680&SUBSYS_86941043&REV_0C\3&1", "Display", "Intel(R) UHD Graphics 770", true));
        let s = judge(INTEL, &f).unwrap();
        assert_eq!((s.phase, s.shared, s.programs.len()), ("drivers", true, 0));
        // alone, switched off in the BIOS, it is no card that was taken out
        f.devices.last_mut().unwrap().present = false;
        f.devices.remove(2);
        assert!(judge(INTEL, &f).is_none());
        // nor are Intel's many other devices one
        f.devices.pop();
        f.packages = vec![package("oem46.inf", "e2fn.inf", "Intel"), graphics("oem5.inf", "iigd_dch.inf", "Intel Corporation")];
        f.devices.push(device(r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\6&1", "Net", "Intel(R) Ethernet Controller I225-V", true));
        assert!(judge(INTEL, &f).is_none());
    }

    #[test]
    fn a_radeons_name_tells_a_card() {
        for n in ["AMD Radeon RX 580 Series", "Radeon (TM) RX 480 Graphics", "Radeon RX 5500 XT", "AMD Radeon RX 9070 XT"] {
            assert!(named_card(n), "{n}");
        }
        for n in ["AMD Radeon(TM) RX Vega 11 Graphics", "AMD Radeon(TM) Graphics", "AMD Radeon 780M Graphics", "AMD Radeon(TM) Vega 8 Graphics"] {
            assert!(!named_card(n) && named_processor(n), "{n}");
        }
        // cards, or nobody knows: neither
        for n in ["Radeon RX Vega", "AMD Radeon RX Vega 64", "AMD Radeon VII", "AMD Radeon R9 200 Series", "Radeon (TM) Pro WX 7100 Graphics", "Microsoft Basic Display Adapter", "RX", "", "Graphics"] {
            assert!(!named_card(n) && !named_processor(n), "{n}");
        }
    }

    /// An older Radeon in the PC, or one Windows only remembers, isn't taken for the processor's graphics.
    #[test]
    fn a_chip_nobody_knows_stops_everything() {
        const AMD: Maker = Maker::Amd;
        let old = r"PCI\VEN_1002&DEV_687F&SUBSYS_1\4&7";
        for (name, present) in [("Radeon RX Vega", true), ("Microsoft Basic Display Adapter", true), ("AMD Radeon VII", false)] {
            let mut f = radeon(false, false);
            assert!(judge(AMD, &f).is_some());
            f.devices.push(device(old, "Display", name, present));
            assert_eq!(out(AMD, &f.devices), None, "{name}");
            assert!(judge(AMD, &f).is_none() && still_free(AMD, &f, "oem23.inf").is_none());
        }
        let intel = |name: &str| kind(Maker::Intel, &device(r"PCI\VEN_8086&DEV_FFF0\1", "Display", name, true));
        assert_eq!(["Intel(R) Arc(TM) B580 Graphics", "Intel(R) Arc(TM) Pro A60 Graphics"].map(intel), [Some(true); 2]);
        assert_eq!(["Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) 140V GPU (16GB)", "Intel(R) Arc(TM) Graphics"].map(intel), [Some(false); 3]);
        assert_eq!(intel("Microsoft Basic Display Adapter"), None);
    }

    /// The driver went first, then the card: Windows remembers it under Microsoft's name.
    #[test]
    fn a_card_without_its_driver_is_named_by_its_chip() {
        let mut f = swapped();
        f.devices[0].name = "Microsoft Basic Display Adapter".into();
        assert_eq!(judge(NV, &f).unwrap().card, "NVIDIA GeForce RTX 4060 Ti 16GB");
        assert_eq!(record_shown(&f.devices[0]), r"NVIDIA GeForce RTX 4060 Ti 16GB (PCI\VEN_10DE&DEV_2805)");
        // a chip the list doesn't have: no name rather than Microsoft's
        f.devices[0].id = r"PCI\VEN_10DE&DEV_FFF0&SUBSYS_891D1043&REV_A1\4&1".into();
        assert_eq!(judge(NV, &f).unwrap().card, "");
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
        let shown = |all: &[system::KnownDevice]| records(NV, all).into_iter().map(record_shown).collect::<Vec<_>>();
        assert_eq!(shown(&all), [
            r"NVIDIA High Definition Audio (HDAUDIO\VEN_10DE&DEV_00A6)",
            r"High Definition Audio Controller (PCI\VEN_10DE&DEV_22BD)",
            r"NVIDIA GeForce RTX 4060 Ti (PCI\VEN_10DE&DEV_2805)",
        ]);
        // a device that is there is never among them, and without its card a part of it isn't known as one
        all[1].present = true;
        assert!(shown(&all).is_empty());
        assert_eq!(out(NV, &all), None);
        assert_eq!(record_shown(&device(r"PCI\VEN_10DE&DEV_22BD&SUBSYS_891D1043&REV_A1\4&0", "System", "", false)), r"PCI\VEN_10DE&DEV_22BD");
    }

    #[test]
    fn a_record_goes_only_while_its_device_is_out() {
        let mut all = swapped().devices;
        let (card, intel) = (all[0].id.clone(), all[2].id.clone());
        assert_eq!(record_goes(NV, &all, &card, &|_| false), Some(true));
        // the device tree finds it, or it isn't one of the card's
        assert_eq!(record_goes(NV, &all, &card, &|_| true), None);
        assert_eq!(record_goes(NV, &all, &intel, &|_| false), None);
        assert_eq!(record_goes(NV, &all, r"PCI\VEN_10DE&DEV_2805\GONE", &|_| false), Some(false));
        // no device list, or a card is back in: nothing goes, not even what isn't in the list
        assert_eq!(record_goes(NV, &[], &card, &|_| false), None);
        all[0].present = true;
        let sound = all[1].id.clone();
        for id in [card.as_str(), sound.as_str(), "GONE"] {
            assert_eq!(record_goes(NV, &all, id, &|_| false), None);
        }
    }

    #[test]
    fn only_the_cards_own_packages_go() {
        let uses = |ids: &[&str]| DriverUse { devices: ids.iter().map(|i| Device { id: i.to_string(), name: String::new() }).collect(), ..Default::default() };
        let present = HashSet::from([r"PCI\VEN_10DE&DEV_1\1".to_string(), r"ROOT\UNNAMED_DEVICE\0000".to_string()]);
        let disp = package("oem29.inf", "nv_dispi.inf", "NVIDIA");
        let may_go = |p: &Package, u: &DriverUse, present: &HashSet<String>| ours(NV, p) && may_go(p, u, present);
        assert!(may_go(&disp, &uses(&[]), &present) && may_go(&disp, &uses(&[r"PCI\VEN_10DE&DEV_2805\4&1"]), &present));
        assert!(!may_go(&disp, &uses(&[r"PCI\VEN_10DE&DEV_2805\4&1", r"pci\ven_10de&dev_1\1"]), &present));
        assert!(may_go(&package("oem31.inf", "nvvad.inf", "NVIDIA"), &uses(&[r"ROOT\UNNAMED_DEVICE\0000"]), &present));
        for u in [DriverUse { boot: true, ..Default::default() }, DriverUse { filter: true, ..Default::default() }, DriverUse { net: true, ..Default::default() }, DriverUse { unsure: true, ..Default::default() }] {
            assert!(!may_go(&disp, &u, &present), "{u:?}");
        }
        // a PC maker's name for the same driver, by its class
        assert!(ours(NV, &graphics("oem123.inf", "nvgbi.inf", "NVIDIA")) && !ours(NV, &package("oem123.inf", "nvgbi.inf", "NVIDIA")));
        // Windows' own drivers whose names start with "nv", other makers', and NVIDIA's that no card needs
        for p in [package("nvmedisk.inf", "nvmedisk.inf", "Microsoft"), package("oem5.inf", "nvstor.inf", "NVIDIA"), package("oem6.inf", "nv_dispi.inf", "Somebody"), package("nv_dispi.inf", "nv_dispi.inf", "NVIDIA"), package("oem7.inf", "nvusb.inf", "NVIDIA")] {
            assert!(!may_go(&p, &uses(&[]), &present), "{p:?}");
        }
    }

    /// AMD's packages as they are on the 7700X and the 8700G (2026-12-30).
    #[test]
    fn a_radeons_packages_and_not_the_chipsets() {
        let amd = |name: &str| package("oem9.inf", name, "Advanced Micro Devices, Inc.");
        for p in ["atihdwt6.inf", "amdsafd.inf", "amdxe.inf", "amdocl.inf", "amdogl.inf", "amdvlk.inf", "amdfdans.inf", "amdfendr.inf", "amdwin-u0206916.inf"] {
            assert!(ours(Maker::Amd, &amd(p)), "{p}");
        }
        assert!(ours(Maker::Amd, &graphics("oem23.inf", "u0206916.inf", "Advanced Micro Devices, Inc.")));
        for p in ["amdpcidev.inf", "amdsdwc.inf", "amdsdws.inf", "amdsdwsext.inf", "amdgpio2.inf", "amdgpio3.inf", "amdpsp.inf", "amdppkg.inf", "amdi2c.inf", "amdinterface.inf", "smbusamd.inf", "amdappcompat.inf", "kipudrv.inf", "amdcamera.inf", "amdkmpfd.inf", "u0206916.inf"] {
            assert!(!ours(Maker::Amd, &amd(p)), "{p}");
        }
        assert!(!ours(Maker::Amd, &graphics("oem23.inf", "u0206916.inf", "Somebody")));
        assert!(ours(Maker::Intel, &graphics("oem72.inf", "iigd_dch_d.inf", "Intel Corporation")) && !ours(Maker::Intel, &graphics("oem72.inf", "iigd_dch.inf", "Intel Corporation")));
        // an extension of the card's driver, which its record names
        let mut f = radeon(false, false);
        f.packages = vec![package("oem40.inf", "amdext.inf", "AMD"), package("oem41.inf", "amdext.inf", "AMD"), package("oem42.inf", "amdext.inf", "ASRock")];
        f.devices.iter_mut().find(|d| d.id == XT).unwrap().infs = vec!["oem40.inf".into(), "oem42.inf".into()];
        assert_eq!(packages(Maker::Amd, &f).iter().map(|p| p.inf.as_str()).collect::<Vec<_>>(), ["oem40.inf"]);
    }

    /// NVIDIA's folders and keys as they were on the 7700X two days after its uninstallers ran (2026-12-30).
    #[test]
    fn what_nvidias_uninstallers_leave() {
        let entry = |p: &str| format!("{SETUP}{p}");
        assert_eq!(level(&[]), Level::Free);
        assert_eq!(level(&[entry("installer")]), Level::Free);
        assert_eq!(level(&[entry("Display.PhysX"), entry("FrameViewSdk"), entry("installer")]), Level::Kept);
        for other in [entry("NvBroadcast"), entry("NvContainer"), "{0A1B}".to_string()] {
            assert_eq!(level(&[entry("Display.PhysX"), other]), Level::Other);
        }
        let names = |l: &[&str]| l.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let known = |n: &str| PARTS.contains(&n) || is_log(n);
        let programs = names(&["FrameViewSDK", "Installer2", "NVIDIA app"]);
        assert_eq!(pick(&programs, &known), (false, names(&["NVIDIA app"])));
        assert!(pick(&programs, &|n| known(n) || PARTS_KEPT.contains(&n)).0);
        assert!(pick(&names(&["NGX", "DisplaySessionContainer1.log", "NvcDispCorePlugin.log_backup1", "NVDisplay.ContainerLocalSystem.log"]), &known).0);
        assert_eq!(pick(&names(&["CrashDumps", "Drs", "FrameViewSDK", "NvVAD", "Nsight"]), &known).1, ["CrashDumps", "Drs", "NvVAD"]);
        assert_eq!(pick(&[], &known), (false, vec![]));
        // a key with values of its own never goes whole
        let key = |n: &str| KEYS.contains(&n);
        assert!(pick(&names(&["Ansel", "NVControlPanel2"]), &key).0);
        assert_eq!(pick(&names(&["Ansel", ""]), &key), (false, names(&["Ansel"])));
        assert_eq!(pick(&names(&["Global", "Installer2", "NvContainer", "Parameters", "PhysXUpdateLoader", "Uxd"]), &key).1, ["Global", "NvContainer", "Uxd"]);
        for l in [PARTS, PARTS_KEPT, KEYS, KEYS_KEPT, CACHES] {
            assert!(l.iter().all(|n| *n == n.to_lowercase()));
        }
    }

    /// Games leave some of NVIDIA's folders on PCs that never had a card of theirs.
    #[test]
    fn a_games_folders_are_no_sign_of_a_card() {
        let dir = std::env::temp_dir().join(format!("RigWiseTest-oldgpu-{}", std::process::id()));
        let vendor = dir.join("NVIDIA Corporation");
        std::fs::create_dir_all(vendor.join("GfnRuntimeSdk")).unwrap();
        let known = |n: &str| PARTS.contains(&n) || PARTS_KEPT.contains(&n);
        assert_eq!(folders_of(&vendor, &known), [vendor.clone()]);
        let item = |p: &Path| leftovers::item("folder", &p.to_string_lossy(), "", true);
        assert!(!tells(&item(&vendor)) && !tells(&item(&vendor.join("GfnRuntimeSdk"))));
        std::fs::create_dir_all(vendor.join("Drs")).unwrap();
        assert!(tells(&item(&vendor)) && tells(&item(&vendor.join("Drs"))));
        // something nobody knows keeps the folder, and a folder that isn't there has nothing
        std::fs::create_dir_all(vendor.join("Nsight")).unwrap();
        let mut some = folders_of(&vendor, &known);
        some.sort();
        assert_eq!(some, [vendor.join("Drs"), vendor.join("GfnRuntimeSdk")]);
        assert!(folders_of(&dir.join("gone"), &known).is_empty());
        assert!(!tells(&leftovers::item("key", r"HKEY_CURRENT_USER\Software\NVIDIA Corporation\Ansel", "", true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_maker_has_its_own_key_and_file() {
        for m in Maker::ALL {
            assert_eq!(Maker::by_key(m.key()), Some(m));
            assert_eq!(Maker::ALL.iter().filter(|o| o.key() == m.key() || o.name() == m.name()).count(), 1);
        }
        assert_eq!(Maker::by_key("asus-orphans"), None);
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

    fn print_packages(m: Maker, f: &Facts) {
        for p in packages(m, f) {
            let u = leftovers::driver_use(p);
            let who: Vec<String> = users(f, p).iter().map(|d| format!("{}{}", record_shown(d), if d.present { "" } else { " (out)" })).collect();
            println!("  {} {} {} | unused {} boot {} filter {} net {} unsure {} | {who:?}", p.inf, p.name, p.class, unused(f, p, &u), u.boot, u.filter, u.net, u.unsure);
        }
    }

    /// What would be listed on this PC, a laptop too, if the graphics card were taken out: every card of its
    /// own counts as gone in the lists that were read. Reads only; nothing here can remove anything:
    /// cargo test --lib live_old_gpu_as_if -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_old_gpu_as_if() {
        let (devices, apps) = (system::known_devices(), apps::installed_apps());
        println!("laptop {}, {} devices, {} programs", crate::hw::is_laptop(), devices.len(), apps.len());
        for d in devices.iter().filter(|d| display(d)) {
            println!("display: {} present {} discrete {:?} {:?}", record_shown(d), d.present, Maker::ALL.iter().find(|m| of(**m, d)).map(|m| kind(*m, d)), d.infs);
        }
        for m in Maker::ALL {
            // the slot of each card: what it sits on, above its own switch. All that sits on that would go too
            let cards = devices.iter().filter(|d| of(m, d) && display(d) && d.present && discrete(m, d));
            let slots: Vec<String> = cards.filter_map(|d| crate::pcie::above(&d.id).into_iter().find(|x| !(m == Maker::Amd && radeon_part(x)))).collect();
            if slots.is_empty() {
                continue;
            }
            let goes = |d: &system::KnownDevice| crate::pcie::above(&d.id).iter().any(|x| slots.contains(x)) || (m == Maker::Nvidia && of(m, d));
            let mut devices: Vec<system::KnownDevice> = devices.iter().map(|d| system::KnownDevice { present: d.present && !goes(d), ..d.clone() }).collect();
            if !devices.iter().any(|d| d.present && display(d)) {
                println!("(another maker's card stands in for the only one in this PC)");
                devices.push(device(r"PCI\VEN_102B&DEV_0522\0", "Display", "Stand-in", true));
            }
            for with_programs in [true, false] {
                let apps: Vec<apps::InstalledApp> = apps.iter().filter(|a| with_programs || !programs(m, std::slice::from_ref(a)).iter().any(|p| p.first)).cloned().collect();
                // the driver's uninstaller takes its hidden parts along, as on the 7700X
                let mut nvidia = apps::publisher_entries("nvidia");
                if let Some(l) = nvidia.as_mut().filter(|_| !with_programs) {
                    l.retain(|e| level(std::slice::from_ref(e)) != Level::Other || !e.starts_with(SETUP));
                }
                let f = Facts { laptop: false, devices: devices.clone(), apps_read: !apps.is_empty(), apps, nvidia, packages: leftovers::packages() };
                let Some(s) = judge(m, &f) else {
                    println!("== {}: nothing would be shown (programs kept {with_programs})", m.name());
                    continue;
                };
                println!("== {} as if out: {s:?}", m.name());
                if s.phase == "programs" {
                    continue;
                }
                print_packages(m, &f);
                match look_at(m, &f) {
                    // without the instance ID, which names this one card
                    Some(l) => l.items.iter().for_each(|i| {
                        let path = if i.kind == "device" { String::new() } else { i.path.replace(&util::env("USERPROFILE"), "~") };
                        println!("  LISTED {} | {path} | {} | {}", i.kind, i.target, util::fmt_size(i.size))
                    }),
                    None => println!("  nothing to list"),
                }
                if s.shared {
                    break;
                }
            }
        }
    }

    /// What the card would show on this PC; reads only:
    /// cargo test --lib live_old_gpu -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_old_gpu() {
        let t = std::time::Instant::now();
        let devices = system::known_devices();
        println!("device list in {:?}", t.elapsed());
        for m in Maker::ALL {
            println!("{}: out {:?}; records of a card that is out:", m.name(), out(m, &devices));
            for d in records(m, &devices) {
                println!("  {} | {} | in the device tree {} | {:?}", record_shown(d), d.class, system::is_there(&d.id), d.infs);
            }
        }
        for d in devices.iter().filter(|d| display(d)) {
            println!("display: {} present {} discrete {:?}", d.name, d.present, Maker::ALL.iter().find(|m| of(**m, d)).map(|m| discrete(*m, d)));
        }
        let nv = apps::publisher_entries("nvidia");
        println!("NVIDIA's entries: {:?} {:?}", nv.as_ref().map(|e| level(e)), nv);
        let t = std::time::Instant::now();
        let Some(f) = facts(&Maker::ALL) else {
            println!("a laptop, no device list, or every maker's card is in ({:?})", t.elapsed());
            return;
        };
        println!("{} devices, programs read {}, {} packages, read in {:?}", f.devices.len(), f.apps_read, f.packages.len(), t.elapsed());
        for m in Maker::ALL {
            println!("== {}: {:?}", m.name(), judge(m, &f));
            print_packages(m, &f);
            let t = std::time::Instant::now();
            match look_at(m, &f) {
                Some(l) => println!("  card: {} {} with {} items: {:?}", l.state.phase, l.state.card, l.items.len(), l.items.iter().map(|i| format!("{} {} {}", if i.kind == "device" { "" } else { &i.path }, i.target, util::fmt_size(i.size))).collect::<Vec<_>>()),
                None => println!("  no card ({:?})", t.elapsed()),
            }
        }
        // what would be listed of NVIDIA's folders and settings if its card and programs were gone (nothing is changed)
        for l in [Level::Free, Level::Kept, Level::Other] {
            let t = std::time::Instant::now();
            println!("== {l:?}");
            for i in rest(NV, l) {
                println!("  {} {} {} admin {} tells {}", i.kind, i.path, util::fmt_size(i.size), i.admin, tells(&i));
            }
            println!("  in {:?}", t.elapsed());
        }
    }
}
