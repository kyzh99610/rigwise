//! Fan speeds from the motherboard's Super I/O chip (Nuvoton NCT67xx, ITE IT86xx/IT87xx) through
//! PawnIO's LpcIO module. **Read-only.** The only writes are the standard parts of the read protocol:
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

pub struct SuperIo {
    m: Arc<Module>,
    kind: Kind,
    pub chip: String,
    base: u16,
    fans: Vec<(&'static str, u16)>,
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
                return Ok(SuperIo { m: m.clone(), kind, chip: name.into(), base, fans });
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
                            Kind::Nuvoton => (0x40..0x50u16).chain(0x4C0..0x4D0).chain([0x804F]).collect(),
                            Kind::Ite => (0x00..0x20u16).chain(0x4C..0x50).chain(0x58..0x5C).chain(0x80..0x84).chain(0x93..0x95).collect(),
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
        Ok(s) => r.push_str(&format!("chip {} fans {:?}\n", s.chip, s.fans())),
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
}
