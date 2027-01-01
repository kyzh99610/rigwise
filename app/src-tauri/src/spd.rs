//! Memory module SPD (the small EEPROM on every memory stick) over the motherboard's SMBus, through
//! PawnIO, plus DIMM temperature sensors. Read-only: the only bus writes are the page selects that are
//! part of the JEDEC read protocol (DDR4 EE1004: a write to 0x36 / 0x37; DDR5 SPD5118: hub register
//! MR11), and the page is always put back.
//!
//! Decoding follows JEDEC 21-C (DDR4 SPD, Annex L) and JESD400-5 (DDR5 SPD), Intel XMP 2.0 / 3.0 and
//! AMD EXPO. Times in the SPD are in picoseconds; clock counts are worked out with JEDEC's rounding
//! rule (a small guard band, then round up).

use serde::Serialize;
use std::sync::{Arc, Mutex};

use crate::msr::{Vendor, ident};
use crate::ring0::{self, BusLock, Mod, Module};

const I2C_READ: u64 = 1;
const I2C_WRITE: u64 = 0;
const P_BYTE: u64 = 1;
const P_BYTE_DATA: u64 = 2;
const P_WORD_DATA: u64 = 3;
const P_I2C_BLOCK: u64 = 8;
/// STATUS_NO_SUCH_DEVICE (the address did not acknowledge) as DeviceIoControl reports it
const NACK: u32 = 433;

// ------------------------------------------------------------------ SMBus

pub struct Smbus {
    m: Arc<Module>,
    pub controller: String,
    /// Intel "SPD write disable": writes to 0x50–0x57 are blocked by the chipset
    pub spd_write_protect: bool,
    block_ok: Mutex<Option<bool>>,
}

/// Errors of one transfer that the next try may not meet: STATUS_RETRY (bus collision, arbitration
/// lost), STATUS_DEVICE_BUSY, and what PawnIO's PIIX4 module gives for a collision
/// (STATUS_IO_DEVICE_ERROR) and a timeout (STATUS_IO_TIMEOUT; Win32 has two codes for it). A missing
/// device is none of them (`NACK`), so probing empty addresses costs no more time.
fn transient(code: u32) -> bool {
    matches!(code, 1237 | 170 | 1117 | 121 | 1460)
}

impl Smbus {
    pub fn open() -> Result<Smbus, String> {
        let (vendor, _, _) = ident();
        let kind = match vendor {
            Vendor::Intel => Mod::SmbusI801,
            Vendor::Amd => Mod::SmbusPiix4,
            Vendor::Other => return Err(tr!("不认识这块主板的 SMBus 控制器")),
        };
        let m = ring0::module(kind)?;
        let id = m.call("ioctl_identity", &[], 3).map_err(|c| tr!("SMBus 控制器识别失败：{e}", e = ring0::err_text(c)))?;
        let pci = id.get(2).copied().unwrap_or(0);
        let controller = format!("{} · PCI {:04X}:{:04X}", if kind == Mod::SmbusI801 { "Intel i801" } else { "AMD PIIX4/FCH" }, pci & 0xFFFF, pci >> 16 & 0xFFFF);
        let spd_write_protect = kind == Mod::SmbusI801 && m.call1("ioctl_write_protection", &[]).map(|v| v != 0).unwrap_or(true);
        Ok(Smbus { m, controller, spd_write_protect, block_ok: Mutex::new(None) })
    }

    fn xfer(&self, input: &[u64], out: usize) -> Result<Vec<u64>, u32> {
        let mut r = self.m.call("ioctl_smbus_xfer", input, out);
        for _ in 0..3 {
            if r.as_ref().err().is_some_and(|c| transient(*c)) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                r = self.m.call("ioctl_smbus_xfer", input, out);
            }
        }
        r
    }

    /// `read_range`, tried a second time: a DDR5 stick takes over 1000 transfers on a controller
    /// without block reads, and one that failed three times over must not cost the whole stick.
    fn read_page(&self, addr: u8, off: u8, len: usize) -> Result<Vec<u8>, u32> {
        self.read_range(addr, off, len).or_else(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.read_range(addr, off, len)
        })
    }

    pub fn read_byte(&self, addr: u8, off: u8) -> Result<u8, u32> {
        self.xfer(&[addr as u64, I2C_READ, off as u64, P_BYTE_DATA], 1).map(|v| v[0] as u8)
    }

    pub fn read_word(&self, addr: u8, off: u8) -> Result<u16, u32> {
        self.xfer(&[addr as u64, I2C_READ, off as u64, P_WORD_DATA], 1).map(|v| v[0] as u16)
    }

    /// "Receive byte": just an address probe (used to see which EE1004 page is selected).
    fn receive(&self, addr: u8) -> Result<u8, u32> {
        self.xfer(&[addr as u64, I2C_READ, 0, P_BYTE], 1).map(|v| v[0] as u8)
    }

    fn read_block(&self, addr: u8, off: u8, len: u8) -> Result<Vec<u8>, u32> {
        let v = self.xfer(&[addr as u64, I2C_READ, off as u64, P_I2C_BLOCK, len as u64], 5)?;
        let n = (v[0] as usize).min(32);
        let bytes: Vec<u8> = v.iter().flat_map(|c| c.to_le_bytes()).collect();
        if n != len as usize {
            return Err(1117);
        }
        Ok(bytes[8..8 + n].to_vec())
    }

    /// `len` bytes from `addr` starting at `off` (32-byte block reads when the controller does them right).
    pub fn read_range(&self, addr: u8, off: u8, len: usize) -> Result<Vec<u8>, u32> {
        let mut out = Vec::with_capacity(len);
        let mut o = off as usize;
        while out.len() < len {
            let want = (len - out.len()).min(32);
            let mode = *self.block_ok.lock().unwrap_or_else(|e| e.into_inner());
            if mode != Some(false) {
                match self.read_block(addr, o as u8, want as u8) {
                    Ok(b) => {
                        // the first time, check a block read against single-byte reads
                        let ok = mode == Some(true) || (0..want.min(4)).all(|i| self.read_byte(addr, (o + i) as u8).ok() == Some(b[i]));
                        if mode.is_none() {
                            *self.block_ok.lock().unwrap_or_else(|e| e.into_inner()) = Some(ok);
                        }
                        if ok {
                            out.extend_from_slice(&b);
                            o += want;
                            continue;
                        }
                    }
                    Err(_) if mode.is_none() => *self.block_ok.lock().unwrap_or_else(|e| e.into_inner()) = Some(false),
                    Err(_) => {} // this chunk byte by byte
                }
            }
            for _ in 0..want {
                out.push(self.read_byte(addr, o as u8)?);
                o += 1;
            }
        }
        Ok(out)
    }

    /// DDR4 EE1004 page select (broadcast to every DDR4 module on the bus).
    fn ee1004_page(&self, page: u8) -> Result<(), u32> {
        let addr = if page == 0 { 0x36 } else { 0x37 };
        let r = self.xfer(&[addr, I2C_WRITE, 0, P_BYTE, 0], 0).map(|_| ());
        // some modules switch but don't acknowledge: check
        if r.is_err() && self.ee1004_current() == Some(page) {
            return Ok(());
        }
        r
    }

    fn ee1004_current(&self) -> Option<u8> {
        match self.receive(0x36) {
            Ok(_) => Some(0),
            Err(NACK) => Some(1), // no acknowledge = page 1
            Err(_) => None,
        }
    }

    /// DDR5 SPD5118 hub: select one of the 8 NVM pages (MR11). Nothing else is ever written.
    fn spd5118_page(&self, addr: u8, page: u8) -> Result<(), u32> {
        if page > 7 || !(0x50..=0x57).contains(&addr) {
            return Err(87);
        }
        self.xfer(&[addr as u64, I2C_WRITE, 0x0B, P_BYTE_DATA, page as u64], 0).map(|_| ())
    }

    /// DDR5 PMIC (JESD301, at 0x48–0x4F): set the ADC control register R30 (enable, channel, update
    /// rate). The only PMIC register ever written, and always put back: the voltage settings
    /// (R21–R2B) are never touched, which matters because overclocking modules leave their PMIC in
    /// programmable mode, where a write there changes the voltage at once.
    fn pmic_adc_control(&self, addr: u8, value: u8) -> Result<(), u32> {
        if !(0x48..=0x4F).contains(&addr) {
            return Err(87);
        }
        self.xfer(&[addr as u64, I2C_WRITE, PMIC_ADC_CONTROL as u64, P_BYTE_DATA, value as u64], 0).map(|_| ())
    }
}

/// The PMIC's ADC control register (R30) and its reading (R31).
const PMIC_ADC_CONTROL: u8 = 0x30;
const PMIC_ADC_READ: u8 = 0x31;

/// What a DDR5 module's PMIC (JESD301 PMIC5100, at 0x48 + the hub's ID) measures with its ADC, in
/// volts: VDD (channel 0), VDDQ (2) and VPP (3), 15 mV a step; HWiNFO names them SWA / SWB / SWC.
/// The voltage setting registers (R21 / R25 / R27) are not used: their 5 mV steps from 0.8 V reach
/// only 1.435 V, and how overclocking PMICs encode more is not public. Checked on the 9800X3D's two
/// Corsair CMP64GX5M2B6000Z30 (Richtek PMIC, JEP106 8A 8C in R3C/R3D and in SPD bytes 198–199;
/// 2026-12-21, elevated) against HWiNFO 8.60 at the same time: VDD 1.395 (R21 = 0xF0 = 1.400 V,
/// EXPO 1.40 V), VDDQ 1.410, VPP 1.800 V in both, as were channel 5 (5 V input, 70 mV a step) 5.110
/// and channels 8 / 9 (the 1.8 V / 1.0 V LDOs) 1.800 / 0.975–1.005. After a channel switch R31 showed
/// the old channel for up to 1.4 ms (R30's update rate 1 ms), so the wait is twice the update rate.
/// Another program on that PC (ASUS's, iCUE wasn't installed) switched the channel between reads too.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct PmicVolts {
    /// the PMIC's maker (JEP106 from R3C / R3D)
    pub maker: String,
    pub vdd: Option<f64>,
    pub vddq: Option<f64>,
    pub vpp: Option<f64>,
    /// what it gives the memory chips on its three rails together, in watts (`pmic_watts`)
    pub watts: Option<f64>,
}

