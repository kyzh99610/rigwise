//! Fan speeds, voltages and temperatures from the motherboard's Super I/O chip (Nuvoton NCT67xx,
//! ITE IT86xx/IT87xx) through PawnIO's LpcIO module. **Read-only.** The only writes are the standard parts of the read protocol:
//! the config-mode enter/exit key, the logical-device select, and the hardware-monitor bank select
//! (always put back to bank 0). Nothing that controls a fan is ever written here.
//!
//! If the firmware has locked the hardware-monitor I/O space (Nuvoton register 0x28 bit 4), we do not
//! unlock it (that would be a change to the chip) and say so instead.

use serde::Serialize;
use std::sync::Arc;

use crate::ring0::{self, BusLock, Mod, Module};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Nuvoton,
    Ite,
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
}

pub struct SuperIo {
    m: Arc<Module>,
    kind: Kind,
    pub chip: String,
    base: u16,
    fans: Vec<(&'static str, u16)>,
    mon: Monitor,
    /// the board table in use ("BIOSTAR X870E VALKYRIE"), if any
    pub board: Option<String>,
}

/// Chip IDs (register 0x20/0x21) of Nuvoton chips with the NCT6779D-style hardware monitor.
/// Exact IDs first (as LibreHardwareMonitor names them), then the ID families of the Linux nct6775
/// driver, which ignores the low 3 revision bits (`id & 0xFFF8`). Seen on this PC: 0xD42B
/// (NCT6798D, ASUS ROG STRIX Z690-A GAMING WIFI D4).
fn nuvoton_chip(id: u16) -> Option<(&'static str, usize)> {
    Some(match id {
        0xC913 => ("NCT6792D-A", 6),
        0xD42A => ("NCT6796D-R", 6),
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

/// ITE chips with 16-bit fan counters.
fn ite_chip(id: u16) -> Option<(&'static str, usize)> {
    Some(match id {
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
        "IT8625E" => (0.011, 10, 3),
        "IT8792E" | "IT87952E" => (0.011, 9, 3),
        "IT8655E" | "IT8665E" => (0.0109, 9, 6),
        "IT8628E" | "IT8689E" | "IT8696E" => (0.012, 10, 6),
        "IT8686E" | "IT8688E" => (0.012, 10, 6),
        "IT8631E" => (0.012, 9, 2),
        "IT8620E" | "IT8721F" | "IT8728F" | "IT8771E" | "IT8772E" => (0.012, 9, 3),
        _ => (0.016, 9, 3), // IT8790E: LibreHardwareMonitor's default step
    }
}

/// Generic ITE inputs: 3VSB, VBAT and AVCC3 are halved inside the chip; the rest depend on the board.
fn ite_generic(chip: &str) -> Monitor {
    let (gain, nv, nt) = ite_monitor(chip);
    let volts = ITE_VIN[..nv]
        .iter()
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
    if matches!(chip, "NCT6798D" | "NCT6799D") {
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
    /// voltage inputs to show: (input id, label, mul); inputs not listed are hidden
    volts: &'static [(&'static str, &'static str, f64)],
    /// temperature inputs to show: (input id, label); empty = the chip's generic list
    temps: &'static [(&'static str, &'static str)],
}

const BOARDS: &[BoardMap] = &[
    // Checked on this board (Ryzen 9 7950X3D, 2026-12-13) against HWiNFO 8.60 and the CPU's own SVI3
    // telemetry: Vcore, VIN4 and VSOC read 4 % above SVI3 VDD / MISC / SOC (HWiNFO shows the same
    // numbers), VIN2 is the 12 V rail (12.2 V through 10k/2k). VIN1 is "DIMM" as on the X670E
    // VALKYRIE below (not checked); VIN3 and VIN5 (1.83 V, not VDDP) are unknown and hidden.
    BoardMap {
        maker: "BIOSTAR",
        products: &["X870E VALKYRIE"],
        chip: "IT8625E",
        volts: &[
            ("VIN0", tk!("CPU 核心（Vcore）"), 1.0),
            ("VIN1", tk!("内存（DIMM）"), 1.0),
            ("VIN2", "+12V", 6.0),
            ("VIN4", tk!("CPU MISC（VDD_MISC）"), 1.0),
            ("VIN6", tk!("CPU SoC（VSOC）"), 1.0),
            ("3VSB", tk!("+3.3V 待机（3VSB）"), 2.0),
            ("VBAT", tk!("主板电池（VBAT）"), 2.0),
            ("AVCC3", "AVCC3", 2.0),
        ],
        temps: &[("TMPIN1", "CPU"), ("TMPIN2", tk!("供电模块（VRM）")), ("TMPIN3", tk!("主板（System）"))],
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
        temps: &[("TMPIN1", "CPU"), ("TMPIN2", tk!("供电模块（VRM）")), ("TMPIN3", tk!("主板（System）"))],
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
    },
];

/// The board table for this chip on this board, if there is one.
fn board_map(chip: &str, maker: &str, product: &str) -> Option<&'static BoardMap> {
    let (maker, product) = (maker.to_uppercase(), product.trim().to_uppercase());
    BOARDS.iter().find(|b| b.chip == chip && maker.contains(b.maker) && b.products.contains(&product.as_str()))
}

/// The inputs to read: the chip's generic list, narrowed and renamed by the board table.
fn monitor(kind: Kind, chip: &str, board: Option<&BoardMap>) -> Monitor {
    let mut m = match kind {
        Kind::Ite => ite_generic(chip),
        Kind::Nuvoton => nuvoton_generic(chip),
    };
    if let Some(b) = board {
        m.volts = b
            .volts
            .iter()
            .filter_map(|&(id, label, mul)| m.volts.iter().find(|v| v.id == id).map(|v| VIn { label: Some(label), mul, ..*v }))
            .collect();
        if !b.temps.is_empty() {
            m.temps = b.temps.iter().filter_map(|&(id, label)| m.temps.iter().find(|t| t.id == id).map(|t| TIn { label: Some(label), ..*t })).collect();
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
}

/// What was found at one config port (for the result and the diagnostics file).
#[derive(Debug, Default)]
struct Probe {
    nuvoton_id: Option<u16>,
    ite_id: Option<u16>,
    found: Option<(Kind, &'static str, usize, u16)>,
    problem: Option<String>,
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
                return Err(tr!("主板固件锁住了风扇传感器接口（I/O space lock，华硕等主板常见）。解锁要改写芯片寄存器，这一版只读，所以先不读风扇转速"));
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
    io.nuvoton_exit(port);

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

impl SuperIo {
    pub fn open() -> Result<SuperIo, String> {
        let m = ring0::module(Mod::LpcIo)?;
        let _l = BusLock::take(ring0::LOCK_ISA, 2000).ok_or_else(|| tr!("Super I/O 正被其他程序占用，稍后再试"))?;
        let io = Io(&m);
        let mut seen = vec![];
        for slot in 0..2 {
            let p = probe(&io, slot).map_err(|c| tr!("读取 Super I/O 失败：{e}", e = ring0::err_text(c)))?;
            if let Some((kind, name, n, base)) = p.found {
                // the vendor ID in the hardware monitor confirms we talk to the right thing
                let ok = match kind {
                    Kind::Nuvoton => {
                        let hi = io.hwm(kind, base, 0x804F).unwrap_or(0);
                        let lo = io.hwm(kind, base, 0x004F).unwrap_or(0);
                        io.nuvoton_bank0(base);
                        (hi as u16) << 8 | lo as u16 == 0x5CA3
                    }
                    Kind::Ite => io.hwm(kind, base, 0x58).unwrap_or(0) == 0x90,
                };
                if !ok {
                    seen.push(tr!("{name}：硬件监控单元没有回应", name));
                    break; // a known chip on this port: leave the second port alone
                }
                let fans = match kind {
                    Kind::Nuvoton => NUVOTON_FANS[..n].to_vec(),
                    Kind::Ite => ite_fans(name, n),
                };
                drop(_l);
                let (maker, product) = crate::hw::board_id();
                let map = board_map(name, &maker, &product);
                let mon = monitor(kind, name, map);
                let board = map.map(|_| format!("{maker} {product}").trim().to_string());
                return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans, mon, board });
            }
            if let Some(e) = p.problem {
                // a known chip that we may not read: don't go poking the second port as well
                seen.push(e);
                break;
            } else if let Some(id) = p.nuvoton_id.or(p.ite_id) {
                seen.push(tr!("不认识的 Super I/O 芯片（ID {id}）", id = format!("{id:04X}")));
            }
        }
        Err(if seen.is_empty() { tr!("没有找到主板的 Super I/O 芯片（有的主板把风扇接在嵌入式控制器上，这种还读不了）") } else { seen.join(&tr!("；")) })
    }

    /// Fans, voltages and temperatures in one go (empty if another tool holds the bus).
    pub fn sample(&self) -> Sample {
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return Sample::default() };
        let io = Io(&self.m);
        let fans = self.read_fans(&io);
        let (volts, temps) = decode_monitor(&self.mon, |reg| io.hwm(self.kind, self.base, reg).ok());
        if self.kind == Kind::Nuvoton {
            io.nuvoton_bank0(self.base);
        }
        Sample { fans, volts, temps }
    }

    fn read_fans(&self, io: &Io) -> Vec<Fan> {
        let mut out = vec![];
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
            };
            if rpm > 0 && rpm < 25000 {
                out.push(Fan { id: label.to_string(), label: fan_label(label), rpm });
            }
        }
        out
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
                    r.push_str(&format!("slot {slot}: nuvoton_id={:04X?} ite_id={:04X?} found={:?} problem={:?}\n", p.nuvoton_id, p.ite_id, p.found.map(|f| (f.1, f.3)), p.problem));
                    let known = p.found.is_some() || p.problem.is_some();
                    if let Some((kind, _, _, base)) = p.found {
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
                            Kind::Ite => (0x00..0x60u16).chain(0x80..0x84).chain(0x93..0x95).collect(),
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
            let x = s.sample();
            r.push_str(&format!("chip {} board table {:?}\nfans {:?}\nvolts {:?}\ntemps {:?}\n", s.chip, s.board, x.fans, x.volts, x.temps));
        }
        Err(e) => r.push_str(&format!("{e}\n")),
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_and_rpm() {
        assert_eq!(nuvoton_chip(0xD428).map(|c| c.0), Some("NCT6798D"));
        assert_eq!(nuvoton_chip(0xD42B).map(|c| c.0), Some("NCT6798D")); // this PC
        assert_eq!(nuvoton_chip(0xD42A).map(|c| c.0), Some("NCT6796D-R"));
        assert_eq!(nuvoton_chip(0xD423).map(|c| c.0), Some("NCT6796D"));
        assert_eq!(nuvoton_chip(0xD451).map(|c| c.0), Some("NCT6797D"));
        assert_eq!(nuvoton_chip(0xC803).map(|c| c.0), Some("NCT6791D"));
        assert_eq!(nuvoton_chip(0xD802).map(|c| c.1), Some(7));
        assert_eq!(nuvoton_chip(0xB473), None); // NCT6775F: older monitor layout
        assert_eq!(nuvoton_chip(0xD440), None); // NCT6686D: different monitor, not ours
        assert_eq!(ite_chip(0x8689).map(|c| c.1), Some(6));
        // fan 6 lives elsewhere on IT8625E / IT8665E; other six-fan chips keep 0x4C/0x4D
        assert_eq!(ite_fans("IT8625E", 6)[5], ("FAN6", 0x9394));
        assert_eq!(ite_fans("IT8665E", 6)[5].1, 0x9394);
        assert_eq!(ite_fans("IT8689E", 6)[5].1, 0x4C4D);
        assert_eq!(ite_fans("IT8628E", 5).len(), 5);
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
            [("VIN0", 1.1), ("VIN1", 1.298), ("VIN2", 12.21), ("VIN4", 1.144), ("VIN6", 1.298), ("3VSB", 3.366), ("VBAT", 3.278), ("AVCC3", 3.322)]
        );
        assert!(v.iter().all(|x| !x.raw));
        assert_eq!(v[2].label, "+12V");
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
    }
}
