//! Fan speeds, voltages and temperatures from the motherboard's Super I/O chip (Nuvoton NCT67xx and
//! NCT668x, ITE IT86xx/IT87xx) through PawnIO's LpcIO module. **Read-only.** The only writes are the
//! standard parts of the read protocol: the config-mode enter/exit key, the logical-device select,
//! the hardware-monitor bank select (always put back to bank 0), and on NCT668x the embedded
//! controller's page / index ports (always handed back with 0xFF). Nothing that controls a fan is
//! ever written here.
//!
//! One more write, the owner's decision of 2026-12-21: when the firmware has locked the hardware
//! monitor's I/O space (Nuvoton NCT6791D and later, register 0x28 bit 4 of logical device 0x0B),
//! `unlock_monitor` clears that bit, as Linux's nct6775 driver does at every probe
//! (`nct6791_enable_io_mapping`) and LibreHardwareMonitor does, and as HWiNFO leaves it. The bit only
//! gates the monitor's I/O ports; fan control, voltages and every BIOS setting stay as they are, and
//! the firmware sets it again at the next start. It is not put back on exit, like those tools: a
//! HWiNFO started meanwhile would lose its readings.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ring0::{self, BusLock, Mod, Module};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Nuvoton,
    Ite,
    /// NCT6683D / NCT6686D / NCT6687D: the monitor sits behind an embedded controller (MSI boards)
    NuvotonEc,
}

#[derive(Serialize, Clone, Debug)]
pub struct Fan {
    /// the chip's channel name ("CPUFAN", "FAN3"): stable, not translated
    pub id: String,
    pub label: String,
    pub rpm: u32,
}

#[derive(Serialize, Clone, Debug)]
pub struct Volt {
    /// the chip's input name ("VIN2", "3VSB"): stable, not translated
    pub id: String,
    pub label: String,
    pub volts: f64,
    /// no table for this board: the value is the voltage at the chip pin, before the board's divider
    pub raw: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Temp {
    /// the chip's input name ("TMPIN1", "SYSTIN"): stable, not translated
    pub id: String,
    pub label: String,
    pub celsius: f64,
}

/// One read of everything the hardware monitor offers.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub fans: Vec<Fan>,
    pub volts: Vec<Volt>,
    pub temps: Vec<Temp>,
    /// the board's second chip, when it has one we read (`EcBoard::second`)
    pub second: Option<SecondSample>,
    /// the monitor's ports were locked again since RigWise opened them, so nothing could be read:
    /// ASUS's own AsusFanControlService does it every 3 s on the ROG STRIX Z690-A (2026-12-23)
    pub locked: bool,
}

pub struct SuperIo {
    m: Arc<Module>,
    kind: Kind,
    pub chip: String,
    base: u16,
    fans: Vec<(&'static str, u16)>,
    /// the board table's header names for some of `fans`
    fan_names: &'static [(&'static str, &'static str)],
    mon: Monitor,
    /// the board table in use ("BIOSTAR X870E VALKYRIE"), if any
    pub board: Option<String>,
    /// NCT668x: (label, register) of the board temperatures (only where we know the names: NCT6687D
    /// on MSI boards)
    ec_temps: Vec<(&'static str, u16)>,
    /// NCT668x: (source, register) of the voltage channels (only on MSI's NCT6687D, whose wiring was
    /// matched against HWiNFO, and on boards with an `EcBoard` table; Linux nct6683 scales the
    /// internal rails differently elsewhere)
    ec_volts: Vec<(&'static str, u16)>,
    /// NCT668x: the board table that names `ec_temps` / `ec_volts` (None on MSI boards)
    ec_board: Option<&'static EcBoard>,
    /// the board's second chip, read beside this one (`EcBoard::second`)
    second: Option<Second>,
    /// the board's embedded controller on the other config port, read beside this chip (`SIDE_ECS`)
    side: Option<SideEc>,
    /// the board has a `second` or `side` that is missing only because another program held the bus lock
    pub partial: bool,
    /// what each fan last showed, by fan id (`FanTrack`)
    tracks: Mutex<HashMap<&'static str, FanTrack>>,
}

/// Holds back a fan speed that jumps by more than a quarter until the next read agrees with it.
/// The chip times one turn of the fan by its two tach pulses, and on a noisy wire it now and then
/// counts one too many or too few: exactly 2, 1.5 or 2/3 times the real speed for a second. On the
/// ROG STRIX B650E-I (NCT6796D-S, 2026-12-23) SYSFAN gave 2772 RPM at 53 % duty between 1477 and
/// 1314, more than the ~2060 it reaches at full duty; CPUFAN beside it ran smoothly. It isn't a
/// collision with other programs: 80,000 reads of constant registers with HWiNFO and ASUS's
/// services running were all right, and the chip holds the odd value for its whole second.
#[derive(Default)]
struct FanTrack {
    /// None until two reads agree: the very first one can be a miscount too
    shown: Option<u32>,
    /// a speed no other measurement has borne out yet, how many that has gone on for, and when the
    /// last of them was read
    waiting: Option<(u32, u8, Instant)>,
    at: Option<Instant>,
}

/// The chip measures a fan about once a second and holds the value until then (1,031 ms, at most
/// 1,091, NCT6796D-S, 2026-12-23): of two reads closer together than this the second may be the same
/// measurement again and says nothing new.
const FAN_MEASUREMENT: Duration = Duration::from_millis(1200);

impl FanTrack {
    /// The speed to show for this read, None while there is none to trust yet.
    fn next(&mut self, rpm: u32, now: Instant) -> Option<u32> {
        // after a pause in reading the old speed says nothing
        if self.at.is_none_or(|t| now.duration_since(t) > Duration::from_secs(10)) {
            *self = FanTrack::default();
        }
        self.at = Some(now);
        let near = |to: u32| rpm.abs_diff(to) * 4 <= to;
        let fits = self.shown.is_some_and(near);
        if !fits && self.waiting.is_some_and(|(_, _, t)| now.duration_since(t) < FAN_MEASUREMENT) {
            return self.shown;
        }
        // a fan that spins up fast never agrees with itself: the third measurement counts as it is
        if fits || self.waiting.is_some_and(|(w, n, _)| near(w) || n >= 2) {
            self.waiting = None;
            self.shown = Some(rpm);
        } else {
            self.waiting = Some((rpm, self.waiting.map_or(1, |(_, n, _)| n + 1), now));
        }
        self.shown
    }
}

/// A second Nuvoton chip on the other config port whose rails a board table names, read through a
/// PawnIO instance of its own that stays on that port (`ring0::module_own`).
struct Second {
    m: Module,
    chip: &'static str,
    base: u16,
    mon: Monitor,
}

/// The second chip's voltages and temperatures in one sample.
#[derive(Clone, Debug, Default)]
pub struct SecondSample {
    pub chip: String,
    pub volts: Vec<Volt>,
    pub temps: Vec<Temp>,
}

/// Chip IDs (register 0x20/0x21) of Nuvoton chips with the NCT6779D-style hardware monitor.
/// Exact IDs first (as LibreHardwareMonitor names them), then the ID families of the Linux nct6775
/// driver, which ignores the low 3 revision bits (`id & 0xFFF8`). Seen on this PC: 0xD42B
/// (NCT6798D, ASUS ROG STRIX Z690-A GAMING WIFI D4).
fn nuvoton_chip(id: u16) -> Option<(&'static str, usize)> {
    Some(match id {
        0xC913 => ("NCT6792D-A", 6),
        0xD42A => ("NCT6796D-R", 6),
        // NCT6799D family, revision 6: HWiNFO names it NCT6701D (ASUS ROG CROSSHAIR X870E HERO, 2026-12-16);
        // fans, voltages and temperatures sit where the NCT6799D has them
        0xD806 => ("NCT6701D", 7),
        // NCT6799D family, revision 2: HWiNFO names it NCT6796D-S (ASRock X670E Taichi Carrara,
        // 2026-12-21); fans, voltages and temperatures sit where the NCT6799D has them
        0xD802 => ("NCT6796D-S", 7),
        _ => match id & 0xFFF8 {
            0xC560..=0xC568 => ("NCT6779D", 5),
            0xC800 => ("NCT6791D", 6),
            0xC910 => ("NCT6792D", 6),
            0xD120 => ("NCT6793D", 6),
            0xD350 => ("NCT6795D", 6),
            0xD420 => ("NCT6796D", 6),
            0xD428 => ("NCT6798D", 7),
            0xD450 => ("NCT6797D", 7),
            0xD800 => ("NCT6799D", 7),
            _ => return None,
        },
    })
}

/// Nuvoton chips whose hardware monitor is an embedded controller, as the Linux nct6683 driver
/// groups them (`id & 0xFFF0`). Seen: NCT6687D on an MSI B850M POWER (MS-7E83).
fn nuvoton_ec_chip(id: u16) -> Option<&'static str> {
    match id & 0xFFF0 {
        0xC730 => Some("NCT6683D"),
        0xD440 => Some("NCT6686D"),
        0xD590 => Some("NCT6687D"),
        _ => None,
    }
}

/// NCT668x registers (Linux nct6683): fan input config (bit 7 = in use), fan RPM (16 bit, big
/// endian, already in RPM), board customer ID.
const EC_FANIN_CFG: u16 = 0xA00;
const EC_FAN_RPM: u16 = 0x140;
const EC_CUSTOMER_ID: u16 = 0x602;
const EC_FANS: usize = 16;
const EC_FAN_NAMES: [&str; EC_FANS] = ["FAN1", "FAN2", "FAN3", "FAN4", "FAN5", "FAN6", "FAN7", "FAN8", "FAN9", "FAN10", "FAN11", "FAN12", "FAN13", "FAN14", "FAN15", "FAN16"];
/// MSI's header names for the first eight inputs (as LibreHardwareMonitor labels the NCT6687D).
const MSI_FAN_NAMES: [&str; 8] = ["CPU_FAN1", "PUMP_FAN1", "SYS_FAN1", "SYS_FAN2", "SYS_FAN3", "SYS_FAN4", "SYS_FAN5", "SYS_FAN6"];

/// Customer IDs the Linux nct6683 driver knows as MSI.
fn msi_customer(id: u16) -> bool {
    matches!(id, 0x200 | 0x201 | 0x207 | 0x20D)
}

/// (label, RPM register) of the fan inputs an NCT668x has in use. MSI's firmware leaves the "in use"
/// bit clear on every input (seen on a B850M POWER with a fan spinning on input 0), so with none
/// marked we take the first eight, as LibreHardwareMonitor does for the NCT6687D; inputs that read
/// 0 RPM are left out later like on the other chips.
fn ec_fans(cfg: &[u8], customer: u16) -> Vec<(&'static str, u16)> {
    let name = |i: usize| if msi_customer(customer) && i < 8 { MSI_FAN_NAMES[i] } else { EC_FAN_NAMES[i] };
    let used: Vec<usize> = cfg.iter().take(EC_FANS).enumerate().filter(|(_, c)| **c != 0xFF && **c & 0x80 != 0).map(|(i, _)| i).collect();
    let used = if used.is_empty() { (0..8).collect() } else { used };
    used.into_iter().map(|i| (name(i), EC_FAN_RPM + 2 * i as u16)).collect()
}

/// Temperature channels of the NCT6687D on MSI boards (0x100 + 2i: whole degrees, then bit 7 of the
/// next byte = +0.5), with LibreHardwareMonitor's names. Channels that read 0 are not wired.
const MSI_TEMPS: [(&str, u16); 7] = [
    (tk!("CPU 温度（主板测得）"), 0x100),
    (tk!("主板温度"), 0x102),
    (tk!("供电模块（MOS）温度"), 0x104),
    (tk!("芯片组温度"), 0x106),
    (tk!("CPU 插座温度"), 0x108),
    (tk!("PCIe 插槽温度"), 0x10A),
    (tk!("M.2 插槽温度"), 0x10C),
];

/// Monitor channels of an NCT668x (Linux nct6683): channel i reads at 0x100 + 2i, and its source is
/// MON_CFG 0x1A0 + i (low 7 bits; 0 = off). Sources from 0x60 up are voltages.
const EC_MON: u16 = 0x100;
const EC_MON_CFG: u16 = 0x1A0;
const EC_MONS: u16 = 32;
const EC_VOLT_SRC: [&str; 23] = [
    "VCC", "VSB", "AVSB", "VTT", "VBAT", "VREF", "VIN0", "VIN1", "VIN2", "VIN3", "VIN4", "VIN5", "VIN6", "VIN7", "VIN8", "VIN9", "VIN10",
    "VIN11", "VIN12", "VIN13", "VIN14", "VIN15", "VIN16",
];

/// (source, register) of the channels that measure a voltage, from the 32 MON_CFG bytes.
fn ec_volt_channels(cfg: &[u8]) -> Vec<(&'static str, u16)> {
    cfg.iter()
        .take(EC_MONS as usize)
        .enumerate()
        .filter_map(|(i, c)| {
            let src = (*c & 0x7F) as usize;
            (*c != 0xFF && src >= 0x60).then(|| EC_VOLT_SRC.get(src - 0x60)).flatten().map(|s| (*s, EC_MON + 2 * i as u16))
        })
        .collect()
}

/// Volts at the chip's pin: whole 16 mV steps in the first byte, 1 mV steps in the top nibble of
/// the second (as LibreHardwareMonitor reads it). Unlike Linux nct6683 we don't double VCC / VSB /
/// AVSB / VBAT: on the B850M POWER the plain value already matched HWiNFO (VCC 0xCD 0xC0 = 3.292 V,
/// HWiNFO +3.3V 3.296 V; VBAT 0xC4 0x00 = 3.136 V, HWiNFO 3.136 V).
fn ec_volt(hi: u8, lo: u8) -> f64 {
    (hi as f64 * 16.0 + (lo >> 4) as f64) / 1000.0
}

/// (label, multiplier) of a voltage source; None for board inputs whose divider we don't know.
/// The rails inside the chip are the same everywhere; VIN0–VIN4 are wired by the board maker, and
/// MSI's NCT6687D wiring was matched against HWiNFO on a B850M POWER (VIN0 1.002 V × 12 = +12V
/// 12.02 V, VIN1 1.010 V × 5 = +5V 5.05 V, VIN2 = CPU NB/SoC 1.226 V, VIN3 0.702 V × 2 = CPU VDDIO
/// 1.404 V, VIN4 = Vcore, the only one that moves with load). VIN5–VIN7 HWiNFO doesn't show either.
fn ec_volt_label(src: &str, msi: bool) -> Option<(&'static str, f64)> {
    Some(match (src, msi) {
        ("VIN0", true) => ("+12V", 12.0),
        ("VIN1", true) => ("+5V", 5.0),
        ("VIN2", true) => (tk!("CPU SoC 电压"), 1.0),
        ("VIN3", true) => (tk!("CPU 内存接口电压（VDDIO）"), 2.0),
        ("VIN4", true) => (tk!("CPU 核心电压（Vcore）"), 1.0),
        ("VCC", _) => ("+3.3V", 1.0),
        ("VSB", _) => (tk!("+3.3V 待机（3VSB）"), 1.0),
        ("AVSB", _) => (tk!("模拟待机电压（AVSB）"), 1.0),
        ("VTT", _) => ("VTT", 1.0),
        ("VBAT", _) => (tk!("主板电池（VBAT）"), 1.0),
        ("VREF", _) => (tk!("参考电压（VREF）"), 1.0),
        _ => return None,
    })
}

/// An NCT668x board table, checked against HWiNFO on that board: what each monitor source measures
/// and the fan headers' names. Other makers' boards (no MSI customer ID, no table) show fans only.
struct EcBoard {
    /// upper-case part of the SMBIOS type-2 manufacturer
    maker: &'static str,
    /// SMBIOS type-2 product names, upper case
    products: &'static [&'static str],
    chip: &'static str,
    /// temperature sources to show (MON_CFG low 7 bits): (source, label); whichever channel the
    /// firmware gave that source is read
    temps: &'static [(u8, &'static str)],
    /// voltage sources to show (`EC_VOLT_SRC` names): (source, label, multiplier); others hidden
    volts: &'static [(&'static str, &'static str, f64)],
    /// header names of fan inputs: (channel id, label)
    fans: &'static [(&'static str, &'static str)],
    /// the chip on the other config port whose rails a `BoardMap` names (`nuvoton_chip`'s name), read
    /// beside this one; only boards that have one, so other boards' second port is never touched
    second: Option<&'static str>,
}

