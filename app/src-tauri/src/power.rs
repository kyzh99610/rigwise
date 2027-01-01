//! The power of the parts of this PC that can be measured, and their sum: the processor's package, every
//! graphics card and DDR5 modules (through the currents their own power chip measures). Drives, the board,
//! fans, lights and USB devices have no meter on ordinary PCs and are never estimated: the page says that
//! they aren't in it. On battery the battery's own gauge has the power of the whole laptop.

use crate::{adlx::CardLive, nvml::NvLive, sensors::Reading};
use serde::Serialize;
use std::{collections::HashMap, time::Instant};

/// How a part's power is known.
#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// the part's own meter
    #[default]
    Meter,
    /// only the graphics chip, without the card's memory and voltage regulators
    Chip,
    /// volts x amps
    VoltsAmps,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// "cpu", "gpu" or "memory"
    pub kind: &'static str,
    pub name: String,
    /// None: it gave a power before, but not now
    pub watts: Option<f64>,
    pub how: How,
    /// a laptop's graphics card that is switched off: nothing to add
    pub asleep: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Power {
    pub parts: Vec<Part>,
    /// None: a part that belongs to it gives nothing right now
    pub total: Option<f64>,
    pub max: Option<f64>,
    pub avg: Option<f64>,
    /// energy of the sum since measuring started, and the seconds that were measured
    pub wh: f64,
    pub seconds: f64,
    /// a laptop on battery: what the whole PC draws from it
    pub battery: Option<f64>,
}

/// For so many samples in a row the sum waits for a part that gave a power before; then it goes on without it.
const WAIT: u32 = 10;
/// Samples further apart than this (sleep, a stopped monitor) say nothing about the time between them.
const GAP_SECS: f64 = 5.0;

/// The parts and how often each was missing; the energy so far.
#[derive(Default)]
pub struct Meter {
    /// by name and place in the PC: (samples without a value in a row, the part as it was last)
    seen: Vec<(String, u32, Part)>,
    joules: f64,
    seconds: f64,
    last: Option<(Instant, f64)>,
}

fn value(r: &[Reading], key: &str) -> Option<f64> {
    r.iter().find(|x| x.key == key).map(|x| x.value).filter(|v| v.is_finite())
}

/// What gives a power in this sample, each thing once. Integrated graphics sit inside the package's power: on
/// the 8700G the driver's figure for them followed the package within 2.5 W at 1 % load (2027-01-01). The
/// processor's is RAPL's, never the SMU's STAPM / fast / slow PPT: on the 5980HX those were above the APU's own by
/// what its RX 6800M drew, so they seem to include the card already.
fn parts(r: &[Reading], gpus: &[NvLive], cards: &[CardLive]) -> Vec<(String, Part)> {
    let mut out = vec![];
    let apu = || cards.iter().filter(|c| c.integrated).find_map(|c| value(r, &format!("{}_pwr", c.key)));
    if let Some(w) = value(r, "cpu_pwr").or_else(apu) {
        out.push(("cpu".to_string(), Part { kind: "cpu", name: tr!("处理器"), watts: Some(w), ..Default::default() }));
    }
    for g in gpus {
        let key = format!("gpu{}", g.index);
        if let Some(w) = value(r, &format!("{key}_pwr")) {
            out.push((key, Part { kind: "gpu", name: g.name.clone(), watts: Some(w), ..Default::default() }));
        }
    }
    for c in cards.iter().filter(|c| !c.integrated) {
        let card = value(r, &format!("{}_tbp", c.key));
        let watts = card.or_else(|| value(r, &format!("{}_pwr", c.key)));
        if watts.is_some() || c.asleep {
            let how = if card.is_some() || c.asleep { How::Meter } else { How::Chip };
            out.push((c.key.clone(), Part { kind: "gpu", name: c.name.clone(), watts, how, asleep: c.asleep }));
        }
    }
    let sticks: Vec<f64> = r.iter().filter(|x| x.key.starts_with("dimm_") && x.key.ends_with("_w") && x.value.is_finite()).map(|x| x.value).collect();
    if !sticks.is_empty() {
        out.push(("memory".to_string(), Part { kind: "memory", name: tr!("内存（{n} 条）", n = sticks.len()), watts: Some(sticks.iter().sum()), how: How::VoltsAmps, asleep: false }));
    }
    out
}

impl Meter {
    /// Start again (重置最高/最低).
    pub fn reset(&mut self) {
        (self.joules, self.seconds, self.last) = (0.0, 0.0, None);
    }

