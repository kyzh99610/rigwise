//! Fan speeds from the motherboard's Super I/O chip (Nuvoton NCT67xx and NCT668x, ITE IT86xx/IT87xx)
//! through PawnIO's LpcIO module. **Read-only.** The only writes are the standard parts of the read
//! protocol: the config-mode enter/exit key, the logical-device select, the hardware-monitor bank
//! select (always put back to bank 0), and on NCT668x the embedded controller's page / index ports
//! (always handed back with 0xFF). Nothing that controls a fan is ever written here.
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

pub struct SuperIo {
    m: Arc<Module>,
    kind: Kind,
    pub chip: String,
    base: u16,
    fans: Vec<(&'static str, u16)>,
    /// board temperature channels (only where we know the names: NCT6687D on MSI boards)
    temps: Vec<(&'static str, u16)>,
    /// (source, register) of the voltage channels (NCT668x)
    volts: Vec<(&'static str, u16)>,
    /// MSI board: we know how its VIN inputs are wired
    msi: bool,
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

/// °C from an NCT668x temperature register pair.
fn ec_temp(hi: u8, lo: u8) -> Option<f64> {
    let t = hi as i8 as f64 + if lo & 0x80 != 0 { 0.5 } else { 0.0 };
    (t > 0.0 && t < 125.0).then_some(t)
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
        "CPU_FAN1" => tr!("CPU 风扇（CPU_FAN1）"),
        "PUMP_FAN1" => tr!("水泵风扇（PUMP_FAN1）"),
        r if r.starts_with("SYS_FAN") => tr!("机箱风扇 {n}（{r}）", n = &r[7..], r),
        r if r.starts_with("AUXFAN") => tr!("辅助风扇 {n}（{r}）", n = &r[6..], r),
        r if r.starts_with("FAN") => tr!("风扇 {n}", n = &r[3..]),
        r => r.into(),
    }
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
    if p.nuvoton_id.is_some() {
        return Ok(p); // a Nuvoton chip we don't know: don't send it the ITE key as well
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

impl SuperIo {
    pub fn open() -> Result<SuperIo, String> {
        let m = ring0::module(Mod::LpcIo)?;
        let _l = BusLock::take(ring0::LOCK_ISA, 2000).ok_or_else(|| tr!("Super I/O 正被其他程序占用，稍后再试"))?;
        let io = Io(&m);
        let mut seen = vec![];
        for slot in 0..2 {
            let p = probe(&io, slot).map_err(|c| tr!("读取 Super I/O 失败：{e}", e = ring0::err_text(c)))?;
            if let Some((kind, name, n, base)) = p.found {
                if kind == Kind::NuvotonEc {
                    // no vendor ID register here: the fan config must read as something other than all 0xFF
                    let cfg: Vec<u8> = (0..EC_FANS as u16).map(|i| io.ec(base, EC_FANIN_CFG + i).unwrap_or(0xFF)).collect();
                    let customer = io.ec16(base, EC_CUSTOMER_ID).unwrap_or(0);
                    if cfg.iter().all(|c| *c == 0xFF) || customer == 0xFFFF {
                        seen.push(tr!("{name}：硬件监控单元没有回应", name));
                        break;
                    }
                    let fans = ec_fans(&cfg, customer);
                    let temps = if name == "NCT6687D" && msi_customer(customer) { MSI_TEMPS.to_vec() } else { vec![] };
                    let mon: Vec<u8> = (0..EC_MONS).map(|i| io.ec(base, EC_MON_CFG + i).unwrap_or(0xFF)).collect();
                    let volts = ec_volt_channels(&mon);
                    drop(_l);
                    let msi = name == "NCT6687D" && msi_customer(customer);
                    return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans, temps, volts, msi });
                }
                // the vendor ID in the hardware monitor confirms we talk to the right thing
                let ok = match kind {
                    Kind::Nuvoton => {
                        let hi = io.hwm(kind, base, 0x804F).unwrap_or(0);
                        let lo = io.hwm(kind, base, 0x004F).unwrap_or(0);
                        io.nuvoton_bank0(base);
                        (hi as u16) << 8 | lo as u16 == 0x5CA3
                    }
                    Kind::Ite => io.hwm(kind, base, 0x58).unwrap_or(0) == 0x90,
                    Kind::NuvotonEc => unreachable!(),
                };
                if !ok {
                    seen.push(tr!("{name}：硬件监控单元没有回应", name));
                    break; // a known chip on this port: leave the second port alone
                }
                let fans = match kind {
                    Kind::Nuvoton => NUVOTON_FANS[..n].to_vec(),
                    Kind::Ite => ite_fans(name, n),
                    Kind::NuvotonEc => unreachable!(),
                };
                drop(_l);
                return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans, temps: vec![], volts: vec![], msi: false });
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

    pub fn fans(&self) -> Vec<Fan> {
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return vec![] };
        let io = Io(&self.m);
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
                Kind::NuvotonEc => match io.ec16(self.base, *reg) {
                    Ok(v) if v != 0xFFFF => v as u32,
                    _ => continue,
                },
            };
            if rpm > 0 && rpm < 25000 {
                out.push(Fan { id: label.to_string(), label: fan_label(label), rpm });
            }
        }
        if self.kind == Kind::Nuvoton {
            io.nuvoton_bank0(self.base);
        }
        out
    }
}

impl SuperIo {
    /// Board temperatures (label, °C); empty where we don't know the channel names.
    pub fn temps(&self) -> Vec<(&'static str, f64)> {
        if self.temps.is_empty() {
            return vec![];
        }
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return vec![] };
        let io = Io(&self.m);
        self.temps
            .iter()
            .filter_map(|(label, reg)| {
                let hi = io.ec(self.base, *reg).ok()?;
                let lo = io.ec(self.base, reg + 1).ok()?;
                ec_temp(hi, lo).map(|t| (*label, t))
            })
            .collect()
    }