const EC_BOARDS: &[EcBoard] = &[
    // ASRock X870E Taichi OCF (Ryzen 7 9800X3D, BIOS 1.03, customer ID 0x1656), checked against
    // HWiNFO 8.60 on 2026-12-20. MON_CFG 0x1A0… = 38 08 09 46 0A 66 0C 0D 69 6B 6C 39 3A 3B 62 63 64
    // 6D; per source HWiNFO's name and value, every one 1:1 with the register: 0x08 Motherboard
    // 50.5 °C, 0x09 "T15" 50.5 (hidden: HWiNFO doesn't know it either), 0x46 CPU 60 (56–68 in both),
    // 0x0A MOS 45.5, 0x0C / 0x0D T_SENSOR1 / T_SENSOR2 42.5 / 43.5; VIN0 Vcore 1.216 V (1.2–1.36
    // with load in both), VIN3 1.664 (HWiNFO "VIN3", hidden), VIN5 VDDCR_SOC_RUN 1.264 (SVI3 SoC
    // 1.243), VIN6 VDD_MISC 1.168 (SVI3 1.150), VIN7 VDDIO_MEM_S3 1.392, AVSB 3.392, VTT = +1.8V PLL
    // 1.856, VBAT 3.360. Sources 0x38–0x3B read 0. Fans 1 / 4 / 6 / 7 are HWiNFO's CPU1 / AIO_PUMP /
    // MOS Fan1 / Chassis1 (1268 / 6417 / 2531 / 3007 RPM in both). The board's second chip, with
    // +12V / +5V / +3.3V, sits on the other config port: see its `BOARDS` entry.
    EcBoard {
        maker: "ASROCK",
        products: &["X870E TAICHI OCF"],
        chip: "NCT6686D",
        temps: &[
            (0x08, tk!("主板温度")),
            (0x46, tk!("CPU 温度（主板测得）")),
            (0x0A, tk!("供电模块（MOS）温度")),
            (0x0C, tk!("外接温度探头 1（T_SENSOR1）")),
            (0x0D, tk!("外接温度探头 2（T_SENSOR2）")),
        ],
        volts: &[
            ("VIN0", tk!("CPU 核心电压（Vcore）"), 1.0),
            ("VIN5", tk!("CPU SoC 电压"), 1.0),
            ("VIN6", tk!("CPU MISC（VDD_MISC）"), 1.0),
            ("VIN7", tk!("CPU 内存接口电压（VDDIO）"), 1.0),
            ("AVSB", tk!("模拟待机电压（AVSB）"), 1.0),
            ("VTT", "1.8V PLL", 1.0),
            ("VBAT", tk!("主板电池（VBAT）"), 1.0),
        ],
        fans: &[
            ("FAN1", tk!("CPU 风扇（CPU1）")),
            ("FAN4", tk!("一体式水冷水泵（AIO_PUMP）")),
            ("FAN6", tk!("供电散热风扇（MOS Fan1）")),
            ("FAN7", tk!("机箱风扇 1（Chassis1）")),
        ],
        second: Some("NCT6796D-S"),
    },
];

fn ec_board(chip: &str, maker: &str, product: &str) -> Option<&'static EcBoard> {
    let (maker, product) = (maker.to_uppercase(), product.trim().to_uppercase());
    EC_BOARDS.iter().find(|b| b.chip == chip && maker.contains(b.maker) && b.products.contains(&product.as_str()))
}

/// (label, register) of a board table's temperatures, from the 32 MON_CFG bytes.
fn ec_board_temps(b: &EcBoard, cfg: &[u8]) -> Vec<(&'static str, u16)> {
    cfg.iter()
        .take(EC_MONS as usize)
        .enumerate()
        .filter(|(_, c)| **c != 0xFF)
        .filter_map(|(i, c)| b.temps.iter().find(|(s, _)| *s == *c & 0x7F).map(|(_, l)| (*l, EC_MON + 2 * i as u16)))
        .collect()
}

/// °C from an NCT668x temperature register pair.
fn ec_temp(hi: u8, lo: u8) -> Option<f64> {
    let t = hi as i8 as f64 + if lo & 0x80 != 0 { 0.5 } else { 0.0 };
    (t > 0.0 && t < 125.0).then_some(t)
}

/// ITE chips with 16-bit fan counters.
fn ite_chip(id: u16) -> Option<(&'static str, usize)> {
    Some(match id {
        0x8613 => ("IT8613E", 5),
        0x8620 => ("IT8620E", 5),
        0x8625 => ("IT8625E", 6),
        0x8628 => ("IT8628E", 5),
        0x8631 => ("IT8631E", 5),
        0x8655 => ("IT8655E", 5),
        0x8665 => ("IT8665E", 6),
        0x8686 => ("IT8686E", 5),
        0x8688 => ("IT8688E", 5),
        0x8689 => ("IT8689E", 6),
        0x8696 => ("IT8696E", 6),
        0x8721 => ("IT8721F", 3),
        0x8728 => ("IT8728F", 3),
        0x8771 => ("IT8771E", 3),
        0x8772 => ("IT8772E", 3),
        0x8790 => ("IT8790E", 3),
        0x8733 => ("IT8792E", 3),
        0x8695 => ("IT87952E", 3),
        _ => return None,
    })
}

/// ITE embedded controllers that laptops put on the LPC config port instead of a Super I/O chip.
/// The GIGABYTE AERO 15 YD's IT5571 answers the Nuvoton entry sequence on slot 1 with 0x5571
/// (ring0-diag, 2026-12-16); the ASUS ROG Strix G513QY has an IT5571 on slot 1 as well. Their fans
/// are read through the maker's WMI interface (asusfan.rs, gbtfan.rs), never through this port.
fn laptop_ec(id: u16) -> Option<&'static str> {
    match id {
        0x5570 => Some("ITE IT5570"),
        0x5571 => Some("ITE IT5571"),
        _ => None,
    }
}

const NUVOTON_FANS: [(&str, u16); 7] = [
    ("SYSFAN", 0x4C0),
    ("CPUFAN", 0x4C2),
    ("AUXFAN0", 0x4C4),
    ("AUXFAN1", 0x4C6),
    ("AUXFAN2", 0x4C8),
    ("AUXFAN3", 0x4CA),
    ("AUXFAN4", 0x4CE),
];
/// (label, low byte register << 8 | high byte register)
const ITE_FANS: [(&str, u16); 6] = [("FAN1", 0x0D18), ("FAN2", 0x0E19), ("FAN3", 0x0F1A), ("FAN4", 0x8081), ("FAN5", 0x8283), ("FAN6", 0x4C4D)];
/// IT8625E / IT8665E keep fan 6 in 0x93/0x94 (LibreHardwareMonitor `FAN_TACHOMETER_REG_ALT`, Linux
/// it87 `IT87_REG_FAN_8665`). Their 0x4C/0x4D are something else: on a BIOSTAR X870E VALKYRIE
/// (IT8625E) they read 0x405F, which would be a bogus 40 RPM.
const ITE_FAN6_ALT: u16 = 0x9394;

/// The tachometer registers of the first `n` fans of an ITE chip.
fn ite_fans(chip: &str, n: usize) -> Vec<(&'static str, u16)> {
    let mut v = ITE_FANS[..n].to_vec();
    if matches!(chip, "IT8625E" | "IT8665E") && n >= 6 {
        v[5].1 = ITE_FAN6_ALT;
    }
    // IT8613E has no fan 1 (Linux it87: "No fan1"; its tachometer inputs are fans 2–5)
    if chip == "IT8613E" {
        v.retain(|f| f.0 != "FAN1");
    }
    v
}

/// RPM from an ITE 16-bit tachometer count.
fn ite_rpm(count: u32) -> u32 {
    if count <= 0x3F || count >= 0xFFFF { 0 } else { 1_350_000 / (count * 2) }
}

/// Friendly name for a fan input (which header it is wired to depends on the board).
pub fn fan_label(raw: &str) -> String {
    match raw {
        "CPUFAN" => tr!("CPU 风扇（CPUFAN）"),
        "SYSFAN" => tr!("机箱风扇（SYSFAN）"),
        "CPU_FAN1" => tr!("CPU 风扇（CPU_FAN1）"),
        "PUMP_FAN1" => tr!("水泵风扇（PUMP_FAN1）"),
        r if r.starts_with("SYS_FAN") => tr!("机箱风扇 {n}（{r}）", n = &r[7..], r),
        r if r.starts_with("AUXFAN") => tr!("辅助风扇 {n}（{r}）", n = &r[6..], r),
        r if r.starts_with("FAN") => tr!("风扇 {n}", n = &r[3..]),
        r => r.into(),
    }
}

// ------------------------------------------------------------------ voltages and temperatures
//
// Registers from the Linux hwmon drivers it87 / nct6775 and LibreHardwareMonitor (`IT87XX.cs`,
// `Nct677X.cs`, MPL-2.0, Copyright (C) LibreHardwareMonitor and Contributors). ITE: 8-bit voltage
// inputs at 0x20–0x28 and 0x2F (AVCC3), signed °C at 0x29–0x2E. Nuvoton NCT6779D and later: 8 mV
// voltage inputs at 0x480–0x48F (VBAT at 0x488 only valid while bank-0 register 0x5D bit 0 is set),
// and the fixed per-source temperature registers 0x490 SYSTIN, 0x491 CPUTIN, 0x492–0x495 AUXTIN0–3,
// 0x496 TSENSOR (NCT6798D/NCT6799D).

/// One voltage input.
#[derive(Clone, Copy, Debug, PartialEq)]
struct VIn {
    /// the chip's input name: stable id, and the label when the use is unknown
    id: &'static str,
    reg: u16,
    /// rail name (tk!-marked, translated where shown); None = unknown use, shown at the pin voltage
    label: Option<&'static str>,
    /// rail voltage = pin voltage × mul (1 + Ri/Rf of the divider, chip-internal or on the board)
    mul: f64,
}

/// One temperature input.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TIn {
    id: &'static str,
    reg: u16,
    /// tk!-marked name; None = "温度 {id}"
    label: Option<&'static str>,
}

/// What to read for voltages and temperatures on this chip and board.
#[derive(Clone, Debug, PartialEq)]
struct Monitor {
    /// volts per ADC step
    gain: f64,
    volts: Vec<VIn>,
    temps: Vec<TIn>,
    /// Nuvoton: VBAT (0x488) only counts while 0x5D bit 0 is set
    vbat_gate: bool,
}

const ITE_VIN: [(&str, u16); 10] = [
    ("VIN0", 0x20),
    ("VIN1", 0x21),
    ("VIN2", 0x22),
    ("VIN3", 0x23),
    ("VIN4", 0x24),
    ("VIN5", 0x25),
    ("VIN6", 0x26),
    ("3VSB", 0x27),
    ("VBAT", 0x28),
    ("AVCC3", 0x2F),
];

/// ADC step, number of voltage inputs and of temperature inputs of an ITE chip (LibreHardwareMonitor
/// `IT87XX.cs`). IT8625E: LibreHardwareMonitor lists 7 voltages; 3VSB, VBAT and AVCC3 (inputs 7–9)
/// read 3.37 / 3.28 / 3.32 V on a BIOSTAR X870E VALKYRIE, the same as HWiNFO, so they are read too.
/// Voltage inputs stop at AVCC3 and temperatures at 0x2E, where some chips overlap the two lists.
fn ite_monitor(chip: &str) -> (f64, usize, usize) {
    match chip {
        // HWiNFO 8.60 on a Minisforum BD790i (2026-12-18): VBAT 3.205 V, AVCC3 3.248 V, VIN2 2.006 V,
        // VIN5 1.755 V = 147 / 149 / 184 / 161 steps of 10.9 mV (×2 for VBAT and AVCC3), as RigWise read
        // them; 11 or 12 mV give 3.23 / 3.53 V for VBAT
        "IT8613E" => (0.0109, 10, 3),
        "IT8625E" => (0.011, 10, 3),
        "IT8792E" | "IT87952E" => (0.011, 9, 3),
        "IT8655E" | "IT8665E" => (0.0109, 9, 6),
        "IT8628E" | "IT8689E" | "IT8696E" => (0.012, 10, 6),
        "IT8686E" | "IT8688E" => (0.012, 10, 6),
        "IT8631E" => (0.012, 9, 2),
        "IT8620E" | "IT8721F" | "IT8728F" | "IT8771E" | "IT8772E" => (0.012, 9, 3),
        // IT8790E: 12 mV in Linux' it87 (FEAT_12MV_ADC); LibreHardwareMonitor's default step, 16 mV,
        // gave 4.4 V for a 3.3 V rail
        _ => (0.012, 9, 3),
    }
}

/// Generic ITE inputs: 3VSB, VBAT and AVCC3 are halved inside the chip; the rest depend on the board.
fn ite_generic(chip: &str) -> Monitor {
    let (gain, nv, nt) = ite_monitor(chip);
    let volts = ITE_VIN[..nv]
        .iter()
        // IT8613E has no VIN3 pin (Linux it87 skips in3 there)
        .filter(|&&(id, _)| !(chip == "IT8613E" && id == "VIN3"))
        .map(|&(id, reg)| match id {
            "3VSB" => VIn { id, reg, label: Some(tk!("+3.3V 待机（3VSB）")), mul: 2.0 },
            "VBAT" => VIn { id, reg, label: Some(tk!("主板电池（VBAT）")), mul: 2.0 },
            "AVCC3" => VIn { id, reg, label: Some("AVCC3"), mul: 2.0 },
            _ => VIn { id, reg, label: None, mul: 1.0 },
        })
        .collect();
    const TMPIN: [&str; 6] = ["TMPIN1", "TMPIN2", "TMPIN3", "TMPIN4", "TMPIN5", "TMPIN6"];
    let temps = (0..nt).map(|i| TIn { id: TMPIN[i], reg: 0x29 + i as u16, label: None }).collect();
    Monitor { gain, volts, temps, vbat_gate: false }
}

/// Nuvoton NCT6779D+ voltage pins in register order (Linux nct6775 `nct6779_in_names`).
const NCT_VIN: [&str; 16] = ["CPUVCORE", "VIN1", "AVSB", "3VCC", "VIN0", "VIN8", "VIN4", "3VSB", "VBAT", "VTT", "VIN5", "VIN6", "VIN2", "VIN3", "VIN7", "VIN9"];

fn nuvoton_generic(chip: &str) -> Monitor {
    let n = if chip == "NCT6779D" { 15 } else { 16 };
    let volts = NCT_VIN[..n]
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let reg = 0x480 + i as u16;
            // AVSB, 3VCC, 3VSB and VBAT are halved inside the chip (LibreHardwareMonitor: 34/34)
            match id {
                "CPUVCORE" => VIn { id, reg, label: Some(tk!("CPU 核心（Vcore）")), mul: 1.0 },
                "AVSB" => VIn { id, reg, label: Some("AVSB"), mul: 2.0 },
                "3VCC" => VIn { id, reg, label: Some(tk!("+3.3V（3VCC）")), mul: 2.0 },
                "3VSB" => VIn { id, reg, label: Some(tk!("+3.3V 待机（3VSB）")), mul: 2.0 },
                "VBAT" => VIn { id, reg, label: Some(tk!("主板电池（VBAT）")), mul: 2.0 },
                "VTT" => VIn { id, reg, label: Some("VTT"), mul: 1.0 },
                _ => VIn { id, reg, label: None, mul: 1.0 },
            }
        })
        .collect();
    let mut temps = vec![
        TIn { id: "SYSTIN", reg: 0x490, label: Some(tk!("主板（SYSTIN）")) },
        TIn { id: "CPUTIN", reg: 0x491, label: Some(tk!("CPU 插座附近（CPUTIN）")) },
        TIn { id: "AUXTIN0", reg: 0x492, label: None },
        TIn { id: "AUXTIN1", reg: 0x493, label: None },
        TIn { id: "AUXTIN2", reg: 0x494, label: None },
        TIn { id: "AUXTIN3", reg: 0x495, label: None },
    ];
    if matches!(chip, "NCT6798D" | "NCT6799D" | "NCT6701D" | "NCT6796D-S") {
        temps.push(TIn { id: "TSENSOR", reg: 0x496, label: Some(tk!("外接温度探头（T_SENSOR）")) });
    }
    Monitor { gain: 0.008, volts, temps, vbat_gate: true }
}

/// Board-specific rail names and dividers, matched on the SMBIOS baseboard maker and product.
struct BoardMap {
    /// upper-case part of the SMBIOS type-2 manufacturer
    maker: &'static str,
    /// SMBIOS type-2 product names, upper case
    products: &'static [&'static str],
    chip: &'static str,
    /// voltage inputs to show: (input id, label, mul); inputs not listed are hidden; empty = the chip's
    /// generic list (raw pin voltages)
    volts: &'static [(&'static str, &'static str, f64)],
    /// temperature inputs to show: (input id, label, register); register 0 = where the chip's generic list
    /// has that input, otherwise a register outside it (Nuvoton's 0x497–0x4A2 are wired per board);
    /// empty = the chip's generic list
    temps: &'static [(&'static str, &'static str, u16)],
    /// header names of fan inputs: (channel id, label); channels not listed keep the chip's name
    fans: &'static [(&'static str, &'static str)],
}

/// The ROG CROSSHAIR X870E boards' NCT6701D rails (HERO and APEX, both checked; see their entries).
const CROSSHAIR_X870E_VOLTS: &[(&str, &str, f64)] = &[
    ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.11),
    ("VIN1", "+5V", 5.0),
    ("AVSB", "AVSB", 2.0),
    ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
    ("VIN0", "+12V", 12.0),
    ("VIN8", tk!("CPU MISC（VDD_MISC）"), 1.11),
    ("VIN4", tk!("CPU SoC（VSOC）"), 1.11),
    ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
    ("VBAT", tk!("主板电池（VBAT）"), 2.0),
    ("VTT", "VTT", 2.0),
    ("VIN5", tk!("芯片组 1 供电（VDD）"), 2.0),
    ("VIN6", tk!("芯片组 2 供电（VDD）"), 2.0),
    ("VIN2", tk!("芯片组待机供电"), 1.0),
    ("VIN3", tk!("内存控制器供电（VDDIO / MC）"), 1.11),
    ("VIN7", "1.8V PLL", 1.0 + 17.0 / 36.0),
];

