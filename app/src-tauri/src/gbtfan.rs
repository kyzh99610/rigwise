//! GIGABYTE (AERO / AORUS) laptop fan speeds through GIGABYTE's ACPI-WMI interface (read-only, no
//! PawnIO needed).
//!
//! Like ASUS (asusfan.rs), GIGABYTE notebooks keep the fan tachometers in their embedded controller:
//! LPC slot 1 answers with the ITE IT5571 EC's ID (0x5571), not a Super I/O chip, so superio.rs finds
//! no fans. The firmware's WMI class `root\WMI:GB_WMIACPI_Get` (instance `ACPI\PNP0C14\DCK_0`, the one
//! GIGABYTE Control Center reads) has getters `getRpm1` and `getRpm2` that return the EC's 16-bit
//! tachometer word with its two bytes swapped (the EC keeps it big-endian): 0xE910 = 0x10E9 = 4329
//! RPM. Only getters of the Get class are called; the separate `GB_WMIACPI_Set` class (fan duty, fan
//! modes, charging) is never touched. The fans are named "风扇 1" / "风扇 2" as Control Center names
//! them: neither Control Center nor aeroctl (an open-source Aero tool using the same getters) says
//! which one cools the CPU and which the graphics card.
//!
//! Checked on a GIGABYTE AERO 15 YD (i7-11800H, 2026-12-16): Control Center's Fan 1 / Fan 2 showed
//! the same values at the same moments as `getRpm1` / `getRpm2` (6 readings over 16 s, 5272–5284 /
//! 5750–5765 RPM, the same RPM steps on both sides); at fan duty 137 of 229 (`GetCPUFanDuty`, 60 %)
//! the fans read 4329 / 4312 RPM, at 229 of 229 5297 / 5780 RPM. HWiNFO 8.60 shows no fans there.

use serde::Deserialize;
use wmi::WMIConnection;

/// (WMI getter, stable id)
const FANS: [(&str, &str); 2] = [("getRpm1", "GBT_1"), ("getRpm2", "GBT_2")];

#[derive(Deserialize)]
#[allow(non_camel_case_types, non_snake_case)]
struct GB_WMIACPI_Get {
    __Path: String,
}

#[derive(Deserialize)]
#[allow(non_snake_case)]
struct DataOut {
    Data: u32,
}

/// A getter's answer as RPM: the EC word with its bytes swapped. Anything above 20000 RPM is not a
/// tachometer reading (a method the firmware doesn't implement, or a different encoding).
fn rpm(data: u32) -> Option<u32> {
    let v = ((data & 0xFF) << 8) | ((data >> 8) & 0xFF);
    (data <= 0xFFFF && v <= 20_000).then_some(v)
}

/// Lives on the thread that opened it (a WMI connection is per thread).
pub struct GbtFans {
    con: WMIConnection,
    path: String,
    fans: Vec<(&'static str, &'static str)>,
}

impl GbtFans {
    /// Err on every PC without GIGABYTE's laptop WMI interface (all other makers, GIGABYTE desktops).
    pub fn open() -> Result<GbtFans, String> {
        let con = WMIConnection::with_namespace_path("ROOT\\WMI").map_err(|e| e.to_string())?;
        let list: Vec<GB_WMIACPI_Get> = con.query().map_err(|e| e.to_string())?;
        let path = list.into_iter().next().map(|x| x.__Path).ok_or_else(|| "no GB_WMIACPI_Get".to_string())?;
        let mut me = GbtFans { con, path, fans: vec![] };
        me.fans = FANS.iter().filter(|(m, _)| me.get(m).and_then(rpm).is_some()).copied().collect();
        if me.fans.is_empty() {
            return Err("GB_WMIACPI_Get reports no fans".into());
        }
        Ok(me)
    }

    fn get(&self, method: &str) -> Option<u32> {
        self.con.exec_instance_method::<GB_WMIACPI_Get, DataOut>(&self.path, method, ()).ok().map(|o| o.Data)
    }

    /// (stable id, RPM). A fan that stopped reads 0.
    pub fn read(&self) -> Vec<(&'static str, u32)> {
        self.fans.iter().filter_map(|(m, id)| Some((*id, self.get(m).and_then(rpm)?))).collect()
    }

    pub fn count(&self) -> usize {
        self.fans.len()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::rpm(0xE910), Some(4329)); // AERO 15 YD, CPU fan at 60 % duty
        assert_eq!(super::rpm(0xD810), Some(4312));
        assert_eq!(super::rpm(0x9416), Some(5780)); // GPU fan at 100 % duty
        assert_eq!(super::rpm(0), Some(0)); // stopped
        assert_eq!(super::rpm(0xFFFF), None);
        assert_eq!(super::rpm(0x1_0000), None);
    }

    /// Read-only: calls the two RPM getters and the duty getter.
    /// `cargo test --lib live_gbt_fans -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_gbt_fans() {
        match super::GbtFans::open() {
            Ok(f) => {
                for _ in 0..3 {
                    let t = std::time::Instant::now();
                    println!("{:?} duty {:?}/229 in {:?}", f.read(), f.get("GetCPUFanDuty"), t.elapsed());
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            Err(e) => println!("no GIGABYTE fans: {e}"),
        }
    }
}