    /// Every voltage channel: (source, volts at the pin).
    fn volts_raw(&self) -> Vec<(&'static str, f64)> {
        if self.volts.is_empty() {
            return vec![];
        }
        let Some(_l) = BusLock::take(ring0::LOCK_ISA, 200) else { return vec![] };
        let io = Io(&self.m);
        self.volts
            .iter()
            .filter_map(|(src, reg)| Some((*src, ec_volt(io.ec(self.base, *reg).ok()?, io.ec(self.base, reg + 1).ok()?))))
            .collect()
    }

    /// Board voltages we can name and scale (label, V).
    pub fn volts(&self) -> Vec<(&'static str, f64)> {
        self.volts_raw()
            .into_iter()
            .filter_map(|(src, v)| ec_volt_label(src, self.msi).map(|(label, k)| (label, v * k)))
            .filter(|(_, v)| *v > 0.05)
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
                    r.push_str(&format!("slot {slot}: nuvoton_id={:04X?} ite_id={:04X?} found={:?} problem={:?}\n", p.nuvoton_id, p.ite_id, p.found.map(|f| (f.1, f.3)), p.problem));
                    let known = p.found.is_some() || p.problem.is_some();
                    if let Some((Kind::NuvotonEc, _, _, base)) = p.found {
                        // monitor channels 0x100–0x13F, fan RPM 0x140–0x15F, monitor sources 0x1A0–0x1BF,
                        // customer ID 0x602, fan input config 0xA00–0xA0F
                        let regs = (0x100..0x160u16).chain(0x1A0..0x1C0).chain(0x602..0x604).chain(0xA00..0xA10);
                        let line: Vec<String> = regs.map(|g| format!("{g:03X}={}", io.ec(base, g).map(|v| format!("{v:02X}")).unwrap_or("--".into()))).collect();
                        r.push_str(&format!("ec @ {base:#X}: {}\n", line.join(" ")));
                    } else if let Some((kind, _, _, base)) = p.found {
                        let regs: Vec<u16> = match kind {
                            Kind::Nuvoton => (0x40..0x50u16).chain(0x4C0..0x4D0).chain([0x804F]).collect(),
                            Kind::Ite => (0x00..0x20u16).chain(0x4C..0x50).chain(0x58..0x5C).chain(0x80..0x84).chain(0x93..0x95).collect(),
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
        Ok(s) => r.push_str(&format!("chip {} fans {:?} temps {:?}\nvolts {:?}\nraw volts {:?}\n", s.chip, s.fans(), s.temps(), s.volts(), s.volts_raw())),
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
        // other boards: only the rails inside the chip get a name
        assert_eq!(ec_volt_label("VIN0", false), None);
        assert_eq!(ec_volt_label("VCC", false), Some(("+3.3V", 1.0)));
        assert_eq!(fan_label("SYS_FAN2"), "机箱风扇 2（SYS_FAN2）");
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
}