const BOARDS: &[BoardMap] = &[
    // Minisforum BD790i (Ryzen 9 7945HX; SMBIOS board "Meigao Innovation Technology (Shen Zhen) Co.,
    // Ltd" DRFXI, system "Micro Computer (HK) Tech Limited"), checked against HWiNFO 8.60 on 2026-12-18:
    // HWiNFO names fans 2–5 System2 / System / CPU / SSD (1149 / 1767 / 2191 / 2848 RPM in both) and
    // TMPIN1–3 System1 / System2 / CPU (TMPIN3 follows Tctl: 80 °C in both). VIN0 is HWiNFO's Vcore
    // (1.319 V, 3 % above the CPU's SVI3 VDD 1.284 V, like the X870E VALKYRIE below). VIN1 (HWiNFO
    // "Vccp2", 1.09 V), VIN2 (its "+3.3V", shown at 2.006 V without a divider), VIN4, VIN5 and VIN6
    // (not listed by HWiNFO) are unknown and hidden.
    BoardMap {
        maker: "MEIGAO",
        products: &["DRFXI"],
        chip: "IT8613E",
        volts: &[
            ("VIN0", tk!("CPU 核心（Vcore）"), 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("AVCC3", "AVCC3", 2.0),
        ],
        temps: &[("TMPIN1", tk!("主板 1（System1）"), 0), ("TMPIN2", tk!("主板 2（System2）"), 0), ("TMPIN3", "CPU", 0)],
        fans: &[
            ("FAN2", tk!("系统风扇 2（System2）")),
            ("FAN3", tk!("系统风扇（System）")),
            ("FAN4", tk!("CPU 风扇（CPU）")),
            ("FAN5", tk!("SSD 风扇（SSD）")),
        ],
    },
    // Checked on this board (Ryzen 9 7950X3D, 2026-12-13) against HWiNFO 8.60 and the CPU's own SVI3
    // telemetry: Vcore, VIN4 and VSOC read 4 % above SVI3 VDD / MISC / SOC (HWiNFO shows the same
    // numbers), VIN2 is the 12 V rail (12.2 V through 10k/2k). VIN3 and VIN5 (1.83 V, not VDDP) are
    // unknown and hidden. So is VIN1, which LibreHardwareMonitor calls "DIMM" on the X670E VALKYRIE:
    // DDR5 modules make VDD / VDDQ on the module (PMIC), out of the board's reach, and on this PC
    // (G.Skill F5-6000J3040G32G running its EXPO profile, 1.40 V) VIN1 read 1.298 V, bit for bit the
    // same as VSOC, at idle and during a memory copy (2026-12-17, 60 samples; SVI3 SOC 1.236 V).
    BoardMap {
        maker: "BIOSTAR",
        products: &["X870E VALKYRIE"],
        chip: "IT8625E",
        volts: &[
            ("VIN0", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN2", "+12V", 6.0),
            ("VIN4", tk!("CPU MISC（VDD_MISC）"), 1.0),
            ("VIN6", tk!("CPU SoC（VSOC）"), 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("AVCC3", "AVCC3", 2.0),
        ],
        temps: &[("TMPIN1", "CPU", 0), ("TMPIN2", tk!("供电模块（VRM）"), 0), ("TMPIN3", tk!("主板（System）"), 0)],
        fans: &[],
    },
    // LibreHardwareMonitor `SuperIOHardware.cs`, Model.X670E_Valkyrie (MPL-2.0, Copyright (C)
    // LibreHardwareMonitor and Contributors). Its note: "The biostar utility shows CPU MISC Voltage"
    // for input 4. Not checked here; 3VSB / VBAT / AVCC3 are the chip's own inputs.
    BoardMap {
        maker: "BIOSTAR",
        products: &["X670E VALKYRIE"],
        chip: "IT8625E",
        volts: &[
            ("VIN0", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", tk!("内存（DIMM）"), 1.0),
            ("VIN2", "+12V", 6.0),
            ("VIN4", tk!("CPU MISC（VDD_MISC）"), 1.0),
            ("VIN5", "VDDP", 1.0),
            ("VIN6", tk!("CPU SoC（VSOC）"), 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("AVCC3", "AVCC3", 2.0),
        ],
        temps: &[("TMPIN1", "CPU", 0), ("TMPIN2", tk!("供电模块（VRM）"), 0), ("TMPIN3", tk!("主板（System）"), 0)],
        fans: &[],
    },
    // Checked on this board (Ryzen 7 9700X, BIOS 2306, 2026-12-16) against HWiNFO 8.50 read at the same
    // moment, four rounds: Vcore, VIN8, VIN4 and VIN3 read 1.11 × the pin voltage in HWiNFO, to the last
    // digit (Vcore 1.224 V → 1.3587 V), and then agree with the CPU's own SVI3 telemetry (VDD 1.365, MISC
    // 1.10, SoC 1.25 V); +5V 4:1 and +12V 11:1 as on ASUS' Intel boards; VTT and the two Promontory 21
    // chipsets' VDD through 1:1. VIN7 is the 1.8V PLL rail through 17:36, as LibreHardwareMonitor has it
    // for the sister board ROG CROSSHAIR X870E APEX (same chip, and the same wiring as found here for
    // every other rail): 1.24 V at the pin → 1.8256 V, HWiNFO 1.8262 V (2026-12-16, 75 paired samples; the
    // rail never moved, so this is one point). VIN9 is hidden. Temperatures: SYSTIN = HWiNFO "Motherboard",
    // the T_SENSOR header is 0x4A2
    // (32 °C in both), 0x496 is HWiNFO's unnamed "Temp9"; CPUTIN copies SYSTIN and AUXTIN0–3 are hidden by
    // HWiNFO too.
    BoardMap {
        maker: "ASUS",
        products: &["ROG CROSSHAIR X870E HERO"],
        chip: "NCT6701D",
        volts: CROSSHAIR_X870E_VOLTS,
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0), ("TSENSOR", tk!("外接温度探头（T_SENSOR）"), 0x4A2)],
        fans: &[],
    },
    // Checked on this board (Ryzen 9 9950X, BIOS 2103, 2026-12-19) against HWiNFO 8.44 read at the same
    // time: every rail HWiNFO names sits on the HERO's input with the HERO's divider (CPUVCORE 1.152 V at
    // the pin, VIN8 0.992, VIN4 1.064, VIN3 1.256 → Vcore / VMISC / CPU SOC / CPU VDDIO / MC through
    // 1.11; VIN1 1.016 → +5V 5.08; VIN0 1.0 → +12V 12; VIN5 / VIN6 0.528 → Chipset0 / 1 VDD 1.056; VIN2
    // = CHIPSET Standby 1.048; VIN7 1.232 → 1.8V PLL 1.8144; VTT 1.672 → 3.344), so it shares the
    // table. SYSTIN = HWiNFO "Motherboard" (41 °C in both); 0x496 is HWiNFO's unnamed "Temp9" again and
    // stays hidden; nothing was plugged into a T_SENSOR header, so 0x4A2 (the HERO's) is unchecked.
    // Fans in use: CPUFAN = HWiNFO "CPU" (1366 / 1373 RPM), AUXFAN1 = its "Chassis3/XF" (3284 / 3325).
    // The firmware locks the monitor I/O space (0x28 bit 4) as on other ASUS boards: these readings were
    // taken while HWiNFO, with its LPC access on, had cleared the lock (RigWise clears it itself since
    // 2026-12-21, `unlock_monitor`).
    BoardMap {
        maker: "ASUS",
        products: &["ROG CROSSHAIR X870E APEX"],
        chip: "NCT6701D",
        volts: CROSSHAIR_X870E_VOLTS,
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0), ("TSENSOR", tk!("外接温度探头（T_SENSOR）"), 0x4A2)],
        fans: &[("CPUFAN", tk!("CPU 风扇（CPU_FAN）")), ("AUXFAN1", tk!("机箱风扇 3（CHA_FAN3）"))],
    },
    // Checked on this board (Ryzen 7 9800X3D, BIOS 3902, NCT6799D, 2026-12-20) against HWiNFO 8.60,
    // sampled at the same time (RigWise once a second, HWiNFO every 2 s): the X870E boards' rails
    // with their dividers (CPUVCORE 1.184 V at the pin → Vcore 1.3142, VIN8 1.0 → VMISC 1.110, VIN4
    // 1.12 → CPU SOC 1.2432, VIN3 1.272 / 1.28 → CPU VDDIO / MC 1.412 / 1.421; HWiNFO multiplies by
    // 1.110011, RigWise's 1.11 is 0.001 % lower; VIN1 1.016 → +5V 5.08, VIN0 1.008 → +12V 12.096,
    // VTT 1.656 → 3.312, VIN5 / VIN6 0.528 → Chipset0 / 1 +1.05V 1.056), except two: VIN2 is
    // HWiNFO's 1.8V_ALW through 36:47 (1.032 → 1.8225 and 1.024 → 1.8083, both exact), not a
    // chipset standby rail at 1:1, and VIN7 is named 1.8V_RUN here (1.232 → 1.814, 1.224 → 1.803,
    // HWiNFO's divider 1000/679 against 17:36, 0.6 mV apart). VIN9 (0.776 V, shown raw) and VHIF stay
    // hidden. SYSTIN = HWiNFO "Motherboard" (38 °C in both); 0x496 is its unnamed "Temp9" (26 °C)
    // again, CPUTIN (46–47 °C) is no reading HWiNFO shows (its "CPU", 50–60 °C, followed the load),
    // and nothing is plugged into a T_SENSOR header. Fans in use: CPUFAN = HWiNFO "CPU" (1131 →
    // 1928 RPM while the fan sped up, in step), AUXFAN3 = its "Water Pump+ 1" (3132–3146 RPM). These
    // readings were taken while HWiNFO ran. Without it this BIOS locks the monitor I/O space as the
    // APEX's does: after a restart, before HWiNFO was opened, live_superio found 0x28 bit 4 set and
    // read nothing, with ASUS's AsusFanControlService running (it doesn't clear the lock); since
    // 2026-12-21 `unlock_monitor` clears it.
    BoardMap {
        maker: "ASUS",
        products: &["ROG CROSSHAIR X670E EXTREME"],
        chip: "NCT6799D",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.11),
            ("VIN1", "+5V", 5.0),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+12V", 12.0),
            ("VIN8", tk!("CPU MISC（VDD_MISC）"), 1.11),
            ("VIN4", tk!("CPU SoC（VSOC）"), 1.11),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("VTT", "VTT", 2.0),
            ("VIN5", tk!("芯片组 1 供电（VDD）"), 2.0),
            ("VIN6", tk!("芯片组 2 供电（VDD）"), 2.0),
            ("VIN2", "1.8V_ALW", 1.0 + 36.0 / 47.0),
            ("VIN3", tk!("内存控制器供电（VDDIO / MC）"), 1.11),
            ("VIN7", "1.8V_RUN", 1.0 + 17.0 / 36.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[("CPUFAN", tk!("CPU 风扇（CPU_FAN）")), ("AUXFAN3", tk!("水泵（W_PUMP+）"))],
    },
    // Checked on this board (Ryzen 7 7700X, BIOS 3602, chip ID 0xD802, 2026-12-21) against HWiNFO 8.54's
    // shared memory, which names the chip NCT6799D here: CPUVCORE is Vcore 1:1 (HWiNFO's readings are
    // whole 8 mV steps), not through 1.11 as on the CROSSHAIR boards; VIN1 0.984 V at the pin → +5V
    // 4.9397 (×5.02), VIN0 1.0 → +12V 11.98 (×11.98), VTT 1.672 → 3.344, VIN5 0.68 → CPU VDDIO / MC
    // 1.36, VIN6 0.56 → VMISC 1.12 (SVI3 MISC 1.110 V), VIN2 1.024 → 1.8V Standby 1.8083 (36:47, as
    // the X670E EXTREME's 1.8V_ALW). VIN8 1.024, VIN4 0.648, VIN3 0.224 and VIN9 0.752 V have no name
    // in HWiNFO either, VIN7 (2.04 V) it doesn't show: hidden. Its "CPU SOC" (1.264 V) and VHIF are on
    // none of these inputs. VBAT 3.296 V in both, but only once HWiNFO had switched the battery
    // monitor on (0x5D bit 0). SYSTIN = HWiNFO "Motherboard" (40 °C in both); 0x496 is its unnamed
    // "Temp9" (24 °C), CPUTIN (45 °C) is no reading HWiNFO shows, AUXTIN1 / 2 read 7 / 19 °C (nothing
    // connected). Fans, five paired reads equal to the last RPM: SYSFAN = "Chassis" (1548–3103),
    // CPUFAN = "CPU" (1748–1959); nothing on the pump header. This BIOS doesn't lock the monitor I/O
    // space (read before HWiNFO was opened).
    BoardMap {
        maker: "ASUS",
        products: &["ROG STRIX B650E-I GAMING WIFI"],
        chip: "NCT6796D-S",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", "+5V", 5.02),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+12V", 11.98),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("VTT", "VTT", 2.0),
            ("VIN5", tk!("内存控制器供电（VDDIO / MC）"), 2.0),
            ("VIN6", tk!("CPU MISC（VDD_MISC）"), 2.0),
            ("VIN2", "1.8V Standby", 1.0 + 36.0 / 47.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[("CPUFAN", tk!("CPU 风扇（CPU_FAN）"))],
    },
    // Checked on this board (Ryzen 7 7800X3D, BIOS 3842, chip ID 0xD802 at 0x290, 2026-12-25) against HWiNFO
    // 8.70's shared memory, which names the chip NCT6799D, 40 reads within 0.6 s of one of its own: the
    // B650E-I's rails and dividers. AVSB, 3VCC, 3VSB, VBAT, VTT, VIN0 (1.016 V at the pin → +12V 12.1717),
    // VIN5 (0.704 → CPU VDDIO / MC 1.408), VIN6 (0.552 → VMISC 1.104; SVI3 MISC 1.080) and VIN2 (1.032 →
    // 1.8V Standby 1.8225) agree to one 8 mV step at the pin, VIN1 (1.016 → +5V 5.1003) as well; CPUVCORE is
    // Vcore 1:1 (1.032–1.112 V there, 1.032–1.128 here, it follows the load). VIN8 1.032, VIN4 0.4, VIN3 0.248
    // and VIN9 0.656 V have no name in HWiNFO either, VIN7 (2.04 V) it doesn't show: hidden. Its "CPU SOC"
    // (1.264 V) and VHIF are on none of these inputs. VBAT 3.328 V in both, but only once HWiNFO had switched
    // the battery monitor on (0x5D = 00 before). SYSTIN = HWiNFO "Motherboard" (45 °C in both); 0x496 is its
    // unnamed "Temp9" (24 °C); CPUTIN (49–50 °C), AUXTIN0 (67 °C, constant) and AUXTIN1 / 2 (5 / 20 °C) are no
    // readings HWiNFO shows; its "CPU" (49–70 °C) and "Temp14" (12 °C) are on none of these. Fans, 24 paired
    // reads: CPUFAN = "CPU" (1032–1590 RPM), AUXFAN3 = "Chipset" (5696–5869), AUXFAN4 = "AIO Pump" (1433–1461),
    // on average 1.8, 0.6 and 0.6 % apart. This BIOS locks the monitor I/O space at the start: 0x28 bit 4 was
    // set at RigWise's first read, with HWiNFO running but its LPC access off, and nothing set it again.
    BoardMap {
        maker: "ASUS",
        products: &["ROG STRIX X670E-I GAMING WIFI"],
        chip: "NCT6796D-S",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", "+5V", 5.02),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+12V", 11.98),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("VTT", "VTT", 2.0),
            ("VIN5", tk!("内存控制器供电（VDDIO / MC）"), 2.0),
            ("VIN6", tk!("CPU MISC（VDD_MISC）"), 2.0),
            ("VIN2", "1.8V Standby", 1.0 + 36.0 / 47.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[
            ("CPUFAN", tk!("CPU 风扇（CPU_FAN）")),
            ("AUXFAN3", tk!("芯片组风扇")),
            ("AUXFAN4", tk!("一体式水冷水泵（AIO_PUMP）")),
        ],
    },
    // Checked on this board (Ryzen 9 9950X, BIOS 1003, chip ID 0xD802 at 0xA10, 2026-12-24) against HWiNFO
    // 8.70's shared memory, which lists the chip's inputs in register order, five reads paired by time:
    // CPUVCORE is Vcore 1:1 (1.264–1.36 V in both; SVI3 VDD 1.255–1.331), VIN1 1.008 V at the pin → +5V
    // 4.968 and VIN2 1.04 → +5VSB 5.1257 (both 69:14), VIN0 1.0 → +12V 12.0, VIN8 1.048 / 1.056 → PCH
    // +1.05VSB, VTT 1.64 / 1.648 → 3.28 / 3.296, VIN5 0.632 → VDDIO 1.264 (the DIMMs' PMICs say 1.26),
    // VIN6 0.912 → +1.8VSB 1.824, VIN7 PCH +1.8V 1.8, VIN9 PCH +1.05V 1.04. Hidden: VIN4 (0.744 / 0.752
    // V), HWiNFO's "VDD MISC", because the CPU's own SVI3 telemetry says 1.097 V for that rail; and VIN3
    // (0.264 / 0.272 V), its "+3.3V" × 12, which moves in steps of 0.1 V (3.168 / 3.264) while 3VCC and
    // 3VSB read the 3.3 V rails to 16 mV. VBAT 3.216 V in both, but only once HWiNFO had switched the
    // battery monitor on (0x5D = 04 before, 05 after). SYSTIN = HWiNFO "Motherboard" (24 °C in both).
    // AUXTIN0 is its "CPU (PECI)", a constant 40 °C while Tctl went from 63 to 83, so it is no CPU
    // reading; CPUTIN (49 °C), AUXTIN1 (12 °C, nothing connected) and 0x496 (23 °C) HWiNFO doesn't
    // show. Fans: CPUFAN = "CPU FAN1" (2727–4066 RPM there, 3260–3609 here in the same seconds); no other
    // fan turned, so the other headers keep the chip's names. Not known: whether this BIOS locks the
    // monitor I/O space (never seen locked, but HWiNFO was open at every read).
    BoardMap {
        maker: "COLORFUL",
        products: &["IGAME X870E ULTRA-S"],
        chip: "NCT6796D-S",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", "+5V", 69.0 / 14.0),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+12V", 12.0),
            ("VIN8", "PCH +1.05VSB", 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("VTT", "VTT", 2.0),
            ("VIN5", tk!("内存控制器供电（VDDIO / MC）"), 2.0),
            ("VIN6", "+1.8VSB", 2.0),
            ("VIN2", "+5VSB", 69.0 / 14.0),
            ("VIN7", "PCH +1.8V", 1.0),
            ("VIN9", "PCH +1.05V", 1.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[("CPUFAN", tk!("CPU 风扇 1（CPU_FAN1）"))],
    },
    // The ASRock X870E Taichi OCF's second chip (chip ID 0xD802 at 0x290, on the other config port beside
    // its NCT6686D, read as `EcBoard::second`; HWiNFO names it NCT6796D-S). Checked against HWiNFO 8.60
    // on 2026-12-20 (9800X3D, BIOS 1.03), three reads a second apart, every value to the last digit:
    // VIN1 1.856 V at the pin → +12V 12.25 (56k:10k, ×6.6), VIN0 1.656 → +5V 4.968 (×3), 3VCC / 3VSB
    // 3.376 / 3.424, VIN6 0.528 → PCH +1.05V 1.056, VIN3 0.92 → PCH +1.8V 1.84 (×2). Also there and
    // hidden: CPUVCORE and AVSB / VBAT (the NCT6686D shows them), VIN8 "+1.05_ALW", VTT / VIN5 both
    // "+1.8V VSB", VIN7 "VDD_MISC_S5" ×2, VIN2 / VIN4 / VIN9 that HWiNFO doesn't name either. SYSTIN =
    // HWiNFO "Motherboard" 48 °C; CPUTIN reads the same, AUXTIN0 / AUXTIN2 / TSENSOR (HWiNFO "Auxiliary",
    // "AUXTIN2", "AUXTIN4") are unnamed, AUXTIN3 (69 °C) HWiNFO doesn't show. No fans on this chip.
    BoardMap {
        maker: "ASROCK",
        products: &["X870E TAICHI OCF"],
        chip: "NCT6796D-S",
        volts: &[
            ("VIN1", "+12V", 6.6),
            ("VIN0", "+5V", 3.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VIN6", "PCH +1.05V", 2.0),
            ("VIN3", "PCH +1.8V", 2.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[],
    },
    // Checked on this board (Ryzen 7 9800X3D, BIOS 3.50, 2026-12-20) against HWiNFO's shared memory, 20
    // paired samples 2 s apart, and the CPU's own SVI3 telemetry. HWiNFO's list in register order:
    // Vcore = CPUVCORE 1:1 (1.338 V in both); +12V = VIN1 × 6.6 (1.797 V at the pin → 11.86 V, HWiNFO
    // 11.859); +5V = VIN0 × 3 (1.635 → 4.905, HWiNFO 4.904); +1.05_ALW = VIN8 1:1 (1.058 / 1.060); VTT,
    // VDDCR_SOC and VDD_MISC = VTT, VIN5 and VIN6 × 2 (0.904 / 0.624 / 0.568 → 1.808 / 1.248 / 1.136, the
    // same in HWiNFO; SVI3 reads SoC 1.224 and MISC 1.120 V, so the two CPU rails agree within 2 %);
    // +1.8V = VIN3 × 2 (0.904 → 1.808). VIN4 (0.52 V), VIN2 (1.02 V) and VIN9 have no name in HWiNFO
    // either and stay hidden. So does VIN7, HWiNFO's "DRAM" (1.336 V): the DDR5 sticks make VDD / VDDQ
    // on the module and their PMICs report 1.455 V at the same time, so it isn't the memory voltage.
    // SYSTIN = HWiNFO "Motherboard" (55 °C in both); CPUTIN reads a constant 48 °C that HWiNFO doesn't
    // list, and AUXTIN1–3 read 8–18 °C (below room temperature: nothing connected), so they're hidden.
    // Fans: SYSFAN = HWiNFO Chassis3 (1211 / 1207 RPM), CPUFAN = CPU1 (1813 / 1801), AUXFAN0 = CPU2
    // (5901 / 5873, a pump), AUXFAN1 = Chassis1 (1406 / 1407).
    BoardMap {
        maker: "ASROCK",
        products: &["X670E TAICHI CARRARA"],
        chip: "NCT6796D-S",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", "+12V", 6.6),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+5V", 3.0),
            ("VIN8", "+1.05V ALW", 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            // no VBAT: the firmware leaves this chip's battery monitor off (0x5D bit 0 clear after a
            // restart, VBAT reads 0; HWiNFO sets the bit itself, 0x5D = 01 while it ran), and the
            // board's NCT6686D measures it without a write (`SIDE_ECS`)
            ("VTT", "VTT", 2.0),
            ("VIN5", tk!("CPU SoC（VSOC）"), 2.0),
            ("VIN6", tk!("CPU MISC（VDD_MISC）"), 2.0),
            ("VIN3", "+1.8V", 2.0),
        ],
        temps: &[("SYSTIN", tk!("主板（SYSTIN）"), 0)],
        fans: &[
            ("SYSFAN", tk!("机箱风扇 3（CHA_FAN3）")),
            ("CPUFAN", tk!("CPU 风扇 1（CPU_FAN1）")),
            ("AUXFAN0", tk!("CPU 风扇 2（CPU_FAN2）")),
            ("AUXFAN1", tk!("机箱风扇 1（CHA_FAN1）")),
        ],
    },
    // LibreHardwareMonitor `SuperIOHardware.cs`, ROG MAXIMUS Z690 FORMULA / HERO / EXTREME GLACIAL and
    // Z790 HERO / DARK HERO (NCT6798D, MPL-2.0): +5V through 4:1, +12V through 11:1. Not checked here.
    BoardMap {
        maker: "ASUS",
        products: &["ROG MAXIMUS Z690 FORMULA", "ROG MAXIMUS Z690 HERO", "ROG MAXIMUS Z690 EXTREME GLACIAL", "ROG MAXIMUS Z790 HERO", "ROG MAXIMUS Z790 DARK HERO"],
        chip: "NCT6798D",
        volts: &[
            ("CPUVCORE", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", "+5V", 5.0),
            ("AVSB", "AVSB", 2.0),
            ("3VCC", tk!("+3.3V（3VCC）"), 2.0),
            ("VIN0", "+12V", 12.0),
            ("VIN8", "IVR Atom L2 Cluster #1", 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("VTT", "VTT", 1.0),
            ("VIN6", "IVR Atom L2 Cluster #0", 1.0),
            ("VIN2", "PCH", 1.0),
        ],
        temps: &[],
        fans: &[],
    },
    // Fan headers only, voltages still the chip's generic list. Every ASUS Z690 / Z790 board with an
    // NCT6798D in LibreHardwareMonitor (MAXIMUS Z690 FORMULA / HERO, Z790 DARK HERO, STRIX Z790-E II)
    // wires SYSFAN, CPUFAN, AUXFAN0, AUXFAN1, AUXFAN2, AUXFAN3, AUXFAN4 to Chassis Fan 1, CPU Fan,
    // Chassis Fan 2, 3, 4, a water pump and AIO Pump; it has no entry for this board. Checked on it
    // (i9-13900KS, 2026-12-17) against HWiNFO 8.60, which names the board's headers: the four fans in
    // use, SYSFAN / CPUFAN / AUXFAN1 / AUXFAN4 in RigWise's 2026-12-12 read (1764 / 1713 / 681 /
    // 2596 RPM), are HWiNFO's Chassis1 / CPU / Chassis3 / AIO Pump (1689 / 1387 / 623 / 2596 RPM, the
    // pump steady at the same speed). AUXFAN0 / 2 / 3 have nothing connected there, so they keep the
    // chip's names.
    BoardMap {
        maker: "ASUS",
        products: &["ROG STRIX Z690-A GAMING WIFI D4"],
        chip: "NCT6798D",
        volts: &[],
        temps: &[],
        fans: &[
            ("SYSFAN", tk!("机箱风扇 1（CHA_FAN1）")),
            ("CPUFAN", tk!("CPU 风扇（CPU_FAN）")),
            ("AUXFAN1", tk!("机箱风扇 3（CHA_FAN3）")),
            ("AUXFAN4", tk!("一体式水冷水泵（AIO_PUMP）")),
        ],
    },
];

/// The board table for this chip on this board, if there is one.
fn board_map(chip: &str, maker: &str, product: &str) -> Option<&'static BoardMap> {
    let (maker, product) = (maker.to_uppercase(), product.trim().to_uppercase());
    BOARDS.iter().find(|b| b.chip == chip && maker.contains(b.maker) && b.products.contains(&product.as_str()))
}

/// A board whose Super I/O chip on the first config port has an NCT668x embedded controller beside
/// it on the other port, and the EC's channels we show next to the Super I/O's readings. Only the
/// boards listed here have their second port touched.
struct SideEcMap {
    /// upper-case part of the SMBIOS type-2 manufacturer
    maker: &'static str,
    /// SMBIOS type-2 product names, upper case
    products: &'static [&'static str],
    /// the Super I/O chip on the first port (`nuvoton_chip`'s name)
    chip: &'static str,
    /// the embedded controller expected on the other port (`nuvoton_ec_chip`'s name)
    ec: &'static str,
    /// temperature sources (MON_CFG low 7 bits) to show: (source, label)
    temps: &'static [(u8, &'static str)],
    /// voltage sources (`EC_VOLT_SRC` names) to show, as the pin reads: (source, label)
    volts: &'static [(&'static str, &'static str)],
}

const SIDE_ECS: &[SideEcMap] = &[
    // ASRock X670E Taichi Carrara (Ryzen 7 9800X3D, BIOS 3.50, 2026-12-21): an NCT6686D (chip ID
    // 0xD441, EC at 0xA20, customer ID 0x1631, no fans in use) on config port 0x4E beside the
    // NCT6796D-S on 0x2E. MON_CFG 0x1A0… = 38 08 09 76 66 67 68 69 6B 6C 6D, 00 × 5, then the same
    // voltages again and 60–64. Read against HWiNFO 8.60 at the same time, every channel to the last
    // digit: source 0x09 = HWiNFO "MOS" 51.0–52.0 °C; VBAT 3.296 V (HWiNFO 3.296; the NCT6796D-S's own
    // battery input is off). Not shown: 0x38 = HWiNFO "SMBus TS0", the CPU's Tctl through SB-TSI (it
    // followed Tctl from 67 to 95 °C and back under an 8-thread load, half a second behind and in whole
    // degrees), 0x08 = HWiNFO "T14" (56 °C, the board temperature SYSTIN already gives), VCC / VSB /
    // AVSB / VTT (the NCT6796D-S has them), and VIN0–VIN3 / VIN5–VIN7 / VIN16, which HWiNFO doesn't
    // name either.
    SideEcMap {
        maker: "ASROCK",
        products: &["X670E TAICHI CARRARA"],
        chip: "NCT6796D-S",
        ec: "NCT6686D",
        temps: &[(0x09, tk!("供电模块（MOS）温度"))],
        volts: &[("VBAT", tk!("主板电池（VBAT）"))],
    },
];

fn side_ec_map(chip: &str, maker: &str, product: &str) -> Option<&'static SideEcMap> {
    let (maker, product) = (maker.to_uppercase(), product.trim().to_uppercase());
    SIDE_ECS.iter().find(|b| b.chip == chip && maker.contains(b.maker) && b.products.contains(&product.as_str()))
}

/// The side EC's channels to read from its 32 MON_CFG bytes: temperatures as (label, register),
/// voltages as (source, label, register); the first channel a source sits on.
fn side_channels(map: &SideEcMap, cfg: &[u8]) -> (Vec<(&'static str, u16)>, Vec<(&'static str, &'static str, u16)>) {
    let reg = |src: u8| cfg.iter().take(EC_MONS as usize).position(|c| *c != 0xFF && *c & 0x7F == src).map(|i| EC_MON + 2 * i as u16);
    let temps = map.temps.iter().filter_map(|(src, label)| Some((*label, reg(*src)?))).collect();
    let volts = map
        .volts
        .iter()
        .filter_map(|(name, label)| {
            let src = EC_VOLT_SRC.iter().position(|s| s == name)? as u8 + 0x60;
            Some((*name, *label, reg(src)?))
        })
        .collect();
    (temps, volts)
}

/// A board's side EC as opened: an LpcIO instance of its own that stays on the other port.
struct SideEc {
    m: Module,
    chip: &'static str,
    base: u16,
    temps: Vec<(&'static str, u16)>,
    volts: Vec<(&'static str, &'static str, u16)>,
}

/// The EC a `SIDE_ECS` entry names, on the other config port; nothing when it isn't there or doesn't
/// answer (the Super I/O chip is read as before), or when the bus lock is `taken`.
fn open_side_ec(map: &'static SideEcMap, taken: &mut bool) -> Option<SideEc> {
    let m = ring0::module_own(Mod::LpcIo).ok()?;
    let (base, cfg) = {
        let l = BusLock::take(ring0::LOCK_ISA, 2000);
        *taken = l.is_none();
        let _l = l?;
        let io = Io(&m);
        let p = probe(&io, 1).ok()?;
        match p.found {
            Some((Kind::NuvotonEc, name, _, base)) if name == map.ec => (base, (0..EC_MONS).map(|i| io.ec(base, EC_MON_CFG + i).unwrap_or(0xFF)).collect::<Vec<u8>>()),
            f => {
                crate::util::log(&tr!("主板的第二颗传感器芯片不是预期的 {want}（找到 {got}），只读第一颗", want = map.ec, got = f.map(|f| f.1).unwrap_or("-")));
                return None;
            }
        }
    };
    if cfg.iter().all(|c| *c == 0xFF) {
        crate::util::log(&tr!("{name}：硬件监控单元没有回应", name = map.ec));
        return None;
    }
    let (temps, volts) = side_channels(map, &cfg);
    Some(SideEc { m, chip: map.ec, base, temps, volts })
}

impl SideEc {
    /// Its temperatures and voltages (the caller holds the bus lock), with ids of their own beside the
    /// Super I/O's: "EC" + register for temperatures as on the EC boards, "EC_" + source for voltages.
    fn read(&self) -> (Vec<Volt>, Vec<Temp>) {
        let io = Io(&self.m);
        let pair = |reg: u16| Some((io.ec(self.base, reg).ok()?, io.ec(self.base, reg + 1).ok()?));
        let volts = self
            .volts
            .iter()
            .filter_map(|(src, label, reg)| {
                let (hi, lo) = pair(*reg)?;
                let v = ec_volt(hi, lo);
                (v > 0.05).then(|| Volt { id: format!("EC_{src}"), label: crate::i18n::t(label), volts: v, raw: false })
            })
            .collect();
        let temps = self
            .temps
            .iter()
            .filter_map(|(label, reg)| {
                let (hi, lo) = pair(*reg)?;
                Some(Temp { id: format!("EC{reg:03X}"), label: crate::i18n::t(label), celsius: ec_temp(hi, lo)? })
            })
            .collect();
        (volts, temps)
    }

    /// Its monitor registers for the diagnostics file (the caller holds the bus lock).
    fn dump(&self) -> String {
        let io = Io(&self.m);
        let regs = (0x100..0x140u16).chain(0x1A0..0x1C0).chain(0x602..0x604);
        let line: Vec<String> = regs.map(|g| format!("{g:03X}={}", io.ec(self.base, g).map(|v| format!("{v:02X}")).unwrap_or("--".into()))).collect();
        format!("side ec {} @ {:#X}: {}\n", self.chip, self.base, line.join(" "))
    }
}

/// The inputs to read: the chip's generic list, narrowed and renamed by the board table.
fn monitor(kind: Kind, chip: &str, board: Option<&BoardMap>) -> Monitor {
    let mut m = match kind {
        Kind::Ite => ite_generic(chip),
        Kind::Nuvoton => nuvoton_generic(chip),
        // read through the embedded controller instead (`SuperIo::ec_monitor`)
        Kind::NuvotonEc => return Monitor { gain: 0.0, volts: vec![], temps: vec![], vbat_gate: false },
    };
    if let Some(b) = board {
        if !b.volts.is_empty() {
            m.volts = b
                .volts
                .iter()
                .filter_map(|&(id, label, mul)| m.volts.iter().find(|v| v.id == id).map(|v| VIn { label: Some(label), mul, ..*v }))
                .collect();
        }
        if !b.temps.is_empty() {
            m.temps = b
                .temps
                .iter()
                .filter_map(|&(id, label, reg)| match reg {
                    0 => m.temps.iter().find(|t| t.id == id).map(|t| TIn { label: Some(label), ..*t }),
                    reg => Some(TIn { id, reg, label: Some(label) }),
                })
                .collect();
        }
    }
    m
}

/// Voltages and temperatures from register values (`read` gives one register).
fn decode_monitor(m: &Monitor, read: impl Fn(u16) -> Option<u8>) -> (Vec<Volt>, Vec<Temp>) {
    let vbat_on = !m.vbat_gate || read(0x05D).is_some_and(|v| v & 1 != 0);
    let mut volts = vec![];
    for v in &m.volts {
        let Some(b) = read(v.reg) else { continue };
        // 0 = nothing connected; 0xFF = the ADC is at full scale (floating or over range)
        if b == 0 || b == 0xFF || (m.vbat_gate && v.id == "VBAT" && !vbat_on) {
            continue;
        }
        let volts_v = (b as f64 * m.gain * v.mul * 10000.0).round() / 10000.0;
        let label = v.label.map(crate::i18n::t).unwrap_or_else(|| tr!("电压 {pin}", pin = v.id));
        volts.push(Volt { id: v.id.into(), label, volts: volts_v, raw: v.label.is_none() });
    }
    let mut temps = vec![];
    for t in &m.temps {
        let Some(b) = read(t.reg) else { continue };
        let c = b as i8;
        // unused inputs read -128 / 127 / 0 or ITE's -70 (0xBA); no board sensor sits above 115 °C
        if !(1..=115).contains(&c) {
            continue;
        }
        let label = t.label.map(crate::i18n::t).unwrap_or_else(|| tr!("温度 {pin}", pin = t.id));
        temps.push(Temp { id: t.id.into(), label, celsius: c as f64 });
    }
    (volts, temps)
}

struct Io<'a>(&'a Module);

impl Io<'_> {
    fn outb(&self, port: u16, v: u8) -> Result<(), u32> {
        self.0.call("ioctl_pio_outb", &[port as u64, v as u64], 0).map(|_| ())
    }
    fn inb(&self, port: u16) -> Result<u8, u32> {
        self.0.call1("ioctl_pio_inb", &[port as u64]).map(|v| v as u8)
    }
    fn cfg_in(&self, reg: u8) -> Result<u8, u32> {
        self.0.call1("ioctl_superio_inb", &[reg as u64]).map(|v| v as u8)
    }
    fn cfg_inw(&self, reg: u8) -> Result<u16, u32> {
        self.0.call1("ioctl_superio_inw", &[reg as u64]).map(|v| v as u16)
    }
    fn cfg_out(&self, reg: u8, v: u8) -> Result<(), u32> {
        self.0.call("ioctl_superio_outb", &[reg as u64, v as u64], 0).map(|_| ())
    }
    fn nuvoton_enter(&self, port: u16) -> Result<(), u32> {
        self.outb(port, 0x87)?;
        self.outb(port, 0x87)
    }
    fn nuvoton_exit(&self, port: u16) {
        let _ = self.outb(port, 0xAA);
    }
    fn ite_enter(&self, port: u16) -> Result<(), u32> {
        for v in [0x87, 0x01, 0x55, if port == 0x2E { 0x55 } else { 0xAA }] {
            self.outb(port, v)?;
        }
        Ok(())
    }
    fn ite_exit(&self) {
        let _ = self.cfg_out(0x02, 0x02);
    }
    /// Hardware-monitor register (Nuvoton: bank in the high byte).
    fn hwm(&self, kind: Kind, base: u16, reg: u16) -> Result<u8, u32> {
        if kind == Kind::Nuvoton {
            self.outb(base + 5, 0x4E)?;
            self.outb(base + 6, (reg >> 8) as u8)?;
        }
        self.outb(base + 5, reg as u8)?;
        self.inb(base + 6)
    }
    fn nuvoton_bank0(&self, base: u16) {
        let _ = self.outb(base + 5, 0x4E).and_then(|_| self.outb(base + 6, 0));
    }
    /// Nuvoton's vendor ID in the hardware monitor; with the I/O space lock set every read is 0xFF.
    fn nuvoton_answers(&self, base: u16) -> bool {
        let hi = self.hwm(Kind::Nuvoton, base, 0x804F).unwrap_or(0);
        let lo = self.hwm(Kind::Nuvoton, base, 0x004F).unwrap_or(0);
        self.nuvoton_bank0(base);
        (hi as u16) << 8 | lo as u16 == 0x5CA3
    }
    /// NCT668x embedded-controller register (Linux nct6683_read): page port base+4, index base+5,
    /// data base+6. 0xFF in the page port means nobody is mid-access: wait a moment for another tool
    /// to finish, then take it like the Linux driver does, and always hand it back with 0xFF.
    fn ec(&self, base: u16, reg: u16) -> Result<u8, u32> {
        let page = base + 4;
        for _ in 0..20 {
            if self.inb(page)? == 0xFF {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        self.outb(page, 0xFF)?;
        self.outb(page, (reg >> 8) as u8)?;
        self.outb(base + 5, reg as u8)?;
        let v = self.inb(base + 6);
        let _ = self.outb(page, 0xFF);
        v
    }
    fn ec16(&self, base: u16, reg: u16) -> Result<u16, u32> {
        Ok((self.ec(base, reg)? as u16) << 8 | self.ec(base, reg + 1)? as u16)
    }
}

/// What was found at one config port (for the result and the diagnostics file).
#[derive(Debug, Default)]
struct Probe {
    nuvoton_id: Option<u16>,
    ite_id: Option<u16>,
    found: Option<(Kind, &'static str, usize, u16)>,
    problem: Option<String>,
    /// this probe cleared the firmware's monitor I/O space lock
    unlocked: bool,
}

/// Clear the firmware's hardware-monitor I/O space lock (see the module comment). The caller holds
/// the ISA lock and has the chip in config mode with logical device 0x0B selected. The BIOS's own
/// ACPI code may use the chip as well without that lock, so 0x0B must still be selected right before
/// the write, and the bit is read back after it.
fn unlock_monitor(io: &Io, name: &str) -> Result<(), String> {
    let failed = || tr!("主板固件锁住了风扇传感器接口（I/O space lock），解锁没有成功");
    let v = io.cfg_in(0x28).map_err(|_| failed())?;
    if v & 0x10 == 0 {
        return Ok(());
    }
    if io.cfg_in(0x07).ok() != Some(0x0B) {
        return Err(failed());
    }
    io.cfg_out(0x28, v & !0x10).map_err(|c| tr!("{name}：{e}", name = failed(), e = ring0::err_text(c)))?;
    if io.cfg_in(0x07).ok() != Some(0x0B) || io.cfg_in(0x28).map_or(true, |b| b & 0x10 != 0) {
        return Err(failed());
    }
    crate::util::log(&tr!("{name}：已解开主板固件对风扇传感器接口的锁（只改端口映射，风扇和电压的设置不变，Linux 和 HWiNFO 也这样做；重启后固件会再锁上）", name));
    Ok(())
}

/// Look at one config port. Leaves the chip out of config mode.
fn probe(io: &Io, slot: u64) -> Result<Probe, u32> {
    let port = if slot == 0 { 0x2E } else { 0x4E };
    io.0.call("ioctl_select_slot", &[slot], 0)?;
    let mut p = Probe::default();

    io.nuvoton_enter(port)?;
    let id = io.cfg_inw(0x20).unwrap_or(0xFFFF);
    if id != 0xFFFF && id != 0 {
        p.nuvoton_id = Some(id);
    }
    if let Some((name, fans)) = nuvoton_chip(id) {
        // firmware may have left another logical device selected: put it back before leaving
        let ldn = io.cfg_in(0x07);
        let r = (|| -> Result<(), String> {
            io.cfg_out(0x07, 0x0B).map_err(|c| ring0::err_text(c))?;
            if io.cfg_in(0x30).unwrap_or(0) & 1 == 0 {
                return Err(tr!("硬件监控单元没有启用"));
            }
            let base = io.cfg_inw(0x60).unwrap_or(0) & 0xFFF8;
            if base == 0 || base == 0xFFF8 {
                return Err(tr!("硬件监控地址无效"));
            }
            if name != "NCT6779D" && io.cfg_in(0x28).unwrap_or(0) & 0x10 != 0 {
                unlock_monitor(io, name)?;
                p.unlocked = true;
            }
            io.0.call("ioctl_find_bars", &[], 0).map_err(|c| ring0::err_text(c))?;
            p.found = Some((Kind::Nuvoton, name, fans, base));
            Ok(())
        })();
        if let Ok(v) = ldn {
            let _ = io.cfg_out(0x07, v);
        }
        io.nuvoton_exit(port);
        if let Err(e) = r {
            p.problem = Some(tr!("{name}：{e}", name, e));
        }
        return Ok(p);
    }
    if let Some(name) = nuvoton_ec_chip(id) {
        let ldn = io.cfg_in(0x07);
        let r = (|| -> Result<(), String> {
            io.cfg_out(0x07, 0x0B).map_err(|c| ring0::err_text(c))?;
            if io.cfg_in(0x30).unwrap_or(0) & 1 == 0 {
                return Err(tr!("硬件监控单元没有启用"));
            }
            let base = io.cfg_inw(0x60).unwrap_or(0) & 0xFFF8;
            if base == 0 || base == 0xFFF8 {
                return Err(tr!("硬件监控地址无效"));
            }
            io.0.call("ioctl_find_bars", &[], 0).map_err(|c| ring0::err_text(c))?;
            p.found = Some((Kind::NuvotonEc, name, EC_FANS, base));
            Ok(())
        })();
        if let Ok(v) = ldn {
            let _ = io.cfg_out(0x07, v);
        }
        io.nuvoton_exit(port);
        if let Err(e) = r {
            p.problem = Some(tr!("{name}：{e}", name, e));
        }
        return Ok(p);
    }
    io.nuvoton_exit(port);
    // A known ITE ID here means the ITE chip was already in config mode and answers without its
    // key: probe it as ITE. Another tool left it there: on the BIOSTAR X870E VALKYRIE (IT8625E,
    // 2026-12-16) it was back in config mode a few seconds after each of our probes once Razer
    // Synapse's RzDLLService (CPUID SDK 1.3.5.4) was running; the probe before it started found it
    // out of config mode. Any other ID is a Nuvoton chip we don't know: don't send it the ITE key.
    if p.nuvoton_id.is_some_and(|id| ite_chip(id).is_none()) {
        return Ok(p);
    }

    io.ite_enter(port)?;
    let id = io.cfg_inw(0x20).unwrap_or(0xFFFF);
    if id == 0xFFFF || id == 0 {
        return Ok(p);
    }
    p.ite_id = Some(id);
    if let Some((name, fans)) = ite_chip(id) {
        let ldn = io.cfg_in(0x07);
        let r = (|| -> Result<(), String> {
            io.cfg_out(0x07, 0x04).map_err(|c| ring0::err_text(c))?;
            if io.cfg_in(0x30).unwrap_or(0) & 1 == 0 {
                return Err(tr!("环境控制器没有启用"));
            }
            let base = io.cfg_inw(0x60).unwrap_or(0) & 0xFFF8;
            if base == 0 || base == 0xFFF8 {
                return Err(tr!("硬件监控地址无效"));
            }
            io.0.call("ioctl_find_bars", &[], 0).map_err(|c| ring0::err_text(c))?;
            p.found = Some((Kind::Ite, name, fans, base));
            Ok(())
        })();
        if let Ok(v) = ldn {
            let _ = io.cfg_out(0x07, v);
        }
        if let Err(e) = r {
            p.problem = Some(tr!("{name}：{e}", name, e));
        }
    }
    io.ite_exit();
    Ok(p)
}

/// The board table's second chip (`EcBoard::second`): the chip named `want` on the other config port,
/// with Nuvoton's vendor ID in its monitor and a `BoardMap` for this board, else nothing (the first
/// chip is read as before). Probed through its own PawnIO instance, so the first chip's instance keeps
/// its port; takes the bus lock itself, and nothing also when that is `taken`.
fn open_second(want: &str, maker: &str, product: &str, taken: &mut bool) -> Option<Second> {
    let m = ring0::module_own(Mod::LpcIo).ok()?;
    let (kind, name, base) = {
        let l = BusLock::take(ring0::LOCK_ISA, 2000);
        *taken = l.is_none();
        let _l = l?;
        let io = Io(&m);
        let p = probe(&io, 1).ok()?;
        let (kind, name, _, base) = p.found.filter(|f| f.0 == Kind::Nuvoton && f.1 == want)?;
        let hi = io.hwm(kind, base, 0x804F).unwrap_or(0);
        let lo = io.hwm(kind, base, 0x004F).unwrap_or(0);
        io.nuvoton_bank0(base);
        if (hi as u16) << 8 | lo as u16 != 0x5CA3 {
            crate::util::log(&tr!("{name}：硬件监控单元没有回应", name));
            return None;
        }
        (kind, name, base)
    };
    let map = board_map(name, maker, product)?;
    Some(Second { m, chip: name, base, mon: monitor(kind, name, Some(map)) })
}

/// Why `SuperIo::open_checked` failed; `transient`: worth another try a little later (another tool
/// held the bus or had the chip busy: HWiNFO starting in the same second made 0.7.7 give up on the
/// board sensors for the whole session on the 9700X workstation, 2026-12-17).
pub struct OpenErr {
    pub text: String,
    pub transient: bool,
}

impl SuperIo {
    pub fn open() -> Result<SuperIo, String> {
        Self::open_checked().map_err(|e| e.text)
    }

    /// For the monitor, which keeps what it opened for the whole session: a board's second chip that a
    /// taken bus lock kept away (`partial`) would stay away as long, so then nothing is opened yet.
    pub fn open_whole() -> Result<SuperIo, OpenErr> {
        match Self::open_checked() {
            Ok(f) if f.partial => Err(OpenErr { text: tr!("Super I/O 正被其他程序占用，稍后再试"), transient: true }),
            r => r,
        }
    }

    pub fn open_checked() -> Result<SuperIo, OpenErr> {
        let fatal = |text: String| OpenErr { text, transient: false };
        let busy = |text: String| OpenErr { text, transient: true };
        let m = ring0::module(Mod::LpcIo).map_err(fatal)?;
        let _l = BusLock::take(ring0::LOCK_ISA, 2000).ok_or_else(|| busy(tr!("Super I/O 正被其他程序占用，稍后再试")))?;
        let io = Io(&m);
        let mut seen = vec![];
        let mut transient = false;
        for slot in 0..2 {
            let p = probe(&io, slot).map_err(|c| busy(tr!("读取 Super I/O 失败：{e}", e = ring0::err_text(c))))?;
            if let Some((kind, name, n, base)) = p.found {
                if kind == Kind::NuvotonEc {
                    // no vendor ID register here: the fan config must read as something other than all 0xFF
                    let cfg: Vec<u8> = (0..EC_FANS as u16).map(|i| io.ec(base, EC_FANIN_CFG + i).unwrap_or(0xFF)).collect();
                    let customer = io.ec16(base, EC_CUSTOMER_ID).unwrap_or(0);
                    if cfg.iter().all(|c| *c == 0xFF) || customer == 0xFFFF {
                        seen.push(tr!("{name}：硬件监控单元没有回应", name));
                        transient = true;
                        break;
                    }
                    let fans = ec_fans(&cfg, customer);
                    let msi = name == "NCT6687D" && msi_customer(customer);
                    let mon_cfg: Vec<u8> = (0..EC_MONS).map(|i| io.ec(base, EC_MON_CFG + i).unwrap_or(0xFF)).collect();
                    drop(_l);
                    let (maker, product) = if msi { Default::default() } else { crate::hw::board_id() };
                    let eb = if msi { None } else { ec_board(name, &maker, &product) };
                    let (ec_temps, ec_volts) = match eb {
                        _ if msi => (MSI_TEMPS.to_vec(), ec_volt_channels(&mon_cfg)),
                        Some(b) => (ec_board_temps(b, &mon_cfg), ec_volt_channels(&mon_cfg).into_iter().filter(|(s, _)| b.volts.iter().any(|(v, ..)| v == s)).collect()),
                        None => (vec![], vec![]),
                    };
                    let mon = Monitor { gain: 0.0, volts: vec![], temps: vec![], vbat_gate: false };
                    let board = eb.map(|_| format!("{maker} {product}").trim().to_string());
                    let fan_names = eb.map(|b| b.fans).unwrap_or(&[]);
                    let mut partial = false;
                    let second = eb.and_then(|b| b.second).and_then(|want| open_second(want, &maker, &product, &mut partial));
                    return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans, fan_names, mon, board, ec_temps, ec_volts, ec_board: eb, second, side: None, partial, tracks: Default::default() });
                }
                // the vendor ID in the hardware monitor confirms we talk to the right thing
                let ok = match kind {
                    Kind::Nuvoton => io.nuvoton_answers(base),
                    Kind::Ite => io.hwm(kind, base, 0x58).unwrap_or(0) == 0x90,
                    Kind::NuvotonEc => unreachable!(),
                };
                if !ok {
                    seen.push(tr!("{name}：硬件监控单元没有回应", name));
                    transient = true;
                    break; // a known chip on this port: leave the second port alone
                }
                let fans = match kind {
                    Kind::Nuvoton => NUVOTON_FANS[..n].to_vec(),
                    Kind::Ite => ite_fans(name, n),
                    Kind::NuvotonEc => unreachable!(),
                };
                drop(_l);
                let (maker, product) = crate::hw::board_id();
                let map = board_map(name, &maker, &product);
                let mon = monitor(kind, name, map);
                let board = map.map(|_| format!("{maker} {product}").trim().to_string());
                let fan_names = map.map(|b| b.fans).unwrap_or(&[]);
                let mut partial = false;
                let side = side_ec_map(name, &maker, &product).and_then(|map| open_side_ec(map, &mut partial));
                return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans, fan_names, mon, board, ec_temps: vec![], ec_volts: vec![], ec_board: None, second: None, side, partial, tracks: Default::default() });
            }
            if let Some(e) = p.problem {
                // a known chip that we may not read: don't go poking the second port as well
                seen.push(e);
                break;
            } else if let Some(id) = p.nuvoton_id.or(p.ite_id) {
                seen.push(match laptop_ec(id) {
                    Some(name) => tr!("风扇接在笔记本的嵌入式控制器（{name}）上，不是 Super I/O 芯片；笔记本的风扇转速要通过厂商的接口读取，目前支持华硕和技嘉", name),
                    None => tr!("不认识的 Super I/O 芯片（ID {id}）", id = format!("{id:04X}")),
                });
            }
        }
        let text = if seen.is_empty() { tr!("没有找到主板的 Super I/O 芯片（有的主板把风扇接在嵌入式控制器上，这种还读不了）") } else { seen.join(&tr!("；")) };
        Err(OpenErr { text, transient })
    }

    /// Fans, voltages and temperatures in one go (empty if another tool holds the bus). A fan shows
    /// once two reads agree on its speed (`FanTrack`), so the first sample never has any.
    pub fn sample(&self) -> Sample {
        self.read(true)
    }

    /// `steady`: hold back the chip's miscounted fan speeds. The diagnostics file reads the chip only
    /// once and gets what it says: with the speeds held back it listed no fan at all.
    fn read(&self, steady: bool) -> Sample {
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return Sample::default() };
        let io = Io(&self.m);
        let fans = self.read_fans(&io, steady);
        let (mut volts, mut temps) = if self.kind == Kind::NuvotonEc {
            self.ec_monitor(&io)
        } else {
            decode_monitor(&self.mon, |reg| io.hwm(self.kind, self.base, reg).ok())
        };
        if self.kind == Kind::Nuvoton {
            io.nuvoton_bank0(self.base);
        }
        // the NCT6779D has no such lock
        let locked = self.kind == Kind::Nuvoton && self.chip != "NCT6779D" && fans.is_empty() && volts.is_empty() && temps.is_empty() && !io.nuvoton_answers(self.base);
        if let Some(side) = &self.side {
            let (v, t) = side.read();
            volts.extend(v);
            temps.extend(t);
        }
        let second = self.second.as_ref().map(|s| {
            let io = Io(&s.m);
            let (volts, temps) = decode_monitor(&s.mon, |reg| io.hwm(Kind::Nuvoton, s.base, reg).ok());
            io.nuvoton_bank0(s.base);
            SecondSample { chip: s.chip.into(), volts, temps }
        });
        Sample { fans, volts, temps, second, locked }
    }

    fn read_fans(&self, io: &Io, steady: bool) -> Vec<Fan> {
        let mut out = vec![];
        let now = Instant::now();
        let mut tracks = self.tracks.lock().unwrap_or_else(|e| e.into_inner());
        for (label, reg) in &self.fans {
            let rpm = match self.kind {
                Kind::Nuvoton => match (io.hwm(self.kind, self.base, *reg), io.hwm(self.kind, self.base, reg + 1)) {
                    (Ok(h), Ok(l)) => (h as u32) << 8 | l as u32,
                    _ => continue,
                },
                Kind::Ite => match (io.hwm(self.kind, self.base, reg >> 8), io.hwm(self.kind, self.base, reg & 0xFF)) {
                    (Ok(l), Ok(h)) => ite_rpm((h as u32) << 8 | l as u32),
                    _ => continue,
                },
                Kind::NuvotonEc => match io.ec16(self.base, *reg) {
                    Ok(v) if v != 0xFFFF => v as u32,
                    _ => continue,
                },
            };
            if rpm > 0 && rpm < 25000 {
                let name = match self.fan_names.iter().find(|(id, _)| id == label) {
                    Some((_, l)) => crate::i18n::t(l),
                    None => fan_label(label),
                };
                let shown = if steady { tracks.entry(*label).or_default().next(rpm, now) } else { Some(rpm) };
                let Some(rpm) = shown else { continue };
                out.push(Fan { id: label.to_string(), label: name, rpm });
            } else {
                // stopped: it goes at once, and starts afresh when it spins again
                tracks.remove(label);
            }
        }
        out
    }
}

