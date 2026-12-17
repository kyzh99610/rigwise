//! ASUS laptop fan speeds through ASUS's ACPI-WMI interface (read-only, no PawnIO needed, but
//! admin only: a standard token gets WBEM_E_ACCESS_DENIED 0x80041003 from DSTS).
//!
//! ASUS notebooks keep the fan tachometers in their embedded controller: LPC slot 1 is then an
//! ITE IT5570/IT5571 EC rather than a Super I/O chip, so superio.rs finds no fans. The firmware's
//! WMI method `AsusAtkWmi_WMNB.DSTS(device id)` ("get device status", which Armoury Crate and
//! Linux asus-wmi use) returns them: bit 16 = device present, bits 15:0 = RPM / 100.
//! Only DSTS is ever called; the set method (DEVS) is never used.
//!
//! Checked on an ASUS ROG Strix G513QY (2026-12-13): CPU 0x00010021 = 3300 RPM and GPU
//! 0x00010022 = 3400 RPM while HWiNFO's "ASUS NB EC" showed 3360 / 3480.

use serde::{Deserialize, Serialize};
use wmi::WMIConnection;

const PRESENT: u32 = 0x0001_0000;
/// Linux asus-wmi ASUS_WMI_DEVID_CPU_FAN_CTRL / _GPU_FAN_CTRL / _MID_FAN_CTRL
const FANS: [(u32, &str); 3] = [(0x0011_0013, "ASUS_CPU"), (0x0011_0014, "ASUS_GPU"), (0x0011_0031, "ASUS_MID")];

#[derive(Deserialize)]
#[allow(non_camel_case_types, non_snake_case)]
struct AsusAtkWmi_WMNB {
    __Path: String,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct DstsIn {
    Device_ID: u32,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct DstsOut {
    device_status: u32,
}

/// A DSTS answer for a fan: RPM if the device is there.
fn rpm(status: u32) -> Option<u32> {
    (status & PRESENT != 0 && status != 0xFFFF_FFFE).then_some((status & 0xFFFF) * 100)
}

pub fn fan_label(id: &str) -> String {
    match id {
        "ASUS_CPU" => tr!("CPU 风扇"),
        "ASUS_GPU" => tr!("显卡风扇"),
        _ => tr!("中间风扇"),
    }
}

/// Lives on the thread that opened it (a WMI connection is per thread).
pub struct AsusFans {
    con: WMIConnection,
    path: String,
    fans: Vec<&'static str>,
}

impl AsusFans {
    /// Err on every PC without the ASUS ATK WMI interface (all non-ASUS machines) and where it reports
    /// no fan: an ASUS desktop can have the class too (ROG STRIX Z690-A GAMING WIFI D4: AsusAtkWmi_WMNB
    /// is there, but the elevated app's live monitor never found a fan through it, 2026-12-17; its fans
    /// sit on the Nuvoton Super I/O).
    pub fn open() -> Result<AsusFans, String> {
        let con = WMIConnection::with_namespace_path("ROOT\\WMI").map_err(|e| e.to_string())?;
        let list: Vec<AsusAtkWmi_WMNB> = con.query().map_err(|e| e.to_string())?;
        let path = list.into_iter().next().map(|x| x.__Path).ok_or_else(|| "no AsusAtkWmi_WMNB".to_string())?;
        let mut me = AsusFans { con, path, fans: vec![] };
        me.fans = FANS.iter().filter(|(dev, _)| me.dsts(*dev).and_then(rpm).is_some()).map(|(_, id)| *id).collect();
        if me.fans.is_empty() {
            return Err("AsusAtkWmi_WMNB reports no fans".into());
        }
        Ok(me)
    }

    fn dsts(&self, dev: u32) -> Option<u32> {
        self.con
            .exec_instance_method::<AsusAtkWmi_WMNB, DstsOut>(&self.path, "DSTS", DstsIn { Device_ID: dev })
            .ok()
            .map(|o| o.device_status)
    }

    /// (stable id, RPM). A fan that stopped (laptops park them when cool) reads 0.
    pub fn read(&self) -> Vec<(&'static str, u32)> {
        FANS.iter()
            .filter(|(_, id)| self.fans.contains(id))
            .filter_map(|(dev, id)| Some((*id, self.dsts(*dev).and_then(rpm)?)))
            .collect()
    }

    pub fn count(&self) -> usize {
        self.fans.len()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::rpm(0x0001_0021), Some(3300));
        assert_eq!(super::rpm(0x0001_0000), Some(0)); // present, stopped
        assert_eq!(super::rpm(0x0000_0021), None); // not present
        assert_eq!(super::rpm(0xFFFF_FFFE), None); // unsupported method
    }

    /// Read-only: calls DSTS for the fan ids. `cargo test --lib live_asus_fans -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_asus_fans() {
        // the raw answers first, also on a PC where open() finds no fans (ASUS desktops have the class too)
        if let Ok(con) = wmi::WMIConnection::with_namespace_path("ROOT\\WMI") {
            let list: Vec<super::AsusAtkWmi_WMNB> = con.query().unwrap_or_default();
            println!("AsusAtkWmi_WMNB instances: {}", list.len());
            if let Some(p) = list.first() {
                for (dev, id) in super::FANS {
                    let r = con.exec_instance_method::<super::AsusAtkWmi_WMNB, super::DstsOut>(&p.__Path, "DSTS", super::DstsIn { Device_ID: dev });
                    println!("DSTS {dev:#010x} ({id}): {:?}", r.map(|o| format!("{:#010x}", o.device_status)));
                }
            }
        }
        match super::AsusFans::open() {
            Ok(f) => {
                for _ in 0..3 {
                    let t = std::time::Instant::now();
                    println!("{:?} in {:?}", f.read(), t.elapsed());
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            Err(e) => println!("no ASUS fans: {e}"),
        }
    }
}