/// A DDR5 module's power from its PMIC's meters. R0C / R0E / R0F hold the average current of the rails
/// SWA / SWB / SWC (VDD / VDDQ / VPP) in steps of 0.125 A, or their power in steps of 125 mW, whichever R1B
/// bit 6 says; with power chosen, R1A bit 1 makes R0C the sum of all three. RigWise only reads what is chosen
/// (Richtek RTQ5132, fitipower FP9968 and GigaDevice GD30MP1020 data sheets, which agree, read 2027-01-01).
/// Each rail is good to 3 steps, 4 below 0.5 A. 0 is "undefined" there, in practice less than a step. None
/// when a meter is at its end (63 steps), outside its range, or all three are at 0.
fn pmic_watts(r1a: u8, r1b: u8, meters: [u8; 3], volts: [Option<f64>; 3]) -> Option<f64> {
    const STEP: f64 = 0.125;
    if r1b & 0x40 != 0 && r1a & 2 != 0 {
        return (1..255).contains(&meters[0]).then(|| meters[0] as f64 * STEP);
    }
    if meters.iter().any(|m| *m >= 0x3F) || meters == [0; 3] {
        return None;
    }
    let mut sum = 0.0;
    for (m, v) in meters.iter().zip(volts) {
        sum += *m as f64 * STEP * if r1b & 0x40 != 0 || *m == 0 { 1.0 } else { v? };
    }
    Some(sum)
}

impl Smbus {
    /// The PMIC of the DDR5 module whose hub answers at `hub` (0x50–0x57); the caller holds the
    /// SMBus lock. R30 is put back to what it was, whatever happens in between.
    pub fn pmic_volts(&self, hub: u8) -> Option<PmicVolts> {
        if !(0x50..=0x57).contains(&hub) {
            return None;
        }
        let a = hub - 8;
        let (bank, code) = (self.read_byte(a, 0x3C).ok()?, self.read_byte(a, 0x3D).ok()?);
        if bank == code && (bank == 0 || bank == 0xFF) {
            return None;
        }
        let orig = self.read_byte(a, PMIC_ADC_CONTROL).ok()?;
        let wait = std::time::Duration::from_millis(2 << (orig & 3));
        let read = |ch: u8, lo: f64, hi: f64| -> Option<f64> {
            self.pmic_adc_control(a, 0x80 | ch << 3 | (orig & 3)).ok()?;
            std::thread::sleep(wait);
            let v = self.read_byte(a, PMIC_ADC_READ).ok()? as f64 * 0.015;
            (lo..=hi).contains(&v).then(|| (v * 1000.0).round() / 1000.0)
        };
        let (vdd, vddq, vpp) = (read(0, 0.8, 2.6), read(2, 0.8, 2.6), read(3, 1.5, 3.0));
        let _ = self.pmic_adc_control(a, orig);
        let reg = |r: u8| self.read_byte(a, r).ok();
        let meters = || Some((reg(0x1A)?, reg(0x1B)?, [reg(0x0C)?, reg(0x0E)?, reg(0x0F)?]));
        let watts = meters().and_then(|(r1a, r1b, m)| pmic_watts(r1a, r1b, m, [vdd, vddq, vpp]));
        Some(PmicVolts { maker: jedec_maker(bank, code), vdd, vddq, vpp, watts })
    }
}

/// Every DDR5 module's PMIC readings. False when another program holds the bus (nothing read).
fn fill_pmic(mods: &mut [Spd]) -> bool {
    if !mods.iter().any(|m| m.kind == "DDR5") {
        return true;
    }
    let Ok(bus) = Smbus::open() else { return true };
    let Some(_l) = BusLock::take(ring0::LOCK_SMBUS, 1000) else { return false };
    for m in mods.iter_mut().filter(|m| m.kind == "DDR5") {
        m.pmic = bus.pmic_volts(m.addr);
    }
    true
}

// ------------------------------------------------------------------ raw read

#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub addr: u8,
    /// "DDR4" / "DDR5" / "DDR3"; empty when the key byte (`ty`) is a type we don't read
    pub kind: String,
    /// SPD byte 2 (DRAM type) as read; 0 for DDR5
    pub ty: u8,
    pub bytes: Vec<u8>,
    pub note: Note,
}

/// Why a module's SPD was not read completely. Raw reads are cached, so this stays a code and
/// becomes text when the SPD is decoded (in the language shown at that time).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Note {
    #[default]
    None,
    /// the shared SMBus lock was held by another program
    Busy,
    /// DDR4: page 1 (manufacturer data, XMP) could not be read
    FirstPageOnly,
    /// DDR5: the hub register MR11 could not be read
    NoHub,
    /// DDR5: the hub is in 2-byte addressing mode
    TwoByteMode,
    /// DDR5: SPD write protection, only page 0 readable
    WriteProtected,
    /// DDR5: the hub sits on another page (1-based) and may not be switched
    StuckOnPage(u8),
    /// transfers kept failing: some of the SPD is missing, another try may get it
    ReadFailed,
}

impl Note {
    pub fn text(self) -> String {
        match self {
            Note::None => String::new(),
            Note::Busy => tr!("SMBus 正被其他程序占用（比如 RGB 灯光软件），稍后再试"),
            Note::FirstPageOnly => tr!("只读到第 1 页（256 字节），制造商信息和 XMP 读不到"),
            Note::ReadFailed => tr!("SPD 有一部分没读出来（内存总线上的读取出错），点“重新读取”再试"),
            Note::NoHub => tr!("读不到 SPD 集线器寄存器"),
            Note::TwoByteMode => tr!("SPD 处于双字节寻址模式，为安全起见没有读取"),
            Note::WriteProtected => tr!("主板开了 SPD 写保护，只能读到第 1 页（JEDEC 基本参数），XMP / EXPO 和制造商信息读不到"),
            Note::StuckOnPage(page) => tr!("SPD 当前停在第 {page} 页，主板写保护不允许切页，读不到基本参数", page),
        }
    }
}