impl SuperIo {
    /// NCT668x voltages and temperatures (the caller holds the bus lock). The stable ids are the
    /// register addresses, so a channel that drops out for a moment doesn't shift the others.
    fn ec_monitor(&self, io: &Io) -> (Vec<Volt>, Vec<Temp>) {
        let volts = self
            .ec_volts
            .iter()
            .filter_map(|(src, reg)| {
                let v = ec_volt(io.ec(self.base, *reg).ok()?, io.ec(self.base, reg + 1).ok()?);
                let (label, k) = match self.ec_board {
                    Some(b) => b.volts.iter().find(|(s, ..)| s == src).map(|&(_, l, k)| (l, k))?,
                    None => ec_volt_label(src, true)?,
                };
                let v = (v * k * 10000.0).round() / 10000.0;
                (v > 0.05).then(|| Volt { id: (*src).into(), label: crate::i18n::t(label), volts: v, raw: false })
            })
            .collect();
        let temps = self
            .ec_temps
            .iter()
            .filter_map(|(label, reg)| {
                let t = ec_temp(io.ec(self.base, *reg).ok()?, io.ec(self.base, reg + 1).ok()?)?;
                Some(Temp { id: format!("EC{reg:03X}"), label: crate::i18n::t(label), celsius: t })
            })
            .collect();
        (volts, temps)
    }