    /// One complete sample. The sum is None while a part that gave a power lately doesn't, so that a card
    /// whose driver skips a second doesn't show as a drop.
    pub fn add(&mut self, r: &[Reading], gpus: &[NvLive], cards: &[CardLive], now: Instant) -> Power {
        let found = parts(r, gpus, cards);
        for s in self.seen.iter_mut() {
            if !found.iter().any(|(k, _)| *k == s.0) {
                s.1 = s.1.saturating_add(1);
                s.2.watts = None;
                s.2.asleep = false;
            }
        }
        for (k, p) in found {
            match self.seen.iter_mut().find(|s| s.0 == k) {
                Some(s) => (s.1, s.2) = (0, p),
                None => self.seen.push((k, 0, p)),
            }
        }
        let order = |k: &str| ["cpu", "gpu", "memory"].iter().position(|x| *x == k);
        self.seen.sort_by_key(|s| order(s.2.kind));
        let waiting = self.seen.iter().any(|s| s.1 > 0 && s.1 <= WAIT);
        let sum: f64 = self.seen.iter().filter_map(|s| s.2.watts).sum();
        let total = (!waiting && self.seen.iter().any(|s| s.2.watts.is_some())).then_some(sum);
        match total {
            Some(w) => {
                if let Some((at, before)) = self.last {
                    let dt = now.saturating_duration_since(at).as_secs_f64();
                    if dt <= GAP_SECS {
                        self.joules += (w + before) / 2.0 * dt;
                        self.seconds += dt;
                    }
                }
                self.last = Some((now, w));
            }
            None => self.last = None,
        }
        // drawn from the battery: negative rates, of all batteries together
        let drawn: HashMap<&str, f64> =
            r.iter().filter(|x| x.key.starts_with("bat") && x.key.ends_with("_w") && x.value < 0.0).map(|x| (x.key.as_str(), -x.value)).collect();
        Power {
            parts: self.seen.iter().map(|s| s.2.clone()).collect(),
            total,
            wh: self.joules / 3600.0,
            seconds: self.seconds,
            battery: (!drawn.is_empty()).then(|| drawn.values().sum()),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn r(key: &str, value: f64) -> Reading {
        Reading { key: key.into(), value, ..Default::default() }
    }

    fn card(key: &str, integrated: bool, asleep: bool) -> CardLive {
        CardLive { key: key.into(), name: key.into(), integrated, asleep, ..Default::default() }
    }

    fn nv(index: usize) -> NvLive {
        NvLive { index, name: format!("RTX {index}"), ..Default::default() }
    }

    /// Nothing is counted twice: integrated graphics belong to the package, a card's chip to its card.
    #[test]
    fn each_part_once() {
        let mut m = Meter::default();
        let list = [
            r("cpu_pwr", 80.0), r("cpu_pwr_cores", 70.0), r("cpu_pwr_gt", 5.0), r("smu_ppt", 79.0), r("gpu0_pwr", 40.0),
            r("amd0_pwr", 75.0), r("amd1_tbp", 60.0), r("amd1_pwr", 45.0), r("arc0_pwr", 12.0), r("dimm_A2_w", 2.5), r("dimm_B2_w", 3.0), r("dimm_A2_vdd", 1.4),
        ];
        let p = m.add(&list, &[nv(0)], &[card("amd0", true, false), card("amd1", false, false), card("arc0", false, false)], Instant::now());
        assert_eq!(p.total, Some(80.0 + 40.0 + 60.0 + 12.0 + 5.5));
        assert_eq!(p.parts.iter().map(|x| (x.kind, x.how)).collect::<Vec<_>>(), [
            ("cpu", How::Meter), ("gpu", How::Meter), ("gpu", How::Meter), ("gpu", How::Chip), ("memory", How::VoltsAmps)]);
        // an APU without RAPL: the driver's figure is the whole chip
        let p = Meter::default().add(&[r("amd0_pwr", 30.0)], &[], &[card("amd0", true, false)], Instant::now());
        assert_eq!((p.total, p.parts[0].kind), (Some(30.0), "cpu"));
    }

    /// A part that gives nothing for a moment leaves the sum out, not lower; one that is gone is left out of it.
    #[test]
    fn a_missing_part_is_no_drop() {
        let mut m = Meter::default();
        let (all, cpu) = ([r("cpu_pwr", 80.0), r("gpu0_pwr", 40.0)], [r("cpu_pwr", 80.0), r("gpu0_pwr", f64::NAN)]);
        let t = Instant::now();
        assert_eq!(m.add(&all, &[nv(0)], &[], t).total, Some(120.0));
        for _ in 0..WAIT {
            let p = m.add(&cpu, &[nv(0)], &[], t);
            assert_eq!((p.total, p.parts.len(), p.parts[1].watts), (None, 2, None));
        }
        assert_eq!(m.add(&cpu, &[nv(0)], &[], t).total, Some(80.0));
        assert_eq!(m.add(&all, &[nv(0)], &[], t).total, Some(120.0));
        assert!(Meter::default().add(&[], &[], &[], t).total.is_none());
    }

    /// A sleeping laptop card counts as nothing and doesn't hold up the sum.
    #[test]
    fn a_sleeping_card() {
        let mut m = Meter::default();
        let t = Instant::now();
        assert_eq!(m.add(&[r("cpu_pwr", 20.0), r("amd1_tbp", 30.0)], &[], &[card("amd1", false, false)], t).total, Some(50.0));
        let p = m.add(&[r("cpu_pwr", 20.0), r("amd1_tbp", f64::NAN)], &[], &[card("amd1", false, true)], t);
        assert_eq!((p.total, p.parts[1].asleep, p.parts[1].watts), (Some(20.0), true, None));
    }

    #[test]
    fn energy_and_battery() {
        let mut m = Meter::default();
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        for s in 0..=3600 / 4 {
            m.add(&[r("cpu_pwr", 100.0)], &[], &[], at(s * 4));
        }
        let p = m.add(&[r("cpu_pwr", 100.0), r("bat_w", -23.5), r("bat1_w", -4.0), r("bat_v", 15.0)], &[], &[], at(3600));
        assert!((p.wh - 100.0).abs() < 0.01 && (p.seconds - 3600.0).abs() < 0.01, "{p:?}");
        assert_eq!(p.battery, Some(27.5));
        // the PC slept for an hour: that time isn't counted
        let p = m.add(&[r("cpu_pwr", 100.0), r("bat_w", 30.0)], &[], &[], at(7200));
        assert!((p.wh - 100.0).abs() < 0.01 && p.battery.is_none());
        m.reset();
        assert_eq!(m.add(&[r("cpu_pwr", 100.0)], &[], &[], at(7201)).wh, 0.0);
    }
}