fn crc16(d: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in d {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// How long the SMBus stays with us from one stick to the next when another program keeps coming for it
/// (`held` below); after that the others have their turn between two sticks.
const HOLD: std::time::Duration = std::time::Duration::from_secs(2);

/// Read every module's SPD (DDR4 / DDR5 / DDR3), except the sticks that `have` holds complete. `held`: the
/// bus lock, when the caller had to wait for it (`sensors::Part`).
fn read_raw(bus: &Smbus, have: &[Raw], held: &mut Option<BusLock>) -> Result<Vec<Raw>, String> {
    // The shared SMBus mutex is held for one short step at a time (find the sticks, then one stick
    // each), so RGB tools and the memory-temperature sampler are never blocked for seconds: byte-wise
    // reads on AMD's PIIX4 take 1–4 s per stick. EE1004 pages are put back before every release.
    // With `held` the steps' own locks change nothing (a mutex counts for the thread that has it).
    let since = std::time::Instant::now();
    let mut present = vec![];
    let mut ddr5 = vec![];
    let mut types = vec![];
    {
        let _lock = BusLock::take(ring0::LOCK_SMBUS, 3000).ok_or_else(|| Note::Busy.text())?;
        for a in 0x50u8..=0x57 {
            if let Ok(b0) = bus.read_byte(a, 0) {
                present.push(a);
                // DDR5 hubs identify themselves in MR0/MR1 (0x51 0x18)
                if b0 == 0x51 && bus.read_byte(a, 1).ok() == Some(0x18) {
                    ddr5.push(a);
                } else {
                    types.push((a, bus.read_byte(a, 2).unwrap_or(0)));
                }
            }
        }
        // DDR4 EE1004 left on page 1 by another program: bytes 256–258 are reserved and read 0, so
        // the sticks looked like "unknown type 0x00" and lost their temperature sensor too (AERO 15,
        // 2026-12-17: every SPD byte 0–2 read 0 with the page-address probe at 0x36 unanswered,
        // while the same sticks had read as DDR4 on page 0 earlier that day). Select page 0, the
        // power-on page that the BIOS and other tools expect, and look again; the DDR4 read below then
        // leaves it there. Before `hidden_hub`, which would otherwise read these sticks' MR11.
        if ddr5.is_empty() && types.iter().any(|(_, t)| *t == 0) && bus.ee1004_current() == Some(1) && bus.ee1004_page(0).is_ok() {
            for (a, t) in types.iter_mut() {
                if *t == 0 {
                    *t = bus.read_byte(*a, 2).unwrap_or(0);
                }
            }
        }
        // a hub that hides its registers on another page (see `hidden_hub`), unless the bus holds
        // DDR3/DDR4 SPDs (one board never mixes memory types)
        if !types.iter().any(|(_, t)| matches!(t, 0x0B | 0x0C | 0x0E | 0x10)) {
            types.retain(|(a, t)| {
                let hub = *t == 0 && hidden_hub(bus, *a);
                if hub {
                    ddr5.push(*a);
                }
                !hub
            });
            ddr5.sort();
        }
        let before = types.clone();
        drop_strangers(&mut types, !ddr5.is_empty());
        for (a, t) in before.iter().filter(|x| !types.contains(x)) {
            crate::util::log(&tr!("SPD：地址 {a} 在内存总线上有回应，但不是 DDR5 的 SPD 芯片（类型字节 {t}），不是内存条", a = format!("0x{a:02X}"), t = format!("0x{t:02X}")));
        }
    }
    if present.is_empty() {
        return Err(tr!("SMBus 上没有找到内存条的 SPD 芯片（有的笔记本和品牌机把 SPD 藏在了别的总线上）"));
    }
    let busy = |addr: u8, kind: &str| Raw { addr, kind: kind.into(), note: Note::Busy, ..Default::default() };
    let mut out = vec![];
    for a in &ddr5 {
        if let Some(r) = complete(have, *a, "DDR5") {
            out.push(r);
            continue;
        }
        if since.elapsed() > HOLD {
            *held = None;
        }
        match BusLock::take(ring0::LOCK_SMBUS, 3000) {
            Some(_lock) => out.push(read_ddr5(bus, *a)), // restores MR11 itself
            None => out.push(busy(*a, "DDR5")),
        }
    }
    for (a, t) in types {
        if let Some(r) = complete(have, a, if t == 0x0B { "DDR3" } else { "DDR4" }) {
            out.push(r);
            continue;
        }
        if since.elapsed() > HOLD {
            *held = None;
        }
        match t {
            // DDR4, DDR4E, LPDDR4X modules use EE1004
            0x0C | 0x0E | 0x10 => {
                let Some(_lock) = BusLock::take(ring0::LOCK_SMBUS, 3000) else {
                    out.push(busy(a, "DDR4"));
                    continue;
                };
                let start_page = bus.ee1004_current();
                let paged = bus.ee1004_page(0).is_ok();
                let mut b = bus.read_page(a, 0, 256).unwrap_or_default();
                let mut failed = b.is_empty();
                if !failed && paged && bus.ee1004_page(1).is_ok() {
                    match bus.read_page(a, 0, 256) {
                        Ok(p1) => b.extend_from_slice(&p1),
                        Err(_) => failed = true,
                    }
                }
                // always leave page 0 selected (BIOS and other tools expect it), or whatever was there before
                if paged {
                    let _ = bus.ee1004_page(if start_page == Some(1) { 1 } else { 0 });
                }
                let note = if failed { Note::ReadFailed } else if b.len() < 512 { Note::FirstPageOnly } else { Note::None };
                out.push(Raw { addr: a, kind: "DDR4".into(), ty: t, bytes: b, note });
            }
            0x0B => {
                let Some(_lock) = BusLock::take(ring0::LOCK_SMBUS, 3000) else {
                    out.push(busy(a, "DDR3"));
                    continue;
                };
                let r = bus.read_page(a, 0, 256);
                let note = if r.is_err() { Note::ReadFailed } else { Note::None };
                out.push(Raw { addr: a, kind: "DDR3".into(), ty: t, bytes: r.unwrap_or_default(), note });
            }
            _ => out.push(Raw { addr: a, ty: t, ..Default::default() }),
        }
    }
    out.sort_by_key(|r| r.addr);
    Ok(out)
}

/// Drops the addresses whose type byte names no memory once the bus holds memory SPDs: one board
/// never mixes memory types, so such an address is another device on the SMBus. On the 9800X3D's
/// ASRock X670E Taichi Carrara (2026-12-21) the DDR5 hubs sit at 0x51 / 0x53 and something at 0x56
/// answers byte 2 with 0x13 and no 1024-byte read; the hardware page listed it as a module of
/// "unknown type 0x13" in slot D1, a slot an AM5 board doesn't have. With nothing recognised on the
/// bus the unknown address stays listed, so a new memory type still shows.
fn drop_strangers(types: &mut Vec<(u8, u8)>, ddr5_found: bool) {
    let known = |t: u8| matches!(t, 0x0B | 0x0C | 0x0E | 0x10);
    if ddr5_found || types.iter().any(|&(_, t)| known(t)) {
        types.retain(|&(_, t)| known(t));
    }
}

/// Some SPD5118 hubs answer register reads only while NVM page 0 is selected (the G.Skill
/// F5-5200J4040A48G sticks of the 9700X workstation, 2026-12-16): left on another page, every
/// register except MR11 reads 0, so MR0/MR1 don't identify the hub and its temperature reads 0 °C.
/// Another monitor had left one on page 5, where XMP 3.0 lives, and HWiNFO then showed 0.0 °C for
/// it too. Such a hub reads 0 at bytes 0–2 (no DDR3/DDR4 SPD has memory type 0) and its page (1–7)
/// in MR11: select page 0, the hub's power-on page, and check the hub ID there. The hub is left on
/// page 0, the only page on which its temperature can be read; anything else is put back.
fn hidden_hub(bus: &Smbus, a: u8) -> bool {
    if bus.spd_write_protect || bus.read_byte(a, 0).ok() != Some(0) || bus.read_byte(a, 1).ok() != Some(0) {
        return false;
    }
    let Ok(page) = bus.read_byte(a, 0x0B) else { return false };
    if !(1..=7).contains(&page) || bus.spd5118_page(a, 0).is_err() {
        return false;
    }
    if bus.read_byte(a, 0).ok() == Some(0x51) && bus.read_byte(a, 1).ok() == Some(0x18) {
        return true;
    }
    let _ = bus.spd5118_page(a, page);
    false
}

fn read_ddr5(bus: &Smbus, a: u8) -> Raw {
    let mut r = Raw { addr: a, kind: "DDR5".into(), ..Default::default() };
    let Ok(mr11) = bus.read_byte(a, 0x0B) else {
        // the hub answered with its ID a moment ago
        r.note = Note::NoHub;
        return r;
    };
    if mr11 & 0x08 != 0 {
        r.note = Note::TwoByteMode;
        return r;
    }
    let cur = mr11 & 7;
    let can_switch = !bus.spd_write_protect;
    let mut bytes = vec![0u8; 1024];
    let mut got = [false; 8];
    // the page the hub is on right now: once the loop has switched away from `cur`, reading `cur`
    // needs a switch back too (it used to read the previous page into it whenever another tool had
    // left the hub on a page other than 0)
    let mut at = cur;
    for page in 0..8u8 {
        if page != at {
            // a failed switch may have gone through all the same: say so with a page that doesn't exist
            if !can_switch {
                continue;
            }
            if bus.spd5118_page(a, page).is_err() {
                at = 0xFF;
                continue;
            }
            at = page;
        }
        if let Ok(b) = bus.read_page(a, 0x80, 128) {
            bytes[page as usize * 128..page as usize * 128 + 128].copy_from_slice(&b);
            got[page as usize] = true;
        }
    }
    if can_switch && bus.read_byte(a, 0x0B).ok() != Some(mr11) {
        let _ = bus.spd5118_page(a, cur);
    }
    (r.bytes, r.note) = ddr5_pages(bytes, got, can_switch, cur);
    r
}

/// The bytes worth decoding, and why some are missing, from which of the hub's 8 pages were read.
/// The decoder looks at how many bytes there are: 1024 = all, 640 = without the XMP / EXPO pages (the
/// last three), 128 = the JEDEC base parameters. The pages in between hold the module's
/// organisation, maker and serial number (1, 3, 4), which only count together.
fn ddr5_pages(mut bytes: Vec<u8>, got: [bool; 8], can_switch: bool, cur: u8) -> (Vec<u8>, Note) {
    if got.iter().all(|x| *x) {
        return (bytes, Note::None);
    }
    let note = match (can_switch, got[0]) {
        (true, _) => Note::ReadFailed,
        // nothing else could be tried: page 0 was the one selected and its read failed
        (false, false) if cur == 0 => Note::ReadFailed,
        (false, false) => Note::StuckOnPage(cur + 1),
        (false, true) => Note::WriteProtected,
    };
    bytes.truncate(if !got[0] { 0 } else if got[1..5].iter().all(|x| *x) { 640 } else { 128 });
    (bytes, note)
}

// ------------------------------------------------------------------ decoding

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// "JEDEC" / "XMP 1" / "EXPO 1"
    pub name: String,
    /// MT/s
    pub speed: u32,
    pub tck_ps: f64,
    pub voltage: Option<f64>,
    pub cl: u32,
    pub rcd: u32,
    pub rp: u32,
    pub ras: u32,
    pub rc: u32,
    pub rfc1: Option<u32>,
    pub rfc1_ns: Option<f64>,
    pub rfc2: Option<u32>,
    pub rfc4: Option<u32>,
    pub rrd_s: Option<u32>,
    pub rrd_l: Option<u32>,
    pub faw: Option<u32>,
    pub wr: Option<u32>,
    pub wtr_s: Option<u32>,
    pub wtr_l: Option<u32>,
    pub ccd_l: Option<u32>,
    pub cl_supported: Vec<u32>,
}

impl Profile {
    pub fn short(&self) -> String {
        format!("{}-{}-{}-{}", self.cl, self.rcd, self.rp, self.ras)
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Spd {
    pub addr: u8,
    /// "A1" / "A2" / "B1" / "B2" … (usual wiring: 0x50 = A1, 0x51 = A2, 0x52 = B1, 0x53 = B2);
    /// hw::ring0_info replaces it with the SMBIOS slot name when the serial numbers match
    pub slot: String,
    pub kind: String,
    pub module_type: String,
    pub size_mb: u64,
    pub ranks: u32,
    pub die: String,
    pub maker: String,
    pub part: String,
    pub serial: String,
    pub date: String,
    pub dram_maker: String,
    /// the SPD's DRAM stepping byte as hex ("4D"), empty when unset (0x00 / 0xFF)
    pub dram_stepping: String,
    /// that byte read as the die revision letter ("M" for 0x4D), only when it is one (A–Z):
    /// what HWiNFO shows as "M-Die (4.D)". The module maker writes it, optionally, and now and then wrongly
    pub die_rev: String,
    /// best guess at the memory chip family, only when it is well known; always worded as a guess
    pub chip_guess: String,
    pub jedec: Option<Profile>,
    pub profiles: Vec<Profile>,
    pub thermal_sensor: bool,
    /// DDR5: what the module's PMIC measures (`Smbus::pmic_volts`), read with `modules`
    pub pmic: Option<PmicVolts>,
    pub crc_ok: Option<bool>,
    pub note: String,
}

fn slot_name(addr: u8) -> String {
    let i = addr.wrapping_sub(0x50);
    format!("{}{}", (b'A' + i / 2) as char, i % 2 + 1)
}

/// JEDEC rounding: clock count needed for `t_ps` at `tck_ps`.
fn nck(t_ps: f64, tck_ps: f64, ddr5: bool) -> u32 {
    if tck_ps <= 0.0 || t_ps <= 0.0 {
        return 0;
    }
    if ddr5 {
        ((t_ps * 997.0 / tck_ps + 1000.0) / 1000.0).floor() as u32
    } else {
        ((t_ps * 1000.0 / tck_ps + 974.0) / 1000.0).floor() as u32
    }
}

/// 2000000 / tCK, snapped to the usual 33.3 MT/s grid (3600, 2666, 2133 …).
fn speed_of(tck_ps: f64) -> u32 {
    if tck_ps <= 0.0 {
        return 0;
    }
    let f = 2_000_000.0 / tck_ps;
    let step = 100.0 / 3.0;
    ((f / step).round() * step).floor() as u32
}

/// JEP106 manufacturer key: continuation count << 8 | code, parity bits dropped.
fn jep106(bank: u8, code: u8) -> u16 {
    ((bank & 0x7F) as u16) << 8 | (code & 0x7F) as u16
}

const JEP_SAMSUNG: u16 = 0x004E;
const JEP_HYNIX: u16 = 0x002D;
const JEP_MICRON: u16 = 0x002C;

/// JEP106 manufacturer (continuation count, code).
pub fn jedec_maker(bank: u8, code: u8) -> String {
    let name = match jep106(bank, code) {
        JEP_SAMSUNG => tk!("Samsung 三星"),
        JEP_HYNIX => tk!("SK hynix 海力士"),
        JEP_MICRON => tk!("Micron 美光"),
        // JEP106's own numbering: bank 1 is continuation count 0
        0x030B => tk!("Nanya 南亚"),
        0x0045 => "SanDisk",
        // SPD bytes 0x01 0x98 (KF556C36-32 on a B850M POWER, KF3200C20S4/16G on a 5980HX laptop)
        0x0118 => tk!("Kingston 金士顿"),
        0x013A => "PNY",
        0x014F => tk!("Transcend 创见"),
        0x021E => tk!("Corsair 海盗船"),
        // MLX5C680BGGP16G on a B650E-I (SPD bytes 0x83 0x94): SMBIOS and HWiNFO 8.54 both say Mushkin
        0x0314 => "Mushkin",
        0x0325 => "Kingmax",
        0x0502 => tk!("Patriot 博帝"),
        0x017A => tk!("Apacer 宇瞻"),
        0x0313 => tk!("GeIL 金邦"),
        0x044B => tk!("ADATA 威刚"),
        0x044D => tk!("G.Skill 芝奇"),
        0x046F => tk!("Team Group 十铨"),
        0x051B => tk!("Crucial 英睿达"),
        0x0632 => "Montage Technology",
        0x065E | 0x0A76 => tk!("Lexar 雷克沙"),
        0x0977 => tk!("Netac 朗科"),
        0x0871 => tk!("Asgard 阿斯加特"),
        0x0746 | 0x0813 => tk!("Gloway 光威"),
        0x0B12 => tk!("KingBank 金百达"),
        0x0A11 => tk!("CXMT 长鑫"),
        // DDR5 PMIC and SPD hub makers (names from OpenOCD's copy of JEP106)
        0x0A0C => tk!("Richtek 立锜"),
        0x0423 => tk!("Renesas 瑞萨"),
        0x0033 => tk!("IDT（瑞萨）"),
        0x0B2A => "Monolithic Power Systems",
        0x0B10 => tk!("Anpec 茂达"),
        0x0017 => "Texas Instruments",
        _ => "",
    };
    if name.is_empty() { tr!("厂商代码 {id}", id = format!("{:02X}{:02X}", bank & 0x7F, code & 0x7F)) } else { crate::i18n::t(name) }
}

fn bcd(b: u8) -> u32 {
    ((b >> 4) * 10 + (b & 0xF)) as u32
}

fn ascii(b: &[u8]) -> String {
    b.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { ' ' }).collect::<String>().trim().to_string()
}

pub fn decode(raw: &Raw) -> Spd {
    let kind = if raw.kind.is_empty() { tr!("未知类型 0x{t}", t = format!("{:02X}", raw.ty)) } else { raw.kind.clone() };
    let mut s = Spd { addr: raw.addr, slot: slot_name(raw.addr), kind, note: raw.note.text(), ..Default::default() };
    match raw.kind.as_str() {
        "DDR4" if raw.bytes.len() >= 128 => decode_ddr4(&raw.bytes, &mut s),
        "DDR5" if raw.bytes.len() >= 128 => decode_ddr5(&raw.bytes, &mut s),
        _ => {}
    }
    s
}

fn decode_ddr4(b: &[u8], s: &mut Spd) {
    let g = |i: usize| b.get(i).copied().unwrap_or(0) as f64;
    let fine = |i: usize| b.get(i).copied().unwrap_or(0) as i8 as f64;
    s.crc_ok = Some(crc16(&b[..126]) == u16::from_le_bytes([b[126], b[127]]));
    s.module_type = crate::i18n::t(match b[3] & 0xF {
        1 => tk!("RDIMM（服务器）"),
        2 => tk!("UDIMM（台式机）"),
        3 => tk!("SO-DIMM（笔记本）"),
        4 => "LRDIMM",
        _ => "",
    });
    let density_mb: u64 = match b[4] & 0xF {
        0 => 256,
        1 => 512,
        2 => 1024,
        3 => 2048,
        4 => 4096,
        5 => 8192,
        6 => 16384,
        7 => 32768,
        8 => 12288,
        9 => 24576,
        _ => 0,
    };
    let width = 4u64 << (b[12] & 7);
    let bus = 8u64 << (b[13] & 7);
    s.ranks = ((b[12] >> 3) & 7) as u32 + 1;
    let dies = if b[6] & 3 == 2 { ((b[6] >> 4) & 7) as u64 + 1 } else { 1 };
    s.size_mb = density_mb / 8 * bus / width.max(1) * s.ranks as u64 * dies;
    let gb = density_mb / 1024;
    s.die = if dies > 1 { tr!("{gb} Gb ×{width}（{dies} 层堆叠）", gb, width, dies) } else { format!("{gb} Gb ×{width}") };
    s.thermal_sensor = b[14] & 0x80 != 0;

    // JEDEC base profile
    let tck = 125.0 * g(18) + fine(125);
    let cl_list = cas_list(&b[20..24], 7, b[23] & 0x80 != 0);
    let mut j = Profile { name: "JEDEC".into(), speed: speed_of(tck), tck_ps: tck, voltage: Some(1.2), cl_supported: cl_list.clone(), ..Default::default() };
    let n = |t: f64| nck(t, tck, false);
    j.cl = pick_cl(n(125.0 * g(24) + fine(123)), &cl_list);
    j.rcd = n(125.0 * g(25) + fine(122));
    j.rp = n(125.0 * g(26) + fine(121));
    j.ras = n(125.0 * (((b[27] as u32 & 0xF) << 8 | b[28] as u32) as f64));
    j.rc = n(125.0 * (((b[27] as u32 >> 4) << 8 | b[29] as u32) as f64) + fine(120));
    let rfc1 = 125.0 * ((b[31] as u32) << 8 | b[30] as u32) as f64;
    j.rfc1 = Some(n(rfc1));
    j.rfc1_ns = Some(rfc1 / 1000.0);
    j.rfc2 = Some(n(125.0 * ((b[33] as u32) << 8 | b[32] as u32) as f64));
    j.rfc4 = Some(n(125.0 * ((b[35] as u32) << 8 | b[34] as u32) as f64));
    j.faw = Some(n(125.0 * (((b[36] as u32 & 0xF) << 8 | b[37] as u32) as f64)));
    j.rrd_s = Some(n(125.0 * g(38) + fine(119)));
    j.rrd_l = Some(n(125.0 * g(39) + fine(118)));
    j.ccd_l = Some(n(125.0 * g(40) + fine(117)));
    // SPD revision 1.0 has no tWR / tWTR (bytes 41–45 are 0; the AERO 15's Corsair SO-DIMMs): unknown, not 0
    let set = |v: u32| (v > 0).then_some(v);
    j.wr = set(n(125.0 * (((b[41] as u32 & 0xF) << 8 | b[42] as u32) as f64)));
    j.wtr_s = set(n(125.0 * (((b[43] as u32 & 0xF) << 8 | b[44] as u32) as f64)));
    j.wtr_l = set(n(125.0 * (((b[43] as u32 >> 4) << 8 | b[45] as u32) as f64)));
    if j.speed > 0 {
        s.jedec = Some(j);
    }

    if b.len() >= 512 {
        // block 1 (module-specific area) has its own CRC
        let ok1 = crc16(&b[128..254]) == u16::from_le_bytes([b[254], b[255]]);
        s.crc_ok = s.crc_ok.map(|ok0| ok0 && ok1);
        s.maker = jedec_maker(b[320], b[321]);
        if b[323] != 0 && b[323] != 0xFF {
            s.date = tr!("{year} 年第 {week} 周", year = format!("20{:02}", bcd(b[323])), week = bcd(b[324]));
        }
        s.serial = format!("{:02X}{:02X}{:02X}{:02X}", b[325], b[326], b[327], b[328]);
        s.part = ascii(&b[329..349]);
        if b[350] != 0 || b[351] != 0 {
            s.dram_maker = jedec_maker(b[350], b[351]);
        }
        if b[352] != 0 && b[352] != 0xFF {
            s.dram_stepping = format!("{:02X}", b[352]);
            s.die_rev = die_letter(b[352]).map(String::from).unwrap_or_default();
        }
        // XMP 2.0
        if b[384] == 0x0C && b[385] == 0x4A {
            for (i, base) in [(1, 393usize), (2, 440usize)] {
                if b[386] >> (i - 1) & 1 == 0 && b[base + 3] == 0 {
                    continue;
                }
                if let Some(p) = xmp2(b, base, i) {
                    s.profiles.push(p);
                }
            }
        }
        let dram = if b[350] != 0 || b[351] != 0 { jep106(b[350], b[351]) } else { 0 };
        s.chip_guess = chip_guess(false, dram, gb as f64, width as u32, &s.profiles, s.die_rev.chars().next());
    }
}

/// Supported CAS latencies from a bitmap (DDR4: 4 bytes from CL7, or from CL23 in the high range).
fn cas_list(bits: &[u8], first: u32, high: bool) -> Vec<u32> {
    let mut v = vec![];
    let base = if high { first + 16 } else { first };
    for (i, byte) in bits.iter().enumerate() {
        for bit in 0..8 {
            if i == 3 && bit >= 6 {
                continue; // DDR4 byte 23 bits 6–7 are flags
            }
            if byte >> bit & 1 == 1 {
                v.push(base + (i * 8 + bit) as u32);
            }
        }
    }
    v
}

fn pick_cl(min: u32, list: &[u32]) -> u32 {
    list.iter().copied().filter(|c| *c >= min).min().unwrap_or(min)
}

fn xmp2(b: &[u8], p: usize, idx: usize) -> Option<Profile> {
    let g = |i: usize| b[i] as f64;
    let fine = |i: usize| b[i] as i8 as f64;
    let f = p + 38; // fine corrections run backwards from here (tCK, tAA, tRCD, tRP, tRC, tRRD_S, tRRD_L, tCCD_L)
    let tck = 125.0 * g(p + 3) + fine(f);
    if !(250.0..=1500.0).contains(&tck) {
        return None;
    }
    let n = |t: f64| nck(t, tck, false);
    let vb = b[p];
    let cl_list = cas_list(&b[p + 4..p + 8], 7, b[p + 7] & 0x80 != 0);
    let rfc1 = 125.0 * ((b[p + 15] as u32) << 8 | b[p + 14] as u32) as f64;
    let pr = Profile {
        name: format!("XMP {idx}"),
        speed: speed_of(tck),
        tck_ps: tck,
        voltage: Some(((vb >> 7) as f64 * 100.0 + (vb & 0x7F) as f64).round() / 100.0).filter(|v| *v > 1.0 && *v < 2.0),
        cl: pick_cl(n(125.0 * g(p + 8) + fine(f - 1)), &cl_list),
        rcd: n(125.0 * g(p + 9) + fine(f - 2)),
        rp: n(125.0 * g(p + 10) + fine(f - 3)),
        ras: n(125.0 * (((b[p + 11] as u32 & 0xF) << 8 | b[p + 12] as u32) as f64)),
        rc: n(125.0 * (((b[p + 11] as u32 >> 4) << 8 | b[p + 13] as u32) as f64) + fine(f - 4)),
        rfc1: Some(n(rfc1)),
        rfc1_ns: Some(rfc1 / 1000.0),
        rfc2: Some(n(125.0 * ((b[p + 17] as u32) << 8 | b[p + 16] as u32) as f64)),
        rfc4: Some(n(125.0 * ((b[p + 19] as u32) << 8 | b[p + 18] as u32) as f64)),
        faw: Some(n(125.0 * (((b[p + 20] as u32 & 0xF) << 8 | b[p + 21] as u32) as f64))),
        rrd_s: Some(n(125.0 * g(p + 22) + fine(f - 5))),
        rrd_l: Some(n(125.0 * g(p + 23) + fine(f - 6))),
        cl_supported: cl_list,
        ..Default::default()
    };
    (pr.cl > 0 && pr.cl < 60 && pr.rcd > 0 && pr.rcd < 80).then_some(pr)
}

fn le16(b: &[u8], i: usize) -> f64 {
    u16::from_le_bytes([b[i], b[i + 1]]) as f64
}

/// DDR5 supported CAS latencies: 5 bytes, bit n = CL 20 + 2n.
fn cas_list5(bits: &[u8]) -> Vec<u32> {
    (0..40u32).filter(|i| bits[*i as usize / 8] >> (i % 8) & 1 == 1).map(|i| 20 + 2 * i).collect()
}

fn ddr5_profile(name: String, b: &[u8], tck_at: usize, t: [usize; 9], cas_at: Option<usize>, voltage: Option<f64>) -> Option<Profile> {
    let tck = le16(b, tck_at);
    if !(150.0..=700.0).contains(&tck) {
        return None;
    }
    let n = |x: f64| nck(x, tck, true);
    let cl_list = cas_at.map(|c| cas_list5(&b[c..c + 5])).unwrap_or_default();
    let mut cl = n(le16(b, t[0]));
    cl += cl % 2;
    let rfc1_ns = le16(b, t[6]);
    let p = Profile {
        name,
        speed: ((2_000_000.0 / tck / 100.0).round() * 100.0) as u32,
        tck_ps: tck,
        voltage,
        cl,
        rcd: n(le16(b, t[1])),
        rp: n(le16(b, t[2])),
        ras: n(le16(b, t[3])),
        rc: n(le16(b, t[4])),
        wr: Some(n(le16(b, t[5]))),
        rfc1: Some(n(rfc1_ns * 1000.0)),
        rfc1_ns: Some(rfc1_ns),
        rfc2: Some(n(le16(b, t[7]) * 1000.0)),
        rfc4: None,
        cl_supported: cl_list,
        ..Default::default()
    };
    let sane = p.cl >= 20 && p.cl <= 80 && p.rcd >= 10 && p.rcd <= 120 && p.ras >= 20 && p.ras <= 200 && rfc1_ns >= 100.0 && rfc1_ns <= 800.0;
    sane.then_some(p)
}

/// XMP 3.0 / EXPO voltage byte: bits 6:5 whole volts, bits 4:0 × 0.05 V.
fn v5(b: u8) -> f64 {
    (((b >> 5) & 3) as f64 * 100.0 + (b & 0x1F) as f64 * 5.0).round() / 100.0
}

/// The profile's VDD: the first bytes hold VPP / VDD / VDDQ in an order that differs between
/// specs, so take the value that is plausible for VDD/VDDQ (VPP is 1.8 V) and only if they agree.
fn profile_vdd(b: &[u8]) -> Option<f64> {
    let v: Vec<f64> = b.iter().map(|x| v5(*x)).filter(|v| (1.0..=1.65).contains(v)).collect();
    (!v.is_empty() && v.iter().all(|x| (x - v[0]).abs() < 0.001)).then(|| v[0])
}

fn decode_ddr5(b: &[u8], s: &mut Spd) {
    s.module_type = crate::i18n::t(match b[3] & 0xF {
        1 => tk!("RDIMM（服务器）"),
        2 => tk!("UDIMM（台式机）"),
        3 => tk!("SO-DIMM（笔记本）"),
        4 => "LRDIMM",
        0xB => "CAMM2",
        _ => "",
    });
    let density_gb = |x: u8| -> f64 {
        match x & 0x1F {
            1 => 4.0,
            2 => 8.0,
            3 => 12.0,
            4 => 16.0,
            5 => 24.0,
            6 => 32.0,
            7 => 48.0,
            8 => 64.0,
            _ => 0.0,
        }
    };
    let dens = density_gb(b[4]);
    let dies = match b[4] >> 5 {
        0 => 1.0,
        2 => 2.0,
        3 => 4.0,
        4 => 8.0,
        5 => 16.0,
        _ => 1.0,
    };
    let width = 4u32 << ((b[6] >> 5) & 3);
    let mut dram = 0;
    if b.len() >= 512 {
        let ranks = ((b[234] >> 3) & 7) as u32 + 1;
        let sub = if (b[235] >> 5) & 3 == 1 { 2.0 } else { 1.0 };
        let bus = (8u32 << (b[235] & 3)) as f64;
        s.ranks = ranks;
        s.size_mb = (dens * 1024.0 / 8.0 * dies * sub * bus / width as f64 * ranks as f64) as u64;
        // A mismatch can be the module's own data: both Team Group UD5-7200 (SK hynix 24 Gb, made
        // 2023 week 40) on the 9950X / X870E APEX store CRC 0xF209, which fits bytes 0–509 with byte 127
        // at 0x00, and byte 127 reads 0xFF there in RigWise and in CPU-Z 2.17's SPD dump alike
        // (2026-12-19; every timing still matched HWiNFO). Not a misread, so the warning stays.
        // Seen again on one of two Mushkin MLX5C680BGGP16G on a ROG STRIX B650E-I (2026-12-21): byte 127
        // is 0xFF on that stick and 0x00 on the other, the only byte of 1024 that differs.
        s.crc_ok = Some(crc16(&b[..510]) == u16::from_le_bytes([b[510], b[511]]));
        s.maker = jedec_maker(b[512], b[513]);
        if b[515] != 0 && b[515] != 0xFF {
            s.date = tr!("{year} 年第 {week} 周", year = format!("20{:02}", bcd(b[515])), week = bcd(b[516]));
        }
        s.serial = format!("{:02X}{:02X}{:02X}{:02X}", b[517], b[518], b[519], b[520]);
        s.part = ascii(&b[521..551]);
        if b[552] != 0 || b[553] != 0 {
            s.dram_maker = jedec_maker(b[552], b[553]);
            dram = jep106(b[552], b[553]);
        }
        if b[554] != 0 && b[554] != 0xFF {
            s.dram_stepping = format!("{:02X}", b[554]);
            s.die_rev = die_letter(b[554]).map(String::from).unwrap_or_default();
        }
    }
    s.die = format!("{} Gb ×{}", dens, width);
    s.thermal_sensor = true;
    // JEDEC base: tCK 20, CAS bitmap 24, tAA 30, tRCD 32, tRP 34, tRAS 36, tRC 38, tWR 40, tRFC1 42 (ns), tRFC2 44, tRFCsb 46
    s.jedec = ddr5_profile("JEDEC".into(), b, 20, [30, 32, 34, 36, 38, 40, 42, 44, 46], Some(24), Some(1.1));
    if b.len() >= 1024 {
        // XMP 3.0: header at 640, profiles every 64 bytes from 704
        if b[640] == 0x0C && b[641] == 0x4A {
            for i in 0..3usize {
                let p = 704 + i * 64;
                if let Some(pr) = ddr5_profile(format!("XMP {}", i + 1), b, p + 5, [p + 13, p + 15, p + 17, p + 19, p + 21, p + 23, p + 25, p + 27, p + 29], Some(p + 7), profile_vdd(&b[p..p + 3])) {
                    s.profiles.push(pr);
                }
            }
        }
        // AMD EXPO: header 'EXPO' at 832, first profile right after the 10-byte header
        if &b[832..836] == b"EXPO" {
            for i in 0..2usize {
                let p = 842 + i * 40;
                if p + 24 > b.len() {
                    break;
                }
                match ddr5_profile(format!("EXPO {}", i + 1), b, p + 4, [p + 6, p + 8, p + 10, p + 12, p + 14, p + 16, p + 18, p + 20, p + 22], None, profile_vdd(&b[p..p + 3])) {
                    Some(pr) => s.profiles.push(pr),
                    None if i == 0 => {
                        let msg = tr!("有 EXPO 配置，但格式没认出来");
                        s.note = if s.note.is_empty() { msg } else { format!("{}{}{}", s.note, tr!("；"), msg) };
                    }
                    None => {}
                }
            }
        }
    }
    let rev = s.die_rev.chars().next();
    s.chip_guess = chip_guess(true, dram, dens, width, &s.profiles, rev);
    if dram == JEP_HYNIX && dens == 24.0 {
        let made = b.get(515..517).filter(|d| d[0] != 0 && d[0] != 0xFF).map(|d| (2000 + bcd(d[0]), bcd(d[1])));
        s.chip_guess = hynix_24gb(s.jedec.as_ref().map(|p| p.speed), made, rev);
    }
}

/// The DRAM stepping byte as the die revision letter. JEDEC only calls it the vendor's die revision
/// level (optional, 0xFF = none); makers write the revision's letter in ASCII, and HWiNFO reads it
/// so (its author, hwinfo.com/forum/threads/dram-stepping-value-accuracy.9418: "G-Die (4.7)" means 0x47).
fn die_letter(b: u8) -> Option<char> {
    b.is_ascii_uppercase().then_some(b as char)
}

/// Only for well-known, unambiguous combinations; anything else stays empty. `dram` is the chip
/// maker's JEP106 key (0 = unknown), `gb` × `width` the die (density in Gbit, I/O width), `rev` the
/// die letter the SPD names: a guess whose family has another letter is dropped (the SPD row shows it).
fn chip_guess(ddr5: bool, dram: u16, gb: f64, width: u32, profiles: &[Profile], rev: Option<char>) -> String {
    let fits = |letters: &str| rev.is_none_or(|r| letters.contains(r));
    let fast = profiles.iter().max_by_key(|p| p.speed);
    if !ddr5 {
        if dram == JEP_SAMSUNG && gb == 8.0 && width == 8 && fits("B") {
            if let Some(p) = fast {
                let ns = p.cl as f64 * p.tck_ps / 1000.0;
                if ns <= 9.0 && p.speed >= 3200 {
                    return tr!("很可能是三星 B-die（以超频潜力著称）");
                }
            }
        }
        if dram == JEP_MICRON && gb == 16.0 && width == 8 && fits("BE") {
            return tr!("可能是美光 Rev.B / Rev.E 系列 16Gb 颗粒");
        }
        if dram == JEP_HYNIX && gb == 16.0 && width == 8 && fits("MD") {
            return tr!("可能是海力士 MJR / DJR 系列 16Gb 颗粒");
        }
    }
    if ddr5 && dram == JEP_HYNIX && gb == 16.0 && fits("AM") {
        if let Some(p) = fast {
            if p.speed >= 6000 {
                return tr!("很可能是海力士 A-die / M-die（DDR5 主流超频颗粒）");
            }
        }
    }
    String::new()
}

/// SK hynix's 24 Gb DDR5 (24 and 48 GB modules). There was only M-die, in grades up to 6400, until a 24 Gb
/// A-die in a 7200 grade was first seen in October 2025 (H5CGD8AKBD, TrendForce 2025-10-22). `base`: the
/// module's own JEDEC speed, `made`: (year, week). Whether M-die was still made after that isn't known,
/// so a later module, or one faster by itself, gets both names.
fn hynix_24gb(base: Option<u32>, made: Option<(u32, u32)>, rev: Option<char>) -> String {
    let m_die = match (rev, base) {
        (Some(r), _) => r == 'M',
        (None, Some(s)) => s <= 6400 && made.is_none_or(|m| m < (2025, 40)),
        (None, None) => false,
    };
    if m_die {
        tr!("很可能是海力士 24 Gb M-die（DDR5 主流超频颗粒）")
    } else if rev.is_none() && base.is_some() {
        tr!("海力士 24 Gb 颗粒，可能是 M-die，也可能是较新的 A-die")
    } else {
        // the SPD names another die (its row shows it), or no base speed was read
        String::new()
    }
}

// ------------------------------------------------------------------ public API (cached)

static CACHE: Mutex<Option<Vec<Raw>>> = Mutex::new(None);

/// Was this stick read as far as it ever will be? Not when another program held the bus or the
/// transfers failed: the next call tries again.
fn settled(r: &Raw) -> bool {
    !matches!(r.note, Note::Busy | Note::ReadFailed)
}

/// The stick at `addr` as an earlier read got it, when that needs no other try: with one free second
/// between two holds of the bus, reading the first stick again each time left the second one out.
fn complete(have: &[Raw], addr: u8, kind: &str) -> Option<Raw> {
    have.iter().find(|r| r.addr == addr && r.kind == kind && settled(r)).cloned()
}

/// A new read with what an earlier one had of the sticks it didn't get this time (HWiNFO holds the
/// bus 21 s in every 50, so one read may get the first stick and the next one the second).
fn keep_good(new: Vec<Raw>, old: &[Raw]) -> Vec<Raw> {
    new.into_iter()
        .map(|r| match old.iter().find(|o| o.addr == r.addr) {
            Some(o) if !settled(&r) && (settled(o) || o.bytes.len() > r.bytes.len()) => o.clone(),
            _ => r,
        })
        .collect()
}

/// Every module's decoded SPD. The raw bytes are cached once every stick was read (SPD doesn't
/// change while running); they are decoded again on every call so the text follows the language.
pub fn modules(refresh: bool) -> Result<Vec<Spd>, String> {
    raws(refresh, &mut None).map(|r| {
        let mut out: Vec<Spd> = r.iter().map(decode).collect();
        fill_pmic(&mut out);
        out
    })
}

fn raws(refresh: bool, held: &mut Option<BusLock>) -> Result<Vec<Raw>, String> {
    let old = CACHE.lock().ok().and_then(|g| g.clone()).unwrap_or_default();
    if !refresh && !old.is_empty() && old.iter().all(settled) {
        return Ok(old);
    }
    let bus = Smbus::open()?;
    let raw = keep_good(read_raw(&bus, if refresh { &[] } else { &old }, held)?, &old);
    if let Ok(mut g) = CACHE.lock() {
        *g = Some(raw.clone());
    }
    Ok(raw)
}

/// Live DIMM temperatures (only modules that have a sensor).
pub struct DimmTemps {
    bus: Smbus,
    slots: Vec<(String, String, u8, bool)>, // id (slot guessed from the address), label, SPD address, DDR5
    /// DDR5 modules whose PMIC answered: id, label, SPD hub address
    pmics: Vec<(String, String, u8)>,
}

impl DimmTemps {
    /// `held`: the SMBus lock, when the caller had to wait for it; it goes back once the bus was read.
    pub fn open(mut held: Option<BusLock>) -> Result<DimmTemps, String> {
        let raw = raws(false, &mut held)?;
        let mut mods: Vec<Spd> = raw.iter().map(decode).collect();
        // the caller tries again later when the bus was taken from a stick or from the PMICs: what is
        // left out here stays out for the session. A stick whose transfers failed is used as it is
        if raw.iter().any(|r| r.note == Note::Busy) || !fill_pmic(&mut mods) {
            return Err(Note::Busy.text());
        }
        drop(held);
        // labelled like 硬件信息 (the SMBIOS slot of the stick with the same serial); the id
        // keeps the address-based guess so CSV columns and the shared memory stay the same
        let mut named = mods.clone();
        crate::hw::name_spd_slots(&mut named, &crate::hw::memory_modules());
        let slots: Vec<(String, String, u8, bool)> =
            mods.iter().zip(&named).filter(|(m, _)| m.thermal_sensor).map(|(m, n)| (m.slot.clone(), n.slot.clone(), m.addr, m.kind == "DDR5")).collect();
        let pmics: Vec<(String, String, u8)> = mods.iter().zip(&named).filter(|(m, _)| m.pmic.is_some()).map(|(m, n)| (m.slot.clone(), n.slot.clone(), m.addr)).collect();
        if slots.is_empty() && pmics.is_empty() {
            return Err(tr!("内存条没有温度传感器"));
        }
        Ok(DimmTemps { bus: Smbus::open()?, slots, pmics })
    }

    /// (id, label, readings) per DDR5 module with a PMIC
    pub fn read_pmic(&self) -> Vec<(String, String, PmicVolts)> {
        if self.pmics.is_empty() {
            return vec![];
        }
        let Some(_l) = BusLock::take(ring0::LOCK_SMBUS, 300) else { return vec![] };
        self.pmics.iter().filter_map(|(id, label, addr)| Some((id.clone(), label.clone(), self.bus.pmic_volts(*addr)?))).collect()
    }

    /// (id, label, °C) per module with a sensor
    pub fn read(&self) -> Vec<(String, String, f64)> {
        let Some(_l) = BusLock::take(ring0::LOCK_SMBUS, 300) else { return vec![] };
        let mut out = vec![];
        for (id, label, addr, ddr5) in &self.slots {
            let t = if *ddr5 {
                // MR0 first: a hub that another program left on a page other than 0 may hide its
                // registers (see `hidden_hub`) and would read 0 °C
                match (self.bus.read_byte(*addr, 0), self.bus.read_byte(*addr, 0x31), self.bus.read_byte(*addr, 0x32)) {
                    (Ok(0x51), Ok(lo), Ok(hi)) => {
                        let raw = ((hi as u16) << 8 | lo as u16) >> 2 & 0x7FF;
                        let v = if raw & 0x400 != 0 { raw as i32 - 0x800 } else { raw as i32 };
                        Some(v as f64 * 0.25)
                    }
                    _ => None,
                }
            } else {
                // JC42.4 sensor at 0x18 + slot; the word arrives high byte first
                self.bus.read_word(0x18 + (addr - 0x50), 0x05).ok().map(|w| {
                    let v = w.swap_bytes() & 0x1FFF;
                    let v = if v & 0x1000 != 0 { v as i32 - 0x2000 } else { v as i32 };
                    v as f64 / 16.0
                })
            };
            if let Some(t) = t.filter(|t| *t > -20.0 && *t < 125.0) {
                out.push((id.clone(), label.clone(), t));
            }
        }
        out
    }
}

// ------------------------------------------------------------------ diagnostics

/// Where a module keeps its serial number: DDR4 bytes 325–328, DDR5 bytes 517–520 (JEDEC).
fn serial_at(kind: &str) -> Option<std::ops::Range<usize>> {
    match kind {
        "DDR4" => Some(325..329),
        "DDR5" => Some(517..521),
        _ => None,
    }
}

pub fn dump() -> String {
    let bus = match Smbus::open() {
        Ok(b) => b,
        Err(e) => return e + "\n",
    };
    let mut r = format!("controller {} write_protect={}\n", bus.controller, bus.spd_write_protect);
    match read_raw(&bus, &[], &mut None) {
        Ok(raw) => {
            for x in &raw {
                r.push_str(&format!("-- 0x{:02X} {} type=0x{:02X} {} bytes note={:?}\n", x.addr, x.kind, x.ty, x.bytes.len(), x.note));
                // the module's serial number names this stick, so it stays out of the dump: the file
                // may go into a public feedback report, and no decoder needs it
                let mut bytes = x.bytes.clone();
                if let Some(at) = serial_at(&x.kind).filter(|r| r.end <= bytes.len()) {
                    bytes[at].fill(0);
                }
                for (i, ch) in bytes.chunks(32).enumerate() {
                    r.push_str(&format!("{:03X}: {}\n", i * 32, ch.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
                }
                let mut d = decode(x);
                d.serial.clear();
                r.push_str(&format!("decoded: {d:?}\n"));
            }
        }
        Err(e) => r.push_str(&format!("{e}\n")),
    }
    if let Ok(t) = DimmTemps::open(None) {
        r.push_str(&format!("dimm temps: {:?}\n", t.read()));
    }
    r
}

#[cfg(test)]
mod tests {
    /// Every ADC channel of every PMIC (R30 set, R31 read twice 10 ms later, R30 put back), five
    /// rounds a second apart, elevated: cargo test --lib live_pmic_adc -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_pmic_adc() {
        let bus = Smbus::open().unwrap();
        for round in 0..5 {
            {
                let _l = BusLock::take(ring0::LOCK_SMBUS, 3000).unwrap();
                for a in 0x48u8..=0x4F {
                    let Ok(orig) = bus.read_byte(a, PMIC_ADC_CONTROL) else { continue };
                    let mut line = vec![];
                    for sel in 0u8..=9 {
                        let v = 0x80 | sel << 3 | (orig & 0x03);
                        if bus.pmic_adc_control(a, v).is_err() {
                            line.push(format!("{sel}:w!"));
                            continue;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        let r1 = bus.read_byte(a, PMIC_ADC_READ).ok();
                        let r2 = bus.read_byte(a, PMIC_ADC_READ).ok();
                        line.push(format!("{sel}:{:02X?}/{:02X?}", r1, r2));
                    }
                    let back = bus.pmic_adc_control(a, orig);
                    println!("round {round} pmic {a:#04X} R30 {orig:02X} -> {} (back {:?}, now {:02X?})", line.join(" "), back, bus.read_byte(a, PMIC_ADC_CONTROL).ok());
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        crate::ring0::clean_exit();
    }

    /// What the hardware page and the monitor get from the PMICs, five times a second apart, elevated:
    /// cargo test --lib live_pmic -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_pmic() {
        for m in modules(true).unwrap() {
            println!("{} {} {:?}", m.slot, m.part, m.pmic);
        }
        let d = DimmTemps::open(None).unwrap();
        for _ in 0..5 {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
            println!("{t} {:?}", d.read_pmic());
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        crate::ring0::clean_exit();
    }

    /// Read-only dump of every DDR5 PMIC's host registers 0x00–0x3F (PMIC at 0x48 + the hub's ID),
    /// elevated: cargo test --lib live_pmic_regs -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_pmic_regs() {
        // (see live_pmic_adc for the measured voltages)
        let bus = Smbus::open().unwrap();
        {
            let _l = BusLock::take(ring0::LOCK_SMBUS, 3000).unwrap();
            for a in 0x48u8..=0x4F {
                let Ok(first) = bus.read_byte(a, 0x3C) else { continue };
                let regs: Vec<String> = (0u8..0x40).map(|r| bus.read_byte(a, r).map(|v| format!("{v:02X}")).unwrap_or("--".into())).collect();
                println!("pmic {a:#04X} (R3C {first:02X}):");
                for (i, row) in regs.chunks(16).enumerate() {
                    println!("  {:02X}: {}", i * 16, row.join(" "));
                }
            }
        }
        crate::ring0::clean_exit();
    }
    use super::*;

    /// The registers of the four Kingston KF556C40-32 in the Colorful X870E bench (Richtek PMICs, R1A 00, R1B 05:
    /// currents; 2027-01-01), with their 1.25 V and 1.8 V.
    #[test]
    fn pmic_power() {
        let v = [Some(1.25), Some(1.25), Some(1.8)];
        let w = |m| pmic_watts(0, 5, m, v).map(|x| (x * 100.0).round() / 100.0);
        assert_eq!([w([8, 7, 1]), w([0x0C, 5, 1]), w([9, 6, 1]), w([4, 6, 1])], [Some(2.57), Some(2.88), Some(2.57), Some(1.79)]);
        // the 7700X's two modules, whose PMIC doesn't measure
        assert_eq!(w([0, 0, 0]), None);
        // power chosen: single rails, then the sum in the first one
        assert_eq!(pmic_watts(0, 0x45, [8, 7, 1], [None; 3]), Some(2.0));
        assert_eq!(pmic_watts(2, 0x45, [80, 7, 1], [None; 3]), Some(10.0));
        // nothing measured, at the end of the scale, out of range, a rail without its voltage
        assert_eq!([w([0, 0, 0]), w([0x3F, 7, 1]), w([200, 7, 1])], [None; 3]);
        assert_eq!((pmic_watts(0, 5, [8, 7, 1], [Some(1.25), None, Some(1.8)]), pmic_watts(0, 5, [8, 7, 0], [Some(1.25), Some(1.25), None])), (None, Some(2.34375)));
    }

    #[test]
    fn jep106_makers() {
        // first byte: continuation codes, second: the code; bit 7 of both is parity
        assert_eq!(jedec_maker(0x01, 0x98), "Kingston 金士顿"); // KF556C36-32 module
        assert_eq!(jedec_maker(0x80, 0xAD), "SK hynix 海力士"); // its DRAM
        assert_eq!(jedec_maker(0x80, 0xCE), "Samsung 三星");
        assert_eq!(jedec_maker(0x04, 0xCD), "G.Skill 芝奇");
        // as SPDs hold them, parity bit included
        assert_eq!(jedec_maker(0x83, 0x0B), "Nanya 南亚"); // DRAM bytes "830B" in SPD dumps
        assert_eq!(jedec_maker(0x8A, 0x91), "CXMT 长鑫");
        assert_eq!(jedec_maker(0x01, 0xBA), "PNY");
        assert_eq!(jedec_maker(0x85, 0x02), "Patriot 博帝");
        assert_eq!(jedec_maker(0x01, 0x7A), "Apacer 宇瞻");
        assert_eq!(jedec_maker(0x86, 0x32), "Montage Technology"); // on DDR5 PMICs and hubs; was shown as Lexar
    }

    /// One page of a stick that can't be read says so, keeps the rest, and isn't blamed on write protection.
    #[test]
    fn ddr5_with_unread_pages() {
        let all = vec![1u8; 1024];
        let but = |missing: &[usize]| std::array::from_fn::<bool, 8, _>(|i| !missing.contains(&i));
        let f = |missing: &[usize], can_switch, cur| {
            let (b, n) = ddr5_pages(all.clone(), but(missing), can_switch, cur);
            (b.len(), n)
        };
        assert_eq!(f(&[], true, 0), (1024, Note::None));
        assert_eq!(f(&[6], true, 0), (640, Note::ReadFailed)); // only XMP / EXPO is missing
        assert_eq!(f(&[3], true, 0), (128, Note::ReadFailed));
        assert_eq!(f(&[0], true, 0), (0, Note::ReadFailed));
        assert_eq!(f(&[1, 2, 3, 4, 5, 6, 7], false, 0), (128, Note::WriteProtected));
        assert_eq!(f(&[0, 1, 2, 3, 4, 6, 7], false, 5), (0, Note::StuckOnPage(6)));
        assert_eq!(f(&[0, 1, 2, 3, 4, 5, 6, 7], false, 0), (0, Note::ReadFailed));
    }

    /// A read that met another program's hold of the bus neither sticks nor replaces a good one.
    #[test]
    fn busy_reads_are_not_kept() {
        let raw = |addr, note, n: usize| Raw { addr, kind: "DDR5".into(), note, bytes: vec![0; n], ..Default::default() };
        let first = vec![raw(0x51, Note::None, 1024), raw(0x53, Note::Busy, 0)];
        assert!(!first.iter().all(settled));
        let second = keep_good(vec![raw(0x51, Note::Busy, 0), raw(0x53, Note::ReadFailed, 640)], &first);
        assert_eq!(second.iter().map(|r| (r.note, r.bytes.len())).collect::<Vec<_>>(), [(Note::None, 1024), (Note::ReadFailed, 640)]);
        let third = keep_good(vec![raw(0x51, Note::None, 1024), raw(0x53, Note::ReadFailed, 128)], &second);
        assert_eq!(third[1].bytes.len(), 640);
        // write protection is how the board is: no use in reading again
        assert!(settled(&raw(0x51, Note::WriteProtected, 128)));
        // the next read leaves the complete stick alone and has its time for the other one
        assert_eq!(complete(&first, 0x51, "DDR5").map(|r| r.bytes.len()), Some(1024));
        assert!(complete(&first, 0x53, "DDR5").is_none() && complete(&second, 0x53, "DDR5").is_none());
        assert!(complete(&first, 0x51, "DDR4").is_none() && complete(&first, 0x52, "DDR5").is_none());
    }

    #[test]
    fn transfer_errors_worth_another_try() {
        assert!([1237, 170, 1117, 121, 1460].iter().all(|c| transient(*c)));
        assert!(!transient(NACK) && !transient(87) && !transient(50));
    }

    /// A DDR4-3600 CL18 kit: JEDEC 2666 19-19-19-43, XMP 3600 18-22-22-42 1.35 V.
    fn sample_ddr4() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0] = 0x23;
        b[1] = 0x11;
        b[2] = 0x0C;
        b[3] = 0x02;
        b[4] = 0x45; // 8 Gb, 4 bank groups / 4 banks
        b[12] = 0x01; // x8, 1 rank
        b[13] = 0x03; // 64-bit
        b[17] = 0x00;
        b[18] = 0x06; // 0.750 ns → 2666
        b[125] = 0x00;
        b[20] = 0xFC;
        b[21] = 0xFF;
        b[22] = 0x03; // CL 9–24
        b[24] = 0x71; // 14.125 ns → CL19 @ 0.75 (18.8 → 19)
        b[25] = 0x71;
        b[26] = 0x71;
        b[27] = 0x11;
        b[28] = 0x00; // tRAS = 0x100 * 0.125 = 32 ns → 43
        b[29] = 0x6A; // tRC = 0x16A * .125 = 45.25 ns
        b[30] = 0xF0;
        b[31] = 0x0A; // tRFC1 = 0xAF0 * .125 = 350 ns
        b[37] = 0xF0;
        b[36] = 0x00; // tFAW 30 ns
        b[38] = 0x1B;
        b[39] = 0x30;
        b[40] = 0x28;
        b[41] = 0x00;
        b[42] = 0x78; // tWR 15 ns
        let c = crc16(&b[..126]);
        b[126] = c as u8;
        b[127] = (c >> 8) as u8;
        let c1 = crc16(&b[128..254]);
        b[254] = c1 as u8;
        b[255] = (c1 >> 8) as u8;
        b[320] = 0x04;
        b[321] = 0xEF; // Team Group (bank 5, 0x6F with parity)
        b[323] = 0x21;
        b[324] = 0x34;
        b[329..349].copy_from_slice(b"TEAMGROUP-UD4-3600  ");
        b[350] = 0x80;
        b[351] = 0xAD; // SK hynix
        // XMP 2.0
        b[384] = 0x0C;
        b[385] = 0x4A;
        b[386] = 0x01;
        b[387] = 0x20;
        let p = 393;
        b[p] = 0x80 | 35; // 1.35 V: bit 7 = 1 V, + 0.35
        b[p + 3] = 0x05; // 0.625 ns
        b[p + 38] = (-70i8) as u8; // fine → 0.555 ns
        b[p + 4] = 0xFC;
        b[p + 5] = 0xFF;
        b[p + 6] = 0x03;
        b[p + 8] = 0x50; // 10 ns → CL18
        b[p + 9] = 0x61; // 12.125 ns → 22
        b[p + 10] = 0x61;
        b[p + 11] = 0x00;
        b[p + 12] = 0xBA; // 23.25 ns → 42
        b[p + 13] = 0x1C;
        b[p + 11] |= 0x10; // tRC = 0x11C * .125 = 35.5 ns
        b[p + 14] = 0xF0;
        b[p + 15] = 0x0A; // tRFC1 350 ns
        b
    }

    /// SPD of one of the 13900KS test PC's four TEAMGROUP-UD4-3600 sticks (Samsung B-die), read
    /// through PawnIO on 2026-12-17 (ring0-diag, slot 0x50); the module serial (325–328) and the
    /// per-stick tester data in the unused second XMP profile (480–511) are zeroed.
    const TEAMGROUP_BDIE: [u8; 512] = [
        0x23, 0x11, 0x0C, 0x02, 0x85, 0x21, 0x00, 0x08, 0x00, 0x60, 0x00, 0x03, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x07, 0x0D, 0xF8, 0x0F, 0x00, 0x00, 0x6B, 0x6B, 0x6B, 0x11, 0x00, 0x6B, 0xF0, 0x0A,
        0x20, 0x08, 0x00, 0x05, 0x00, 0xA8, 0x1B, 0x28, 0x28, 0x00, 0x78, 0x00, 0x14, 0x3C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x16, 0x36, 0x16, 0x36,
        0x16, 0x36, 0x16, 0x36, 0x00, 0x00, 0x16, 0x36, 0x16, 0x36, 0x16, 0x36, 0x16, 0x36, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x9C, 0xB5, 0xC9, 0xC9, 0xC9, 0xC9, 0xE7, 0xD6, 0xBE, 0xB6,
        0x11, 0x01, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xD8, 0x53,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x04, 0xEF, 0x00, 0x22, 0x25, 0x00, 0x00, 0x00, 0x00, 0x54, 0x45, 0x41, 0x4D, 0x47, 0x52, 0x4F, 0x55, 0x50, 0x2D, 0x55, 0x44, 0x34, 0x2D, 0x33, 0x36, 0x30, 0x30, 0x20, 0x20, 0x00, 0x80, 0xCE,
        0xFF, 0x10, 0x22, 0x06, 0x22, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x0C, 0x4A, 0x01, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0xAD, 0x00, 0x00, 0x05, 0x80, 0x00, 0x00, 0x00, 0x3E, 0x42, 0x42, 0x00, 0x9B, 0xDD, 0xF0, 0x0A, 0x20, 0x08, 0x00, 0x05, 0x00, 0xA8, 0x28,
        0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xBB, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn real_samsung_bdie() {
        let raw = Raw { addr: 0x50, kind: "DDR4".into(), ty: 0x0C, bytes: TEAMGROUP_BDIE.to_vec(), note: Note::None };
        let s = decode(&raw);
        assert_eq!((s.slot.as_str(), s.size_mb, s.ranks, s.die.as_str()), ("A1", 8192, 1, "8 Gb ×8"));
        assert_eq!(s.crc_ok, Some(true));
        assert_eq!((s.maker.as_str(), s.part.as_str(), s.date.as_str()), ("Team Group 十铨", "TEAMGROUP-UD4-3600", "2022 年第 25 周"));
        assert_eq!(s.dram_maker, "Samsung 三星");
        assert!(s.chip_guess.contains("B-die"), "{}", s.chip_guess);
        assert!(!s.thermal_sensor);
        let j = s.jedec.as_ref().unwrap();
        assert_eq!((j.speed, j.cl, j.rcd, j.rp, j.ras, j.rc, j.rfc1), (2400, 16, 16, 16, 39, 55, Some(421)));
        assert_eq!(s.profiles.len(), 1);
        let x = &s.profiles[0];
        assert_eq!((x.name.as_str(), x.speed, x.voltage), ("XMP 1", 3600, Some(1.45)));
        // what the live MCHBAR timings and HWiNFO show on that PC: 14-15-15-35, tRC 50, tRFC 630
        assert_eq!((x.cl, x.rcd, x.rp, x.ras, x.rc, x.rfc1), (14, 15, 15, 35, 50, Some(630)));
        assert_eq!((x.rrd_s, x.rrd_l, x.faw), (Some(9), Some(9), Some(38)));
    }

    #[test]
    fn ddr4_decode() {
        let raw = Raw { addr: 0x52, kind: "DDR4".into(), ty: 0x0C, bytes: sample_ddr4(), note: Note::None };
        let s = decode(&raw);
        assert_eq!(s.slot, "B1");
        assert_eq!(s.size_mb, 8192);
        assert_eq!(s.ranks, 1);
        assert_eq!(s.crc_ok, Some(true));
        assert_eq!(s.maker, "Team Group 十铨");
        assert_eq!(s.dram_maker, "SK hynix 海力士");
        assert_eq!(s.part, "TEAMGROUP-UD4-3600");
        assert_eq!(s.date, "2021 年第 34 周");
        let j = s.jedec.as_ref().unwrap();
        assert_eq!(j.speed, 2666);
        assert_eq!(j.cl, 19);
        assert_eq!(j.ras, 43);
        assert_eq!(j.rfc1, Some(467));
        let x = &s.profiles[0];
        assert_eq!(x.name, "XMP 1");
        assert_eq!(x.speed, 3600);
        assert_eq!((x.cl, x.rcd, x.rp, x.ras), (18, 22, 22, 42));
        assert_eq!(x.voltage, Some(1.35));
        assert_eq!(x.rfc1, Some(631));
        assert_eq!(s.profiles.len(), 1);
    }

    #[test]
    fn rounding() {
        assert_eq!(speed_of(555.0), 3600);
        assert_eq!(speed_of(750.0), 2666);
        assert_eq!(speed_of(937.0), 2133);
        assert_eq!(speed_of(625.0), 3200);
        assert_eq!(nck(13750.0, 625.0, false), 22);
        assert_eq!(nck(14060.0, 625.0, false), 23); // 22.5 clocks: round up
        assert_eq!(nck(13760.0, 625.0, false), 22); // 22.016: inside the 2.6 % guard band, stays 22
        assert_eq!(cas_list5(&[0b101, 0, 0, 0, 0]), vec![20, 24]);
        assert_eq!(v5(0x25), 1.25);
        assert_eq!(profile_vdd(&[0x30, 0x27, 0x27]), Some(1.35)); // VPP 1.8 is skipped
        assert_eq!(crc16(b"123456789"), 0x31C3);
    }

    #[test]
    fn cas() {
        assert_eq!(cas_list(&[0x01, 0, 0, 0], 7, false), vec![7]);
        assert_eq!(cas_list(&[0, 0, 0x01, 0x80], 7, true), vec![39]);
        assert_eq!(pick_cl(17, &[16, 18, 19]), 18);
    }

    #[test]
    fn chip_guesses() {
        // DDR4-3600 CL16: 16 × 0.555 ns ≈ 8.9 ns
        let xmp = Profile { speed: 3600, tck_ps: 555.0, cl: 16, ..Default::default() };
        assert!(!chip_guess(false, JEP_SAMSUNG, 8.0, 8, std::slice::from_ref(&xmp), None).is_empty());
        assert!(!chip_guess(false, JEP_SAMSUNG, 8.0, 8, std::slice::from_ref(&xmp), Some('B')).is_empty());
        // the SPD names another die (Samsung's 8 Gb D-die): no B-die guess
        assert!(chip_guess(false, JEP_SAMSUNG, 8.0, 8, std::slice::from_ref(&xmp), Some('D')).is_empty());
        assert!(chip_guess(false, JEP_SAMSUNG, 8.0, 16, std::slice::from_ref(&xmp), None).is_empty());
        assert!(chip_guess(false, JEP_HYNIX, 8.0, 8, std::slice::from_ref(&xmp), None).is_empty());
        assert!(!chip_guess(false, JEP_MICRON, 16.0, 8, &[], None).is_empty());
        let ddr5 = Profile { speed: 6000, ..Default::default() };
        assert!(!chip_guess(true, JEP_HYNIX, 16.0, 8, std::slice::from_ref(&ddr5), None).is_empty());
        assert!(!chip_guess(true, JEP_HYNIX, 16.0, 8, std::slice::from_ref(&ddr5), Some('A')).is_empty());
        assert!(chip_guess(true, JEP_HYNIX, 24.0, 8, std::slice::from_ref(&ddr5), None).is_empty());
        // the sample kit (SK hynix 8 Gb ×8) gets no guess
        let s = decode(&Raw { addr: 0x50, kind: "DDR4".into(), ty: 0x0C, bytes: sample_ddr4(), note: Note::None });
        assert_eq!((s.die.as_str(), s.chip_guess.as_str()), ("8 Gb ×8", ""));
    }

    /// Three 48 GB kits whose sticks name no die (byte 554 = 0xFF), with the bytes they gave on 2026-12-25: Team
    /// Group UD5-7200 (9950X / X870E APEX) and G.Skill F5-8000J4048G24G (both ASRock 9800X3D). All JEDEC 5600.
    #[test]
    fn hynix_24gb_m_die() {
        let mut b = vec![0u8; 1024];
        b[2] = 0x12;
        (b[4], b[6], b[235]) = (0x05, 0x20, 0x22);
        b[20..22].copy_from_slice(&357u16.to_le_bytes());
        b[24..29].copy_from_slice(&[0xFF; 5]);
        // tAA, tRCD, tRP, tRAS, tRC in ps, tRFC1 in ns
        for (at, v) in [(30, 16000u16), (32, 16000), (34, 16000), (36, 32000), (38, 48000), (42, 410)] {
            b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        (b[552], b[553], b[554]) = (0x80, 0xAD, 0xFF);
        let read = |b: &[u8]| decode(&Raw { addr: 0x51, kind: "DDR5".into(), ty: 0x12, bytes: b.to_vec(), note: Note::None });
        for (year, week) in [(0x23, 0x40), (0x24, 0x48), (0x24, 0x46)] {
            (b[515], b[516]) = (year, week);
            let s = read(&b);
            assert_eq!((s.die.as_str(), s.size_mb, s.die_rev.as_str(), s.jedec.as_ref().map(|p| p.speed)), ("24 Gb ×8", 24576, "", Some(5600)));
            assert!(s.chip_guess.contains("24 Gb M-die"), "{}", s.chip_guess);
        }
        // no date in it (makers may leave it out)
        (b[515], b[516]) = (0, 0);
        assert!(read(&b).chip_guess.contains("24 Gb M-die"));
        // another maker's 24 Gb chips
        (b[552], b[553]) = (0x80, 0x2C);
        assert_eq!(read(&b).chip_guess, "");

        let sure = |s: String| s.contains("M-die") && !s.contains("A-die");
        let both = |s: String| s.contains("M-die") && s.contains("A-die");
        assert!(sure(hynix_24gb(Some(6400), None, None)) && sure(hynix_24gb(Some(5600), Some((2025, 39)), None)));
        assert!(both(hynix_24gb(Some(7200), None, None)) && both(hynix_24gb(Some(5600), Some((2025, 40)), None)) && both(hynix_24gb(Some(5600), Some((2026, 3)), None)));
        // the SPD's own letter goes first, and nothing is said without a base speed
        assert!(sure(hynix_24gb(Some(5600), Some((2026, 3)), Some('M'))));
        assert!(hynix_24gb(Some(5600), None, Some('A')).is_empty() && hynix_24gb(Some(5600), None, Some('B')).is_empty() && hynix_24gb(None, None, None).is_empty());
    }

    #[test]
    fn other_devices_beside_memory_are_no_modules() {
        // the 9800X3D's board: DDR5 hubs at 0x51 / 0x53, a device answering 0x13 at 0x56
        let mut t = vec![(0x56, 0x13)];
        drop_strangers(&mut t, true);
        assert!(t.is_empty());
        // beside DDR4 sticks too
        let mut t = vec![(0x50, 0x0C), (0x56, 0x13)];
        drop_strangers(&mut t, false);
        assert_eq!(t, [(0x50, 0x0C)]);
        // nothing recognised: the unknown address stays, so a new memory type still shows
        let mut t = vec![(0x50, 0x13)];
        drop_strangers(&mut t, false);
        assert_eq!(t, [(0x50, 0x13)]);
    }

    #[test]
    fn die_revision() {
        // HWiNFO's "G-Die (4.7)" is 0x47; numbers and the unset values name no letter
        assert_eq!((die_letter(0x41), die_letter(0x47), die_letter(0x4D)), (Some('A'), Some('G'), Some('M')));
        assert_eq!((die_letter(0x00), die_letter(0x01), die_letter(0x61), die_letter(0xFF)), (None, None, None, None));
        // the 13900KS's TeamGroup sticks leave the byte at 0xFF
        let raw = Raw { addr: 0x50, kind: "DDR4".into(), ty: 0x0C, bytes: TEAMGROUP_BDIE.to_vec(), note: Note::None };
        let s = decode(&raw);
        assert_eq!((s.dram_stepping.as_str(), s.die_rev.as_str()), ("", ""));
        assert!(s.chip_guess.contains("B-die"));
        // the same stick with 'D' written there: the SPD's letter, no B-die guess
        let mut b = TEAMGROUP_BDIE.to_vec();
        b[352] = 0x44;
        let s = decode(&Raw { bytes: b, ..raw });
        assert_eq!((s.dram_stepping.as_str(), s.die_rev.as_str(), s.chip_guess.as_str()), ("44", "D", ""));
    }

    #[test]
    fn makers() {
        // the parity bit (bit 7) is not part of the key
        assert_eq!(jedec_maker(0x01, 0x98), "Kingston 金士顿");
        assert_eq!(jedec_maker(0x02, 0x9E), "Corsair 海盗船");
        assert_eq!(jedec_maker(0x80, 0xAD), "SK hynix 海力士");
        assert_eq!(jedec_maker(0x04, 0xEF), "Team Group 十铨");
        assert_eq!(jedec_maker(0x83, 0x94), "Mushkin");
    }

    #[test]
    fn slots() {
        assert_eq!(slot_name(0x50), "A1");
        assert_eq!(slot_name(0x51), "A2");
        assert_eq!(slot_name(0x53), "B2");
    }
}