    /// Every NCT668x voltage channel at the pin, for the diagnostics file: (source, V).
    /// Every voltage input at the chip pin, before the board's dividers (for the diagnostics file and
    /// for building a board table against another tool's readings).
    fn raw_pins(&self) -> Vec<(&'static str, f64)> {
        let generic = match self.kind {
            Kind::NuvotonEc => return self.ec_volts_raw(),
            Kind::Ite => ite_generic(&self.chip),
            Kind::Nuvoton => nuvoton_generic(&self.chip),
        };
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return vec![] };
        let io = Io(&self.m);
        let out = generic.volts.iter().filter_map(|v| Some((v.id, (io.hwm(self.kind, self.base, v.reg).ok()? as f64 * generic.gain * 1000.0).round() / 1000.0))).collect();
        if self.kind == Kind::Nuvoton {
            io.nuvoton_bank0(self.base);
        }
        out
    }

    fn ec_volts_raw(&self) -> Vec<(&'static str, f64)> {
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return vec![] };
        let io = Io(&self.m);
        self.ec_volts
            .iter()
            .filter_map(|(src, reg)| Some((*src, ec_volt(io.ec(self.base, *reg).ok()?, io.ec(self.base, reg + 1).ok()?))))
            .collect()
    }
}

// ------------------------------------------------------------------ diagnostics

pub fn dump() -> String {
    let m = match ring0::module(Mod::LpcIo) {
        Ok(m) => m,
        Err(e) => return e + "\n",
    };
    let mut r = String::new();
    {
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 2000) else { return "ISA bus busy\n".into() };
        let io = Io(&m);
        for slot in 0..2u64 {
            match probe(&io, slot) {
                Ok(p) => {
                    r.push_str(&format!("slot {slot}: nuvoton_id={:04X?} ite_id={:04X?} found={:?} problem={:?} unlocked={}\n", p.nuvoton_id, p.ite_id, p.found.map(|f| (f.1, f.3)), p.problem, p.unlocked));
                    let known = p.found.is_some() || p.problem.is_some();
                    if let Some((Kind::NuvotonEc, _, _, base)) = p.found {
                        // monitor channels 0x100–0x13F, fan RPM 0x140–0x15F, monitor sources 0x1A0–0x1BF,
                        // customer ID 0x602, fan input config 0xA00–0xA0F
                        let regs = (0x100..0x160u16).chain(0x1A0..0x1C0).chain(0x602..0x604).chain(0xA00..0xA10);
                        let line: Vec<String> = regs.map(|g| format!("{g:03X}={}", io.ec(base, g).map(|v| format!("{v:02X}")).unwrap_or("--".into()))).collect();
                        r.push_str(&format!("ec @ {base:#X}: {}\n", line.join(" ")));
                    } else if let Some((kind, _, _, base)) = p.found {
                        let regs: Vec<u16> = match kind {
                            Kind::Nuvoton => (0x40..0x50u16)
                                .chain([0x05D])
                                .chain(0x073..0x07F)
                                .chain(0x400..0x40A)
                                .chain(0x480..0x4A3)
                                .chain(0x4C0..0x4D0)
                                .chain(0x621..0x62C)
                                .chain([0x804F])
                                .collect(),
                            // the whole environment controller, as LibreHardwareMonitor's report lists it: the
                            // fan control registers (0x13–0x17 modes, 0x60–0x7F / 0x90–0xAF SmartGuardian
                            // curves and duties) say what the board's fan software or BIOS set up
                            Kind::Ite => (0x00..0x100u16).collect(),
                            Kind::NuvotonEc => vec![],
                        };
                        let line: Vec<String> = regs.iter().map(|g| format!("{g:03X}={}", io.hwm(kind, base, *g).map(|v| format!("{v:02X}")).unwrap_or("--".into()))).collect();
                        if kind == Kind::Nuvoton {
                            io.nuvoton_bank0(base);
                        }
                        r.push_str(&format!("hwm @ {base:#X}: {}\n", line.join(" ")));
                    }
                    if known {
                        break; // same rule as open(): leave the second port alone
                    }
                }
                Err(c) => r.push_str(&format!("slot {slot}: {}\n", ring0::err_text(c))),
            }
        }
    }
    match SuperIo::open() {
        Ok(s) => {
            let x = s.read(false);
            r.push_str(&format!("chip {} board table {:?}\nfans {:?}\nvolts {:?}\ntemps {:?}\n", s.chip, s.board, x.fans, x.volts, x.temps));
            r.push_str(&format!("raw volts {:?}\n", s.raw_pins()));
            if let Some(x) = x.second {
                r.push_str(&format!("second chip {}\nvolts {:?}\ntemps {:?}\n", x.chip, x.volts, x.temps));
            }
            if let Some(side) = &s.side {
                if let Some(_l) = BusLock::take(ring0::LOCK_ISA, 2000) {
                    r.push_str(&side.dump());
                }
            }
        }
        Err(e) => r.push_str(&format!("{e}\n")),
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs an elevated prompt and PawnIO; on a board whose firmware locks the monitor (ASUS) this
    /// clears the lock (`unlock_monitor`, logged). Prints the board's readings and every
    /// pin voltage five times, a second apart, to line up with that tool:
    /// cargo test --lib live_superio -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_superio() {
        match SuperIo::open() {
            Ok(s) => {
                println!("chip {} board table {:?}", s.chip, s.board);
                for _ in 0..5 {
                    let x = s.sample();
                    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
                    println!("{t} fans {:?}", x.fans.iter().map(|f| (&f.label, f.rpm)).collect::<Vec<_>>());
                    println!("{t} volts {:?}", x.volts.iter().map(|v| (&v.label, v.volts)).collect::<Vec<_>>());
                    println!("{t} temps {:?}", x.temps.iter().map(|v| (&v.label, v.celsius)).collect::<Vec<_>>());
                    println!("{t} pins {:?}", s.raw_pins());
                    if let Some(x) = &x.second {
                        println!("{t} {} volts {:?}", x.chip, x.volts.iter().map(|v| (&v.label, v.volts)).collect::<Vec<_>>());
                        println!("{t} {} temps {:?}", x.chip, x.temps.iter().map(|v| (&v.label, v.celsius)).collect::<Vec<_>>());
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            Err(e) => println!("{e}"),
        }
        crate::ring0::clean_exit();
    }

    /// SYSFAN's register on the ROG STRIX B650E-I (2026-12-23), once per chip measurement, while the
    /// board took the duty from 100 % down to 47 % and up again: 2772, 854 and 976 / 948 are miscounts.
    #[test]
    fn a_miscounted_fan_turn_is_not_shown() {
        const SYS: [u32; 48] = [
            1928, 2057, 1982, 1713, 1672, 1537, 1586, 1445, 1523, 1386, 1477, 2772, 1314, 1415, 1416, 1398, 1393, 1264, 1261, 1262, 1354, 1339, 1343, 854, 1322, 1246, 1253,
            1272, 1267, 1264, 1367, 1340, 1284, 1537, 1457, 1537, 1510, 1409, 976, 948, 1433, 1358, 1425, 1337, 1320, 1285, 1269, 1371,
        ];
        let t0 = Instant::now();
        let show = |v: &[u32], step_s: u64| {
            let mut t = FanTrack::default();
            v.iter().enumerate().map(|(i, r)| t.next(*r, t0 + Duration::from_secs(step_s * i as u64))).collect::<Vec<_>>()
        };
        // the live monitor reads every other second, so either half of the series may be what it sees
        for from in 0..2 {
            let seen: Vec<u32> = SYS.iter().skip(from).step_by(2).copied().collect();
            let shown = show(&seen, 2);
            assert_eq!(shown[0], None);
            for (i, x) in shown.iter().enumerate().skip(1) {
                let x = x.expect("shown from the second read on");
                assert!((1200..=2100).contains(&x), "read {i}: {} shown as {x}", seen[i]);
                // everything but the miscounts shows at once
                assert!(x == seen[i] || [2772, 854, 976, 948].contains(&seen[i]), "read {i}: {} shown as {x}", seen[i]);
            }
        }
        // a real change shows with the next read, a fast spin-up with the third at the latest
        assert_eq!(show(&[1300, 1310, 2000, 2060], 2), [None, Some(1310), Some(1310), Some(2060)]);
        assert_eq!(show(&[1300, 1310, 500, 800, 2600, 2650], 2)[2..], [Some(1310), Some(1310), Some(2600), Some(2650)]);
        // a miscount in the first read, and a pause after which nothing old is held on to
        assert_eq!(show(&[2772, 1330, 1340], 2), [None, None, Some(1340)]);
        assert_eq!(show(&[1300, 1310, 700, 705], 30), [None; 4]);
    }

    /// The chip holds one measurement for a good second, so two quick reads may both see the same
    /// miscount: the B650E-I's SYSFAN started at 1004 RPM with 1433 next (7700X, 2026-12-23).
    #[test]
    fn one_measurement_read_twice_is_not_two() {
        let t0 = Instant::now();
        let show = |v: &[(u64, u32)]| {
            let mut t = FanTrack::default();
            v.iter().map(|(ms, r)| t.next(*r, t0 + Duration::from_millis(*ms))).collect::<Vec<_>>()
        };
        // right after the chip was opened the sampler reads again a second later, or sooner
        assert_eq!(show(&[(0, 1004), (1000, 1004), (2000, 1433), (4000, 1422)]), [None, None, None, Some(1422)]);
        assert_eq!(show(&[(0, 1004), (400, 1004), (1400, 1433), (3400, 1422)]), [None, None, None, Some(1422)]);
        // the same while a speed is shown, and quick reads don't add up to the third one
        assert_eq!(show(&[(0, 1400), (2000, 1410), (4000, 2772), (4300, 2772), (4600, 2772), (6000, 1390)])[1..], [Some(1410), Some(1410), Some(1410), Some(1410), Some(1390)]);
        // a steady fan still shows with the first read of a new measurement
        assert_eq!(show(&[(0, 1430), (1000, 1430), (2000, 1430)]), [None, None, Some(1430)]);
    }

    /// SYSFAN and CPUFAN over 50 s: every change of the chip's speed register beside the duty the
    /// board drives the fan with (bank 0, 0x01 / 0x03, Linux nct6775 REG_PWM_READ) and the raw count
    /// (0x4B0), and what `sample` shows, read every 2 s like the live monitor. Elevated: cargo test --lib live_fan_series -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_fan_series() {
        let s = SuperIo::open().expect("chip");
        if s.kind != Kind::Nuvoton {
            println!("{}: not a banked Nuvoton chip", s.chip);
            return;
        }
        let io = Io(&s.m);
        let start = Instant::now();
        let mut last = [(0u32, 0u32); 2];
        let mut next = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(50) {
            if let Some(_l) = BusLock::take(ring0::LOCK_ISA, 100) {
                let r = |reg: u16| io.hwm(s.kind, s.base, reg).unwrap_or(0) as u32;
                for (i, (rpm, count, duty)) in [(0x4C0u16, 0x4B0u16, 0x001u16), (0x4C2, 0x4B2, 0x003)].into_iter().enumerate() {
                    let v = r(rpm) << 8 | r(rpm + 1);
                    let c = r(count) << 5 | (r(count + 1) & 0x1F);
                    let d = r(duty);
                    if (v, d) != last[i] {
                        println!("{:6} {} rpm {v:5} count {c:5} duty {:3.0}%", start.elapsed().as_millis(), ["SYS", "CPU"][i], d as f64 / 2.55);
                        last[i] = (v, d);
                    }
                }
                io.nuvoton_bank0(s.base);
            }
            if start.elapsed() >= next {
                next += Duration::from_secs(2);
                println!("{:6} shown {:?}", start.elapsed().as_millis(), s.sample().fans.iter().map(|f| f.rpm).collect::<Vec<_>>());
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        crate::ring0::clean_exit();
    }

    /// The diagnostics file's Super I/O part, elevated: cargo test --lib live_superio_dump -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_superio_dump() {
        println!("{}", dump());
        crate::ring0::clean_exit();
    }

    #[test]
    fn chips_and_rpm() {
        assert_eq!(nuvoton_chip(0xD428).map(|c| c.0), Some("NCT6798D"));
        assert_eq!(nuvoton_chip(0xD42B).map(|c| c.0), Some("NCT6798D")); // this PC
        assert_eq!(nuvoton_chip(0xD806).map(|c| c.0), Some("NCT6701D")); // X870E HERO
        assert_eq!(nuvoton_chip(0xD802).map(|c| c.0), Some("NCT6796D-S")); // X670E Taichi Carrara
        assert_eq!(nuvoton_chip(0xD800).map(|c| c.0), Some("NCT6799D"));
        assert_eq!(nuvoton_chip(0xD42A).map(|c| c.0), Some("NCT6796D-R"));
        assert_eq!(nuvoton_chip(0xD423).map(|c| c.0), Some("NCT6796D"));
        assert_eq!(nuvoton_chip(0xD451).map(|c| c.0), Some("NCT6797D"));
        assert_eq!(nuvoton_chip(0xC803).map(|c| c.0), Some("NCT6791D"));
        assert_eq!(nuvoton_chip(0xD802).map(|c| c.1), Some(7));
        assert_eq!(nuvoton_chip(0xB473), None); // NCT6775F: older monitor layout
        assert_eq!(nuvoton_chip(0xD440), None); // NCT6686D: embedded-controller monitor, see below
        assert_eq!(nuvoton_ec_chip(0xD592), Some("NCT6687D"));
        assert_eq!(nuvoton_ec_chip(0xD441), Some("NCT6686D"));
        assert_eq!(nuvoton_ec_chip(0xD42B), None);
        // inputs 0, 1 and 3 in use on an MSI board; an unknown board gets plain numbers
        let mut cfg = [0u8; 16];
        cfg[0] = 0x81;
        cfg[1] = 0x80;
        cfg[3] = 0x9F;
        cfg[15] = 0xFF; // not readable: not a fan
        assert_eq!(ec_fans(&cfg, 0x201), vec![("CPU_FAN1", 0x140), ("PUMP_FAN1", 0x142), ("SYS_FAN2", 0x146)]);
        assert_eq!(ec_fans(&cfg, 0x1234)[2], ("FAN4", 0x146));
        // MSI B850M POWER: no input marked (A08/A09/A0B = 0x40), CPU fan at 0x140/0x141 = 05 1F = 1311 RPM
        let mut cfg = [0u8; 16];
        cfg[8] = 0x40;
        cfg[9] = 0x40;
        cfg[11] = 0x40;
        let f = ec_fans(&cfg, 0x20D);
        assert_eq!(f.len(), 8);
        assert_eq!((f[0], f[7]), (("CPU_FAN1", 0x140), ("SYS_FAN6", 0x14E)));
        // and its temperatures: 0x100–0x107 = 39 00 30 00 2B 80 2E 00
        assert_eq!(ec_temp(0x39, 0x00), Some(57.0));
        assert_eq!(ec_temp(0x2B, 0x80), Some(43.5));
        assert_eq!(ec_temp(0x00, 0x00), None); // not wired
        assert_eq!(ec_temp(0xF6, 0x00), None); // −10 °C: nonsense for a board sensor

        // monitor sources: the B850M POWER's temperature channels (46 82 89 8C) carry no voltage;
        // a VCC channel (0x60, bit 7 set) at 6, VIN0 at 16, an unknown source and an unread byte
        let mut mon = [0x80u8; 32];
        mon[..4].copy_from_slice(&[0x46, 0x82, 0x89, 0x8C]);
        mon[6] = 0xE0;
        mon[16] = 0x66;
        mon[17] = 0x7F;
        mon[18] = 0xFF;
        assert_eq!(ec_volt_channels(&mon), vec![("VCC", 0x10C), ("VIN0", 0x120)]);
        // the board's voltage channels 16–31: MON_CFG 0x1B0–0x1BF and registers 0x120–0x13F
        let mut mon = [0u8; 32];
        mon[16..].copy_from_slice(&[0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0x6B, 0x6C, 0xED, 0x60, 0x61, 0x62, 0x63, 0x64, 0x65, 0x00, 0x09]);
        let regs: [u8; 32] = [
            0x3E, 0xA0, 0x3F, 0x20, 0x4C, 0xA0, 0x2B, 0xE0, 0x52, 0x60, 0x16, 0xC0, 0x29, 0x40, 0x60, 0x40, 0xCD, 0xC0, 0xD2, 0xC0, 0xD2, 0x80,
            0x7F, 0xC0, 0xC4, 0x00, 0x72, 0xC0, 0x00, 0x00, 0x2B, 0x80,
        ];
        let ch = ec_volt_channels(&mon);
        assert_eq!(ch.len(), 14); // channel 30 is off, 31 is a temperature (thermistor 15 again)
        let shown: Vec<(&str, String)> = ch
            .iter()
            .filter_map(|(src, reg)| {
                let o = (*reg - 0x120) as usize;
                ec_volt_label(src, true).map(|(l, k)| (l, format!("{:.3}", ec_volt(regs[o], regs[o + 1]) * k)))
            })
            .collect();
        // HWiNFO at the same time: +12V 12.000–12.072, +5V 5.050, SoC 1.226, VDDIO 1.404, Vcore 0.87–1.44,
        // +3.3V 3.288–3.300, 3VSB 3.372, AVSB 3.368–3.376, VTT 2.044, VBAT 3.132–3.144, VREF 1.836
        let want = [
            ("+12V", "12.024"),
            ("+5V", "5.050"),
            ("CPU SoC 电压", "1.226"),
            ("CPU 内存接口电压（VDDIO）", "1.404"),
            ("CPU 核心电压（Vcore）", "1.318"),
            ("+3.3V", "3.292"),
            ("+3.3V 待机（3VSB）", "3.372"),
            ("模拟待机电压（AVSB）", "3.368"),
            ("VTT", "2.044"),
            ("主板电池（VBAT）", "3.136"),
            ("参考电压（VREF）", "1.836"),
        ];
        assert_eq!(shown, want.iter().map(|(l, v)| (*l, v.to_string())).collect::<Vec<_>>());
        // the ASRock X870E Taichi OCF's NCT6686D (2026-12-20): MON_CFG 0x1A0–0x1B1 and registers
        // 0x100–0x123 as read, against HWiNFO 8.60 at the same moment
        let b = ec_board("NCT6686D", "ASRock", "X870E Taichi OCF").expect("table");
        assert!(ec_board("NCT6686D", "ASRock", "X870E Taichi").is_none() && ec_board("NCT6687D", "ASRock", "X870E Taichi OCF").is_none());
        let mut mon = [0u8; 32];
        mon[..18].copy_from_slice(&[0x38, 0x08, 0x09, 0x46, 0x0A, 0x66, 0x0C, 0x0D, 0x69, 0x6B, 0x6C, 0x39, 0x3A, 0x3B, 0x62, 0x63, 0x64, 0x6D]);
        let regs: [u8; 36] = [
            0x00, 0x00, 0x32, 0x80, 0x32, 0x80, 0x3C, 0x00, 0x2D, 0x80, 0x4C, 0x00, 0x2A, 0x80, 0x2B, 0x80, 0x68, 0x00, 0x4F, 0x00, 0x49, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0xD4, 0x00, 0x74, 0x00, 0xD2, 0x00, 0x57, 0x00,
        ];
        let at = |reg: u16| ((reg - 0x100) as usize, ());
        let temps: Vec<(&str, f64)> = ec_board_temps(b, &mon).iter().filter_map(|(l, reg)| ec_temp(regs[at(*reg).0], regs[at(*reg).0 + 1]).map(|t| (*l, t))).collect();
        // HWiNFO: Motherboard 50.5, CPU 60, MOS 45.5, T_SENSOR1 42.5, T_SENSOR2 43.5 ("T15" 50.5 not shown)
        assert_eq!(temps, vec![("主板温度", 50.5), ("CPU 温度（主板测得）", 60.0), ("供电模块（MOS）温度", 45.5), ("外接温度探头 1（T_SENSOR1）", 42.5), ("外接温度探头 2（T_SENSOR2）", 43.5)]);
        let volts: Vec<(&str, String)> = ec_volt_channels(&mon)
            .iter()
            .filter_map(|(src, reg)| {
                let &(_, l, k) = b.volts.iter().find(|(s, ..)| s == src)?;
                let o = at(*reg).0;
                Some((l, format!("{:.3}", ec_volt(regs[o], regs[o + 1]) * k)))
            })
            .collect();
        // HWiNFO: Vcore 1.216, VDDCR_SOC_RUN 1.264, VDD_MISC 1.168, AVSB 3.392, +1.8V PLL 1.856, VBAT 3.360,
        // VDDIO_MEM_S3 1.392 ("VIN3" 1.664 not shown)
        let want = [
            ("CPU 核心电压（Vcore）", "1.216"),
            ("CPU SoC 电压", "1.264"),
            ("CPU MISC（VDD_MISC）", "1.168"),
            ("模拟待机电压（AVSB）", "3.392"),
            ("1.8V PLL", "1.856"),
            ("主板电池（VBAT）", "3.360"),
            ("CPU 内存接口电压（VDDIO）", "1.392"),
        ];
        assert_eq!(volts, want.iter().map(|(l, v)| (*l, v.to_string())).collect::<Vec<_>>());
        // other boards: only the rails inside the chip get a name
        assert_eq!(ec_volt_label("VIN0", false), None);
        assert_eq!(ec_volt_label("VCC", false), Some(("+3.3V", 1.0)));
        assert_eq!(fan_label("SYS_FAN2"), "机箱风扇 2（SYS_FAN2）");
        assert_eq!(ite_chip(0x8689).map(|c| c.1), Some(6));
        // laptop embedded controllers are named, not reported as unknown Super I/O chips
        assert_eq!(laptop_ec(0x5571), Some("ITE IT5571"));
        assert_eq!(ite_chip(0x5571), None);
        assert_eq!(laptop_ec(0x8689), None);
        // fan 6 lives elsewhere on IT8625E / IT8665E; other six-fan chips keep 0x4C/0x4D
        assert_eq!(ite_fans("IT8625E", 6)[5], ("FAN6", 0x9394));
        assert_eq!(ite_fans("IT8665E", 6)[5].1, 0x9394);
        assert_eq!(ite_fans("IT8689E", 6)[5].1, 0x4C4D);
        assert_eq!(ite_fans("IT8628E", 5).len(), 5);
        // IT8613E (Minisforum BD790i): fans 2–5 only, no VIN3, 12 mV steps
        assert_eq!(ite_chip(0x8613), Some(("IT8613E", 5)));
        assert_eq!(ite_fans("IT8613E", 5).iter().map(|f| f.0).collect::<Vec<_>>(), ["FAN2", "FAN3", "FAN4", "FAN5"]);
        let m = ite_generic("IT8613E");
        assert!(m.volts.iter().all(|v| v.id != "VIN3") && m.volts.len() == 9 && m.gain == 0.0109);
        assert!(board_map("IT8613E", "Meigao Innovation Technology (Shen Zhen) Co., Ltd", "DRFXI").is_some());
        assert_eq!(ite_fans("IT8625E", 6)[..5], ITE_FANS[..5]);
        // the old IT8625E reading: 0x4C/0x4D = 5F/40 → count 0x405F → a bogus 40 RPM
        assert_eq!(ite_rpm(0x405F), 40);
        assert_eq!(ite_rpm(0xFFFF), 0);
        assert_eq!(ite_rpm(675), 1000);
        assert_eq!(fan_label("AUXFAN2"), "辅助风扇 2（AUXFAN2）");
        assert_eq!(fan_label("FAN3"), "风扇 3");
    }

    /// `hwm @ …` line of a ring0-diag file → register values.
    fn regs(line: &str) -> std::collections::HashMap<u16, u8> {
        line.split_whitespace()
            .filter_map(|p| p.split_once('='))
            .filter_map(|(r, v)| Some((u16::from_str_radix(r, 16).ok()?, u8::from_str_radix(v, 16).ok()?)))
            .collect()
    }

    /// IT8625E on a BIOSTAR X870E VALKYRIE (Ryzen 9 7950X3D), 2026-12-13, ring0-diag dump. HWiNFO 8.60
    /// three minutes later: Vcore 1.133 (load-dependent), in1 1.298, in2 2.035 (pin), in4 1.144,
    /// in5 1.826, in6 1.298, 3VSB 3.366, VBAT 3.278, AVCC3 3.322 V; T1 68, T2 52, T3 49 °C
    /// (T4–T6 −70 = unused).
    const X870E: &str = "020=64 021=76 022=B9 023=B8 024=68 025=A6 026=76 027=99 028=95 029=45 02A=34 02B=31 02C=BA 02D=BA 02E=BA 02F=97 058=90";

    #[test]
    fn ite_x870e_valkyrie() {
        let r = regs(X870E);
        let b = board_map("IT8625E", "BIOSTAR Group", "X870E VALKYRIE").expect("board table");
        let (v, t) = decode_monitor(&monitor(Kind::Ite, "IT8625E", Some(b)), |g| r.get(&g).copied());
        let got: Vec<(&str, f64)> = v.iter().map(|x| (x.id.as_str(), x.volts)).collect();
        assert_eq!(
            got,
            [("VIN0", 1.1), ("VIN2", 12.21), ("VIN4", 1.144), ("VIN6", 1.298), ("3VSB", 3.366), ("VBAT", 3.278), ("AVCC3", 3.322)]
        );
        assert!(v.iter().all(|x| !x.raw));
        assert_eq!(v[1].label, "+12V");
        let got: Vec<(&str, f64)> = t.iter().map(|x| (x.id.as_str(), x.celsius)).collect();
        assert_eq!(got, [("TMPIN1", 69.0), ("TMPIN2", 52.0), ("TMPIN3", 49.0)]);
        assert_eq!(t[0].label, "CPU");

        // the same chip on a board without a table: pin voltages, labelled by input
        let (v, t) = decode_monitor(&monitor(Kind::Ite, "IT8625E", None), |g| r.get(&g).copied());
        assert_eq!(v.len(), 10);
        assert_eq!((v[2].id.as_str(), v[2].volts, v[2].raw), ("VIN2", 2.035, true));
        assert_eq!(v[2].label, "电压 VIN2");
        assert_eq!((v[5].volts, v[7].volts, v[7].raw), (1.826, 3.366, false));
        assert_eq!(t.len(), 3); // 0x2C–0x2E are not read on this chip
        assert_eq!(t[1].label, "温度 TMPIN2");
        // other makers and models don't pick up the table
        assert!(board_map("IT8625E", "ASUSTeK COMPUTER INC.", "X870E VALKYRIE").is_none());
        assert!(board_map("IT8689E", "BIOSTAR Group", "X870E VALKYRIE").is_none());
        assert!(board_map("IT8625E", "BIOSTAR Group", "x670e valkyrie ").is_some());
    }

    #[test]
    fn nuvoton_inputs() {
        // made-up values in the NCT6798D layout: Vcore 1.2 V, 3VCC 3.344 V, VBAT gated by 0x5D bit 0
        let mut r = std::collections::HashMap::from([(0x480u16, 150u8), (0x481, 0), (0x483, 209), (0x488, 196), (0x490, 31), (0x491, 0x80), (0x492, 127), (0x496, 40), (0x05D, 0)]);
        let m = monitor(Kind::Nuvoton, "NCT6798D", None);
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let got: Vec<(&str, f64)> = v.iter().map(|x| (x.id.as_str(), x.volts)).collect();
        assert_eq!(got, [("CPUVCORE", 1.2), ("3VCC", 3.344)]);
        let got: Vec<(&str, f64)> = t.iter().map(|x| (x.id.as_str(), x.celsius)).collect();
        assert_eq!(got, [("SYSTIN", 31.0), ("TSENSOR", 40.0)]);
        r.insert(0x05D, 1);
        let (v, _) = decode_monitor(&m, |g| r.get(&g).copied());
        assert_eq!(v.last().map(|x| (x.id.as_str(), x.volts)), Some(("VBAT", 3.136)));
        assert_eq!(monitor(Kind::Nuvoton, "NCT6779D", None).volts.len(), 15);
        assert!(!monitor(Kind::Nuvoton, "NCT6797D", None).temps.iter().any(|t| t.id == "TSENSOR"));
        // an ASUS table: +12V through 11:1 on VIN0 (register 0x484)
        let b = board_map("NCT6798D", "ASUSTeK COMPUTER INC.", "ROG MAXIMUS Z690 HERO").expect("board table");
        let m = monitor(Kind::Nuvoton, "NCT6798D", Some(b));
        let v12 = m.volts.iter().find(|v| v.label == Some("+12V")).unwrap();
        assert_eq!((v12.reg, v12.mul), (0x484, 12.0));
        assert_eq!(m.temps.len(), 7); // no temperature table: the chip's own list
        // this PC's STRIX Z690-A D4: fan header names only, every voltage input stays (raw pins)
        let b = board_map("NCT6798D", "ASUSTeK COMPUTER INC.", "ROG STRIX Z690-A GAMING WIFI D4").expect("board table");
        assert_eq!(monitor(Kind::Nuvoton, "NCT6798D", Some(b)).volts.len(), 16);
        assert_eq!(b.fans.iter().find(|f| f.0 == "AUXFAN4").map(|f| f.1), Some("一体式水冷水泵（AIO_PUMP）"));
        // the X870E HERO: Vcore read 1.224 V at the pin is 1.3587 V (HWiNFO), T_SENSOR sits at 0x4A2
        let b = board_map("NCT6701D", "ASUSTeK COMPUTER INC.", "ROG CROSSHAIR X870E HERO").expect("board table");
        let m = monitor(Kind::Nuvoton, "NCT6701D", Some(b));
        let mut r = std::collections::HashMap::new();
        for (reg, v) in [(0x480u16, 0x99u8), (0x484, 0x7E), (0x489, 0xD2), (0x48E, 0x9B), (0x490, 43), (0x491, 43), (0x496, 26), (0x4A2, 32)] {
            r.insert(reg, v);
        }
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        assert_eq!((volt("CPUVCORE"), volt("VIN0"), volt("VTT")), (Some(1.3586), Some(12.096), Some(3.36)));
        assert_eq!(volt("VIN7"), Some(1.8256)); // 1.8V PLL: 1.24 V at the pin, HWiNFO 1.8262 V
        assert!(volt("VIN9").is_none());
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 43.0), ("TSENSOR", 32.0)]);
        // the X870E APEX (2026-12-19): the HERO's rails, CPUFAN / AUXFAN1 named as HWiNFO names them
        let b = board_map("NCT6701D", "ASUSTeK COMPUTER INC.", "ROG CROSSHAIR X870E APEX").expect("board table");
        let m = monitor(Kind::Nuvoton, "NCT6701D", Some(b));
        let mut r = std::collections::HashMap::new();
        // pins: Vcore 1.152, VIN1 1.016, VIN0 1.0, VIN8 0.992, VIN4 1.064, VIN3 1.256, VIN7 1.232 V
        for (reg, v) in [(0x480u16, 144u8), (0x481, 127), (0x484, 125), (0x485, 124), (0x486, 133), (0x48D, 157), (0x48E, 154), (0x490, 41)] {
            r.insert(reg, v);
        }
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        // HWiNFO: +5V 5.08, +12V 12, VMISC 1.1011, 1.8V PLL 1.8144 (0.6 mV above 17:36, as on the HERO)
        assert_eq!((volt("VIN1"), volt("VIN0"), volt("VIN8"), volt("VIN7")), (Some(5.08), Some(12.0), Some(1.1011), Some(1.8138)));
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 41.0)]);
        assert_eq!(b.fans.iter().map(|f| f.0).collect::<Vec<_>>(), ["CPUFAN", "AUXFAN1"]);
        // the X670E EXTREME (NCT6799D, 2026-12-20): pins Vcore 1.184, VIN2 1.032, VIN3 1.272,
        // VIN7 1.224 V; SYSTIN 38 °C, 0x496 (HWiNFO's unnamed Temp9) 26 °C
        let b = board_map("NCT6799D", "ASUSTeK COMPUTER INC.", "ROG CROSSHAIR X670E EXTREME").expect("board table");
        let m = monitor(Kind::Nuvoton, "NCT6799D", Some(b));
        let mut r = std::collections::HashMap::new();
        for (reg, v) in [(0x480u16, 148u8), (0x48C, 129), (0x48D, 159), (0x48E, 153), (0x490, 38), (0x496, 26)] {
            r.insert(reg, v);
        }
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        // HWiNFO: Vcore 1.3143, 1.8V_ALW 1.8225, CPU VDDIO / MC 1.4119, 1.8V_RUN 1.8027
        assert_eq!((volt("CPUVCORE"), volt("VIN2"), volt("VIN3"), volt("VIN7")), (Some(1.3142), Some(1.8225), Some(1.4119), Some(1.802)));
        assert!(volt("VIN9").is_none());
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 38.0)]);
        assert_eq!(b.fans.iter().map(|f| f.0).collect::<Vec<_>>(), ["CPUFAN", "AUXFAN3"]);
        // the ASRock X870E Taichi OCF's second chip (2026-12-20), pins as read there: VIN1 1.856,
        // VIN0 1.656, 3VCC 1.688, 3VSB 1.712, VIN6 0.528, VIN3 0.92 V; CPUVCORE is the NCT6686D's
        assert_eq!(ec_board("NCT6686D", "ASRock", "X870E Taichi OCF").and_then(|b| b.second), Some("NCT6796D-S"));
        let b = board_map("NCT6796D-S", "ASRock", "X870E Taichi OCF").expect("board table");
        let m = monitor(Kind::Nuvoton, "NCT6796D-S", Some(b));
        let mut r = std::collections::HashMap::new();
        for (reg, v) in [(0x480u16, 168u8), (0x481, 232), (0x483, 211), (0x484, 207), (0x487, 214), (0x48B, 66), (0x48D, 115), (0x490, 48), (0x491, 48)] {
            r.insert(reg, v);
        }
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        // HWiNFO: +12V 12.25, +5V 4.968, +3.3V 3.376, 3VSB 3.424, PCH +1.05V 1.056, PCH +1.8V 1.84
        assert_eq!(
            v.iter().map(|x| (x.label.as_str(), (x.volts * 1e4).round() / 1e4)).collect::<Vec<_>>(),
            [("+12V", 12.2496), ("+5V", 4.968), ("+3.3V（3VCC）", 3.376), ("+3.3V 待机（3VSB）", 3.424), ("PCH +1.05V", 1.056), ("PCH +1.8V", 1.84)]
        );
        assert!(v.iter().all(|x| !x.raw));
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 48.0)]);
    }

    #[test]
    fn asus_strix_b650e_i() {
        // register dump of 2026-12-21 (live_superio_dump), VBAT as read once HWiNFO had enabled it
        let chip = nuvoton_chip(0xD802).expect("chip").0;
        let b = board_map(chip, "ASUSTeK COMPUTER INC.", "ROG STRIX B650E-I GAMING WIFI").expect("board table");
        let m = monitor(Kind::Nuvoton, chip, Some(b));
        let mut r = std::collections::HashMap::new();
        for (i, v) in [0xB5u8, 0x7B, 0xD4, 0xD1, 0x7D, 0x80, 0x51, 0xD4, 0xCE, 0xD1, 0x55, 0x46, 0x80, 0x1D, 0xFF, 0x5E].into_iter().enumerate() {
            r.insert(0x480 + i as u16, v);
        }
        r.extend([(0x05D, 1u8), (0x490, 39), (0x491, 45), (0x493, 7), (0x496, 24)]);
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        // HWiNFO: +5V 4.9397, +12V 11.98, VTT 3.344, CPU VDDIO / MC 1.36, VMISC 1.12, 1.8V Standby 1.8083, VBAT 3.296
        assert_eq!((volt("CPUVCORE"), volt("VIN1"), volt("VIN0"), volt("VTT")), (Some(1.448), Some(4.9397), Some(11.98), Some(3.344)));
        assert_eq!((volt("VIN5"), volt("VIN6"), volt("VIN2"), volt("VBAT")), (Some(1.36), Some(1.12), Some(1.8083), Some(3.296)));
        assert!(v.iter().all(|x| !x.raw) && volt("VIN7").is_none());
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 39.0)]);
        // the ASRock boards with the same chip keep their own dividers
        assert!(board_map(chip, "ASRock", "ROG STRIX B650E-I GAMING WIFI").is_none());
    }

    #[test]
    fn asus_strix_x670e_i() {
        // the pins as read beside HWiNFO 8.70 on 2026-12-25 (live_superio)
        let chip = nuvoton_chip(0xD802).expect("chip").0;
        let b = board_map(chip, "ASUSTeK COMPUTER INC.", "ROG STRIX X670E-I GAMING WIFI").expect("board table");
        let m = monitor(Kind::Nuvoton, chip, Some(b));
        let mut r = std::collections::HashMap::new();
        for (i, v) in [0x86u8, 0x7F, 0xD4, 0xD1, 0x7F, 0x81, 0x32, 0xD4, 0xD0, 0xD1, 0x58, 0x45, 0x81, 0x1F, 0xFF, 0x52].into_iter().enumerate() {
            r.insert(0x480 + i as u16, v);
        }
        r.extend([(0x05D, 1u8), (0x490, 45), (0x491, 49), (0x492, 67), (0x493, 5), (0x496, 24)]);
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        // HWiNFO: +5V 5.1003, +12V 12.1717, VTT 3.344, CPU VDDIO / MC 1.408, VMISC 1.104, 1.8V Standby 1.8225, VBAT 3.328
        assert_eq!((volt("CPUVCORE"), volt("VIN1"), volt("VIN0"), volt("VTT")), (Some(1.072), Some(5.1003), Some(12.1717), Some(3.344)));
        assert_eq!((volt("VIN5"), volt("VIN6"), volt("VIN2"), volt("VBAT")), (Some(1.408), Some(1.104), Some(1.8225), Some(3.328)));
        assert!(v.iter().all(|x| !x.raw) && v.len() == 11);
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 45.0)]);
        assert_eq!(b.fans.iter().map(|f| f.0).collect::<Vec<_>>(), ["CPUFAN", "AUXFAN3", "AUXFAN4"]);
    }

    #[test]
    fn colorful_x870e_ultra_s() {
        // register dump of 2026-12-24 (live_superio_dump), taken while HWiNFO ran (0x5D bit 0 set)
        let chip = nuvoton_chip(0xD802).expect("chip").0;
        let b = board_map(chip, "COLORFUL", "iGame X870E ULTRA-S").expect("board table");
        let m = monitor(Kind::Nuvoton, chip, Some(b));
        let mut r = std::collections::HashMap::new();
        for (i, v) in [0x9Eu8, 0x7E, 0xCF, 0xCE, 0x7D, 0x83, 0x5E, 0xCD, 0xC9, 0xCE, 0x4F, 0x72, 0x82, 0x22, 0xE1, 0x82].into_iter().enumerate() {
            r.insert(0x480 + i as u16, v);
        }
        r.extend([(0x05D, 5u8), (0x490, 24), (0x491, 49), (0x492, 40), (0x493, 12), (0x496, 23)]);
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        // HWiNFO's names and values at the same time; its "VDD MISC" (VIN4) and "+3.3V" (VIN3) stay hidden
        let got: Vec<(&str, f64)> = v.iter().map(|x| (x.id.as_str(), (x.volts * 1e4).round() / 1e4)).collect();
        assert_eq!(
            got,
            [
                ("CPUVCORE", 1.264),
                ("VIN1", 4.968),
                ("AVSB", 3.312),
                ("3VCC", 3.296),
                ("VIN0", 12.0),
                ("VIN8", 1.048),
                ("3VSB", 3.28),
                ("VBAT", 3.216),
                ("VTT", 3.296),
                ("VIN5", 1.264),
                ("VIN6", 1.824),
                ("VIN2", 5.1257),
                ("VIN7", 1.8),
                ("VIN9", 1.04),
            ]
        );
        assert!(v.iter().all(|x| !x.raw));
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 24.0)]);
        // before HWiNFO switched the battery monitor on (0x5D = 04): no battery voltage, not a wrong one
        r.insert(0x05D, 4);
        assert!(decode_monitor(&m, |g| r.get(&g).copied()).0.iter().all(|x| x.id != "VBAT"));
        // no other Colorful board takes this wiring
        assert!(board_map(chip, "COLORFUL", "iGame X870E VULCAN OC").is_none());
    }

    #[test]
    fn asrock_x670e_taichi_carrara() {
        // chip 0xD802 as HWiNFO names it, 2026-12-21
        let chip = nuvoton_chip(0xD802).expect("chip").0;
        let b = board_map(chip, "ASRock", "X670E Taichi Carrara").expect("board table");
        let m = monitor(Kind::Nuvoton, chip, Some(b));
        let mut r = std::collections::HashMap::new();
        // pins: Vcore 1.336, VIN1 1.8, VIN0 1.64, VTT 0.904, VIN5 0.624, VIN6 0.568, VIN3 0.904, VIN7 1.336 V
        for (reg, v) in [(0x480u16, 167u8), (0x481, 225), (0x484, 205), (0x489, 113), (0x48A, 78), (0x48B, 71), (0x48D, 113), (0x48E, 167), (0x490, 55), (0x491, 48), (0x496, 23)] {
            r.insert(reg, v);
        }
        let (v, t) = decode_monitor(&m, |g| r.get(&g).copied());
        let volt = |id: &str| v.iter().find(|x| x.id == id).map(|x| (x.volts * 1e4).round() / 1e4);
        // HWiNFO: +12V 11.859, +5V 4.904, VTT 1.808, VDDCR_SOC 1.248, VDD_MISC 1.136, +1.8V 1.808
        assert_eq!((volt("VIN1"), volt("VIN0"), volt("VTT")), (Some(11.88), Some(4.92), Some(1.808)));
        assert_eq!((volt("VIN5"), volt("VIN6"), volt("VIN3")), (Some(1.248), Some(1.136), Some(1.808)));
        assert!(volt("VIN7").is_none()); // HWiNFO's "DRAM", not the modules' voltage
        assert!(volt("VBAT").is_none()); // off in this chip; the side EC measures it
        assert_eq!(t.iter().map(|x| (x.id.as_str(), x.celsius)).collect::<Vec<_>>(), [("SYSTIN", 55.0)]);
        // its NCT6686D on the other port, MON_CFG as read there (2026-12-21)
        let side = side_ec_map(chip, "ASRock", "X670E Taichi Carrara").expect("side EC table");
        assert_eq!(side.ec, "NCT6686D");
        assert!(side_ec_map(chip, "ASRock", "X670E Taichi OCF").is_none() && side_ec_map("NCT6799D", "ASRock", "X670E Taichi Carrara").is_none());
        let mut cfg = vec![0x38u8, 0x08, 0x09, 0x76, 0x66, 0x67, 0x68, 0x69, 0x6B, 0x6C, 0x6D, 0, 0, 0, 0, 0];
        cfg.extend([0x66, 0x67, 0x68, 0x6C, 0x6D, 0x76, 0x69, 0x6B, 0x60, 0x61, 0x62, 0x63, 0x64, 0, 0, 0]);
        let (temps, volts) = side_channels(side, &cfg);
        assert_eq!(temps.iter().map(|t| t.1).collect::<Vec<_>>(), [0x104]); // MOS on channel 2
        assert_eq!(volts.iter().map(|v| (v.0, v.2)).collect::<Vec<_>>(), [("VBAT", 0x138)]); // channel 28
        // VBAT there read 0xCE 0x00 = 3.296 V, as HWiNFO showed
        assert_eq!(ec_volt(0xCE, 0x00), 3.296);
    }
}
