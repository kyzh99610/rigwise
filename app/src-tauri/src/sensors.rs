//! Live monitoring (the useful parts of Task Manager, Resource Monitor and sensor tools in one place).
//! A background thread samples once a second and sends a "sensors" event; min / max / average are kept
//! per reading since start (or the last reset); optional CSV logging has no time limit.

use serde::Serialize;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

use crate::{adlx, asusfan, clock, disk, gbtfan, msr, nvml, pdh, power, procs, ring0, sharedmem, smu, spd, superio, system, util};

#[derive(Serialize, Clone, Debug, Default)]
pub struct Reading {
    pub key: String,
    pub group: String,
    pub label: String,
    pub unit: String,
    /// NaN (null on the page, empty in a recording): can't be measured right now, see `push_blank`
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
    /// extra words, e.g. why the GPU clock is limited
    pub note: String,
    /// CPU temperature readings: where the CPU starts to throttle, °C (TjMax minus the BIOS offset)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub throttle: Option<f64>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct LpRow {
    pub id: u32,
    pub core: u32,
    pub kind: String,
    pub usage: f64,
    pub kernel: f64,
    pub user: f64,
    pub interrupt: f64,
    pub dpc: f64,
    pub interrupts_s: f64,
    pub parked: bool,
    pub mhz: Option<u32>,
    /// core temperature through PawnIO (same value for both threads of a core)
    pub temp: Option<f64>,
    /// AMD SMU PM table: core power (W) and voltage (V), same value for both threads of a core
    pub power: Option<f64>,
    pub volt: Option<f64>,
    /// multiplier × bus clock the core reports through PawnIO (what HWiNFO calls "Core Clock")
    pub ratio_mhz: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct MemBreak {
    pub total: u64,
    pub in_use: u64,
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub cache: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DiskIo {
    pub index: i64,
    pub name: String,
    pub letters: String,
    pub read: f64,
    pub write: f64,
    pub active: f64,
    pub resp_ms: f64,
    pub queue: f64,
    pub temp: Option<i64>,
    /// an NVMe drive's own sensors
    pub temps: Vec<disk::TempSensor>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct NetIo {
    /// PDH's instance name: the key of the network curves (`net_<name>_r`)
    pub name: String,
    /// the adapter's name as Windows shows it (`net_label`)
    pub label: String,
    pub recv: f64,
    pub sent: f64,
    pub link: f64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct GpuEngines {
    pub name: String,
    pub usage: f64,
    pub engines: Vec<(String, f64)>,
    pub dedicated_used: u64,
    /// a compute-only adapter (NPU), not a graphics card
    pub npu: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct SysCounts {
    pub processes: Option<u32>,
    pub threads: Option<u32>,
    pub handles: Option<u32>,
    /// per second; None while nobody looks (`Sampler::rates`)
    pub context_switches: Option<f64>,
    pub system_calls: Option<f64>,
    pub uptime: String,
}

/// What a sample is for: each of these costs extra.
#[derive(Clone, Copy, Debug, Default)]
struct Ask {
    /// the process list, for the monitor page
    procs: bool,
    /// context switches, system calls and waiting threads (`Sampler::rates`)
    rates: bool,
    /// only the background needs this sample (nobody looks): on a PC with a battery the graphics card
    /// libraries are left out, because asking NVML / ADLX wakes a sleeping laptop GPU
    light: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Snapshot {
    pub seconds: u64,
    pub readings: Vec<Reading>,
    pub lps: Vec<LpRow>,
    pub mem: MemBreak,
    pub disks: Vec<DiskIo>,
    pub nets: Vec<NetIo>,
    pub gpus: Vec<nvml::NvLive>,
    /// AMD's cards and APUs (ADLX), then Intel's cards (igcl.rs)
    pub cards: Vec<adlx::CardLive>,
    pub engines: Vec<GpuEngines>,
    pub sys: SysCounts,
    /// refreshed every other second; empty in between (keep the last one)
    pub procs: Option<Vec<procs::Proc>>,
    pub logging: String,
    /// why CSV logging stopped by itself (a write failed: disk full, the file removed …), until the
    /// next start
    pub log_error: String,
    pub probing: bool,
    /// ring-0 sensors: "" when CPU temperature/power work, else the reason they don't
    pub ring0: String,
    /// "ready" / "not_installed" / "need_admin" / "stopped" / "old_version" / "disabled" / "suspended" / "error"
    pub ring0_state: String,
    /// Windows' performance counters give nothing (damaged or disabled): most readings are missing
    pub no_counters: bool,
    /// why motherboard fan speeds are missing ("" when shown or not tried)
    pub fans_note: String,
    /// NVML refused the old driver's copy after a driver swap: NVIDIA cards show only Windows'
    /// counters until RigWise is reopened
    pub nvml_reopen: bool,
    /// why the AMD SMU sensor table is missing on a Ryzen ("" when shown or not tried)
    pub smu_note: String,
    /// seconds for which ring-0 readings have been missing because another program has a bus lock:
    /// shown before and gone for longer than `KEEP_BUSY`, or never opened yet (0 = none are)
    pub bus_busy: u64,
    /// which: "temp" (AMD's CPU temperatures), "smu", "fans" (with the board's temperatures and
    /// voltages), "memory" (the modules' temperatures and voltages)
    pub bus_missing: Vec<&'static str>,
    /// the programs that have those locks, as Windows says (`bus_known`), else the known monitoring
    /// programs that run, one of which presumably has them
    pub bus_holders: Vec<String>,
    pub bus_known: bool,
    /// measuring goes on in the background (setting `background_monitor`)
    pub background: bool,
    /// the parts whose power is measured, and their sum
    pub power: power::Power,
}

// ------------------------------------------------------------------ control

/// One CSV recording. Its columns are fixed by the header, which is written once the first
/// `CSV_SETTLE` samples are in (the measured clocks start a few seconds after the rest, 13900KS);
/// readings that appear after that (a ring-0 sensor that starts working, a GPU waking up, a USB
/// disk plugged in) start the next part file (`…_2.csv`) with every column so far plus the new
/// ones, instead of being dropped.
struct CsvLog {
    /// only the readings in watts
    power: bool,
    /// the first part's path; later parts add `_2`, `_3` … before `.csv`
    first: PathBuf,
    part: u32,
    path: PathBuf,
    file: File,
    cols: Vec<String>,
    /// header text per key, kept for the columns of later parts
    names: HashMap<String, String>,
    /// samples before the header is written: (time, readings)
    early: Vec<(String, Vec<Reading>)>,
}

const CSV_SETTLE: usize = 5;

impl CsvLog {
    fn new(path: PathBuf, file: File, power: bool) -> CsvLog {
        CsvLog { power, first: path.clone(), part: 1, path, file, cols: vec![], names: HashMap::new(), early: vec![] }
    }

    fn part_path(first: &Path, part: u32) -> PathBuf {
        if part <= 1 {
            return first.to_path_buf();
        }
        let stem = first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        first.with_file_name(format!("{stem}_{part}.csv"))
    }

    /// Note the keys and header texts of one sample; true when one wasn't a column yet.
    fn learn(&mut self, readings: &[Reading]) -> bool {
        let mut new = false;
        for x in readings {
            if !self.cols.contains(&x.key) {
                self.cols.push(x.key.clone());
                new = true;
            }
            self.names.entry(x.key.clone()).or_insert_with(|| csv_cell(&format!("{} {}{}", x.group, x.label, if x.unit.is_empty() { String::new() } else { format!(" ({})", x.unit) })));
        }
        new
    }

    fn header(&mut self) -> std::io::Result<()> {
        let head: Vec<String> = std::iter::once(tr!("时间")).chain(self.cols.iter().map(|k| self.names.get(k).cloned().unwrap_or_default())).collect();
        self.file.write_all("\u{feff}".as_bytes())?;
        writeln!(self.file, "{}", head.join(","))
    }

    fn row(&mut self, time: &str, readings: &[Reading]) -> std::io::Result<()> {
        let mut row = vec![time.to_string()];
        for k in self.cols.iter() {
            row.push(readings.iter().find(|x| &x.key == k && x.value.is_finite()).map(|x| format!("{:.2}", x.value)).unwrap_or_default());
        }
        writeln!(self.file, "{}", row.join(","))
    }

    /// The header from the samples gathered so far, then those samples.
    fn settle(&mut self) -> std::io::Result<()> {
        let early = std::mem::take(&mut self.early);
        for (_, r) in &early {
            self.learn(r);
        }
        self.header()?;
        for (t, r) in &early {
            self.row(t, r)?;
        }
        Ok(())
    }

    /// Write one sample taken at `time`; a new part when it has readings the header doesn't.
    fn write(&mut self, time: &str, readings: &[Reading]) -> std::io::Result<()> {
        let watts: Vec<Reading>;
        let readings = if self.power {
            watts = readings.iter().filter(|r| r.unit == "W").cloned().collect();
            if watts.is_empty() {
                return Ok(());
            }
            &watts
        } else {
            readings
        };
        if self.cols.is_empty() {
            self.early.push((time.to_string(), readings.to_vec()));
            return if self.early.len() >= CSV_SETTLE { self.settle() } else { Ok(()) };
        }
        if self.learn(readings) {
            self.part += 1;
            let path = Self::part_path(&self.first, self.part);
            self.file = File::create(&path)?;
            util::log(&format!("sensor log: new readings appeared, continuing in {}", path.display()));
            self.path = path;
            self.header()?;
        }
        self.row(time, readings)
    }

    /// Write the samples still held (stopped before the header) and put the file on disk. Called
    /// when the recording stops and when the app exits, whose statics are never dropped (0.8.18
    /// review: the first seconds of a recording were lost on exit, and a failed write went
    /// unnoticed).
    fn finish(&mut self) -> std::io::Result<()> {
        if !self.early.is_empty() {
            self.settle()?;
        }
        self.file.sync_data()
    }
}

impl Drop for CsvLog {
    /// Stopped before the header was written: the samples so far still go into the file.
    fn drop(&mut self) {
        if !self.early.is_empty() {
            let _ = self.settle();
        }
    }
}

#[derive(Default)]
struct Ctl {
    running: bool,
    /// the monitor page is open, whether or not its window can be seen
    want: bool,
    /// the main window is on screen: not hidden to the tray, not minimized, not on another virtual
    /// desktop (`run` looks once a second)
    shown: bool,
    /// other windows cover all of it: a full-screen game on the same screen
    covered: bool,
    holds: u32,
    log: Option<CsvLog>,
    log_error: String,
    reset: bool,
    probe: bool,
    /// publish readings in shared memory (setting `shared_memory`)
    shared: bool,
    /// keep measuring while nothing looks (setting `background_monitor`), so min / max / average
    /// and the history cover the time the window was closed to the tray
    background: bool,
    /// the tray's hover panel is on screen: send it every sample
    flyout: bool,
    /// the hover panel was shown lately: keep sampling until then, so the next hover is instant
    peek_until: Option<Instant>,
}

impl Ctl {
    /// A recording or a stress test goes on, whatever the window does.
    fn recording(&self) -> bool {
        self.log.is_some() || self.holds > 0
    }

    /// The monitor page is on screen.
    fn page(&self) -> bool {
        self.want && self.shown
    }

    /// Somebody looks at or records the readings (not just the shared memory in the background).
    fn watched(&self) -> bool {
        self.page() || self.recording()
    }

    /// Measure the real clocks, which keeps each core busy for some 7 ms at raised priority. Only for
    /// a page somebody can see, a recording (it has columns for them) or a stress test: until 0.8.28
    /// it went on while the window was minimized or behind a game, about 60 ms every second on a
    /// 24-core CPU, and a frame at 144 fps lasts 6.9 ms.
    fn probing(&self) -> bool {
        self.probe && ((self.page() && !self.covered) || self.recording())
    }

    /// Anything at all needs samples. An open monitor page does even when its window is minimized:
    /// `run` finds out here that it is back.
    fn needed(&self) -> bool {
        self.want || self.recording() || self.shared || self.background || self.flyout || self.peek_until.is_some_and(|t| Instant::now() < t)
    }
}

static CTL: Mutex<Option<Ctl>> = Mutex::new(None);

fn ctl<R>(f: impl FnOnce(&mut Ctl) -> R) -> R {
    let mut g = CTL.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(|| Ctl { probe: true, ..Default::default() }))
}

/// The monitor page wants samples (until `stop`).
pub fn start(app: &AppHandle) {
    ctl(|c| (c.want, c.shown, c.covered) = (true, true, false));
    ensure_running(app);
}

/// Spawn the sampler thread if it isn't running; it quits by itself once nobody wants it.
fn ensure_running(app: &AppHandle) {
    // after a start that ended in a blue screen nothing is read until the user says so
    if crate::startup_guard::holding() {
        return;
    }
    if ctl(|c| !std::mem::replace(&mut c.running, true)) {
        let app = app.clone();
        std::thread::spawn(move || run(app));
    }
}

pub fn stop() {
    ctl(|c| c.want = false);
}

/// Keep sampling while something else needs it (a stress test).
pub fn hold(app: &AppHandle, on: bool) {
    ctl(|c| {
        if on {
            c.holds += 1;
        } else {
            c.holds = c.holds.saturating_sub(1);
        }
    });
    if on {
        ensure_running(app);
    }
}

pub fn reset() {
    ctl(|c| c.reset = true);
}

/// Turn the shared memory for other programs on or off (keeps the sampler running while on).
pub fn set_shared(app: &AppHandle, on: bool) {
    ctl(|c| c.shared = on);
    if on {
        ensure_running(app);
    } else {
        sharedmem::set_status(|s| *s = sharedmem::Status::default());
    }
}

/// Measure in the background (setting `background_monitor`) or only while something looks.
pub fn set_background(app: &AppHandle, on: bool) {
    if ctl(|c| std::mem::replace(&mut c.background, on)) != on {
        util::log(&if on { tr!("后台监测：已开启") } else { tr!("后台监测：已关闭") });
    }
    if on {
        ensure_running(app);
    }
}

/// The tray's hover panel appeared or went away. Sampling goes on for a minute after it closed,
/// so hovering again shows current numbers at once.
pub fn set_flyout(app: &AppHandle, visible: bool) {
    ctl(|c| {
        c.flyout = visible;
        c.peek_until = Some(Instant::now() + Duration::from_secs(60));
    });
    if visible {
        ensure_running(app);
    }
}

/// Turn the live clock measurement on or off; returns the previous setting.
pub fn set_probe(on: bool) -> bool {
    ctl(|c| std::mem::replace(&mut c.probe, on))
}

/// The app is quitting: a running recording writes what it still holds.
pub fn finish_log() {
    if let Some(mut log) = ctl(|c| c.log.take()) {
        if let Err(e) = log.finish() {
            util::log(&tr!("记录已停止，但最后的数据没能写进 {file}：{e}", file = log.path.display(), e));
        }
    }
}

/// Start (the file's path) or stop logging to CSV; `power`: only the readings in watts.
pub fn set_logging(app: &AppHandle, on: bool, power: bool) -> Result<String, String> {
    if !on {
        // taken out of the lock before the file is written
        let Some(mut log) = ctl(|c| c.log.take()) else { return Ok(String::new()) };
        let path = log.path.to_string_lossy().to_string();
        return log.finish().map(|_| path.clone()).map_err(|e| tr!("记录已停止，但最后的数据没能写进 {file}：{e}", file = path, e));
    }
    let dir = util::sub_dir("sensor-logs");
    // the file name in the window's language: no path separators or other characters Windows refuses
    let stem: String = if power { tr!("功率记录") } else { tr!("监控记录") }.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let path = dir.join(format!("{stem}_{}.csv", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    let file = File::create(&path).map_err(|e| tr!("创建记录文件失败：{e}", e))?;
    ctl(|c| {
        c.log = Some(CsvLog::new(path.clone(), file, power));
        c.log_error.clear();
    });
    start(app);
    Ok(path.to_string_lossy().to_string())
}

// ------------------------------------------------------------------ ring-0 sensors (PawnIO)

/// Note for CPU temperature readings (the number itself is in `Reading::throttle`).
fn tj_note(tjmax: f64, tcc: f64) -> String {
    if tcc > 0.0 {
        tr!("降频点 {t:.0} °C（TjMax {tjmax:.0} °C，BIOS 设了提前 {tcc:.0} °C）", t = tjmax - tcc, tjmax, tcc)
    } else {
        tr!("降频点 {tjmax:.0} °C（TjMax）", tjmax)
    }
}

/// Attach the throttle temperature to the reading just pushed (if it is `key`).
fn set_throttle(r: &mut [Reading], key: &str, t: Option<f64>) {
    if let Some(x) = r.last_mut().filter(|x| x.key == key) {
        x.throttle = t;
    }
}

static RELEASE: AtomicBool = AtomicBool::new(false);

/// The newest sample (without the process list), for the tray's tooltip and hover panel.
static LATEST: Mutex<Option<(Snapshot, Instant)>> = Mutex::new(None);

/// The sample from the last few seconds, if the sampler is running.
/// Memory in use the way Task Manager counts it (total − available − modified), read now:
/// (in use, total) in bytes. GlobalMemoryStatusEx's load also counts modified pages not yet
/// written out: on the 13900KS (2026-12-18) the hardware page said 76 % from that, read at start
/// while the scans ran, and never changed, while Task Manager showed 22.0 / 31.7 GB (69 %).
pub fn memory_now() -> Option<(u64, u64)> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut q = pdh::Query::new()?;
    if !q.add("avail", r"\Memory\Available Bytes") || !q.add("modified", r"\Memory\Modified Page List Bytes") || !q.collect() {
        return None;
    }
    let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut st) }.ok()?;
    let total = st.ullTotalPhys;
    let in_use = total.saturating_sub(q.value("avail")? as u64).saturating_sub(q.value("modified")? as u64);
    (total > 0).then_some((in_use, total))
}

/// Whole-machine CPU busy share since the previous call (GetSystemTimes; kernel time includes idle).
/// Works without Windows' performance counters.
#[derive(Default)]
pub(crate) struct CpuLoad(Option<(u64, u64)>);

impl CpuLoad {
    pub(crate) fn next(&mut self) -> Option<f64> {
        use windows::Win32::Foundation::FILETIME;
        let ticks = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { windows::Win32::System::Threading::GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let (idle, total) = (ticks(idle), ticks(kernel) + ticks(user));
        let prev = self.0.replace((idle, total));
        let (i0, t0) = prev?;
        let dt = total.saturating_sub(t0);
        (dt > 0).then(|| (1.0 - idle.saturating_sub(i0) as f64 / dt as f64).clamp(0.0, 1.0) * 100.0)
    }
}

pub fn latest() -> Option<Snapshot> {
    LATEST.lock().ok()?.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(5)).map(|(s, _)| s.clone())
}

/// The newest sample for a report: when nothing is measuring, the sampler runs a few seconds for it
/// (powers and loads need two samples, the drives' temperatures come a little later).
pub fn sample_for_report(app: &AppHandle) -> Option<Snapshot> {
    let ready = || latest().filter(|s| s.seconds >= REPORT_SECS);
    if let Some(s) = ready() {
        return Some(s);
    }
    hold(app, true);
    let until = Instant::now() + Duration::from_secs(15);
    let mut got = ready();
    while got.is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
        got = ready();
    }
    hold(app, false);
    got.or_else(latest)
}

/// How long the sampler must have run before its sample is complete.
const REPORT_SECS: u64 = 4;

/// CPU temperature from the last few seconds, if the sampler measured one.
pub fn recent_cpu_temp() -> Option<f64> {
    recent(&["cpu_temp", "cpu_tctl"])
}

/// The CPU load of the last sample if it is at most 5 s old: Task Manager's figure (`% Processor
/// Utility`) when Windows has it, else the share of time not idle.
pub fn recent_cpu_load() -> Option<f64> {
    recent(&["cpu_util"]).or_else(|| recent(&["cpu_total"]))
}

/// The power of the parts that can be measured together, in the last sample if it is at most 5 s old.
pub fn recent_power() -> Option<f64> {
    recent(&["pwr_sum"])
}

/// The first of `keys` in the last sample, if that sample is at most 5 s old.
fn recent(keys: &[&str]) -> Option<f64> {
    let l = LATEST.lock().ok()?;
    let (s, _) = l.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(5))?;
    s.readings.iter().find(|r| keys.contains(&r.key.as_str())).map(|r| r.value)
}

// ------------------------------------------------------------------ history (curves)

/// 1-second values kept: the last 10 minutes.
const FINE_SECS: u64 = 600;
/// Two samples less than this apart follow each other: a second between them that no sample started
/// in is no gap in the curve. Longer (a pause, a sample that hung, the PC asleep) stays a gap.
const JOINED_MS: u64 = 1500;
/// 1-minute averages and highs kept: the last 24 hours.
const COARSE_MINS: u64 = 1440;

#[derive(Default)]
struct Series {
    /// (unix second, value)
    fine: std::collections::VecDeque<(u64, f32)>,
    /// when its newest sample was taken, unix ms
    at: u64,
    /// (unix minute, average, highest)
    coarse: std::collections::VecDeque<(u64, f32, f32)>,
    /// the minute being filled: (minute, sum, highest, count)
    acc: Option<(u64, f64, f32, u32)>,
}

static HIST: Mutex<Option<HashMap<String, Series>>> = Mutex::new(None);

/// Readings that get a curve: the headline numbers of the dashboard and the tray panel.
fn kept(key: &str) -> bool {
    let indexed = |prefix: &str, ends: &[&str]| {
        key.strip_prefix(prefix).and_then(|r| r.split_once('_')).is_some_and(|(n, s)| n.parse::<i64>().is_ok() && ends.contains(&s))
    };
    matches!(key, "cpu_util" | "cpu_total" | "cpu_temp" | "cpu_tctl" | "cpu_pwr" | "pwr_sum" | "mem_used" | "bat_pct" | "bat_w")
        || indexed("gpu", &["util", "temp", "pwr", "vram"])
        || indexed("amd", &["util", "temp", "pwr", "tbp", "vram"])
        || indexed("arc", &["util", "temp", "pwr", "tbp", "vram"])
        || indexed("disk", &["act", "r", "w"])
        || key.starts_with("eng_")
        || key.starts_with("npu_")
        || (key.starts_with("net_") && (key.ends_with("_r") || key.ends_with("_s")))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Add one sample's headline readings to the curves. `at` is when the sample was started (unix ms), not
/// when it was done: some samples take 0.3 s longer than others, so with the time after it
/// about one in eight fell into the second of the one before (dropped) and left the next second empty,
/// and the 1-minute curves came back in pieces (9800X3D, 2026-12-24).
fn record(snap: &Snapshot, at: u64) {
    let now = at / 1000;
    let Ok(mut g) = HIST.lock() else { return };
    let h = g.get_or_insert_with(HashMap::new);
    let minute = now / 60;
    for r in snap.readings.iter().filter(|r| kept(&r.key) && r.value.is_finite()) {
        let v = ((r.value * 100.0).round() / 100.0) as f32;
        let s = h.entry(r.key.clone()).or_default();
        // the clock was set back: what lies ahead of it now goes, or nothing would be kept until then.
        // The rest stays: Windows' time sync sets the clock back by a few seconds now and then
        // (13900KS: 8 s, 4 s, 3 s and 5 s in six weeks), which emptied the 24-hour curves
        if s.fine.back().is_some_and(|(t, _)| *t > now + 2) {
            while s.fine.back().is_some_and(|(t, _)| *t >= now) {
                s.fine.pop_back();
            }
            while s.coarse.back().is_some_and(|(m, _, _)| *m >= minute) {
                s.coarse.pop_back();
            }
            if s.acc.is_some_and(|(m, ..)| m > minute) {
                s.acc = None;
            }
        }
        if s.fine.back().is_some_and(|(t, _)| *t >= now) {
            continue;
        }
        // samples start a little more than a second apart, so now and then one skips a second: what it
        // measured since the one before covers that second too
        if s.fine.back().is_some_and(|(t, _)| *t + 2 == now) && at.checked_sub(s.at).is_some_and(|d| d < JOINED_MS) {
            s.fine.push_back((now - 1, v));
        }
        s.fine.push_back((now, v));
        s.at = at;
        while s.fine.front().is_some_and(|(t, _)| t + FINE_SECS <= now) {
            s.fine.pop_front();
        }
        match &mut s.acc {
            Some((m, sum, hi, n)) if *m == minute => {
                *sum += v as f64;
                *hi = hi.max(v);
                *n += 1;
            }
            acc => {
                if let Some((m, sum, hi, n)) = acc.take() {
                    s.coarse.push_back((m, ((sum / n as f64 * 100.0).round() / 100.0) as f32, hi));
                }
                *acc = Some((minute, v as f64, v, 1));
            }
        }
        while s.coarse.front().is_some_and(|(m, _, _)| m + COARSE_MINS <= minute) {
            s.coarse.pop_front();
        }
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct History {
    /// unix time of the newest slot's start
    pub now: u64,
    /// seconds per slot: 1 (up to 10 minutes back) or 60
    pub step: u64,
    /// per reading: one value per slot, oldest first (null = nothing measured then);
    /// for 60-second slots the average
    pub avg: HashMap<String, Vec<Option<f32>>>,
    /// for 60-second slots: the highest value in each (empty for 1-second slots)
    pub max: HashMap<String, Vec<Option<f32>>>,
}

/// A network adapter's name from its PDH instance name: PDH writes "(" and ")" as "[" and "]"
/// ("Intel[R] Wi-Fi 6 AX201 160MHz" on the 13900KS, "vEthernet [Default Switch]" for Hyper-V's).
/// It also turns "#", "/" and "\" into "_", which can't be told from a real "_" and stays.
fn net_label(instance: &str) -> String {
    instance.replace('[', "(").replace(']', ")")
}

/// What the CPU did over the last 10 minutes of the curves: (average load as Task Manager shows it,
/// average package power in W, minutes covered). None with less than 2 minutes of both readings
/// (the sampler wasn't running, or nothing reads the package power on this PC).
pub fn recent_cpu_power() -> Option<(f64, f64, u64)> {
    cpu_power_from(&history(FINE_SECS, &["cpu_util".into(), "cpu_total".into(), "cpu_pwr".into()]))
}

fn cpu_power_from(h: &History) -> Option<(f64, f64, u64)> {
    let load = h.avg.get("cpu_util").or_else(|| h.avg.get("cpu_total"))?;
    let pwr = h.avg.get("cpu_pwr")?;
    let pairs: Vec<(f64, f64)> = load.iter().zip(pwr).filter_map(|(l, p)| Some((f64::from((*l)?), f64::from((*p)?)))).collect();
    let n = pairs.len();
    (n >= 120).then(|| (pairs.iter().map(|x| x.0).sum::<f64>() / n as f64, pairs.iter().map(|x| x.1).sum::<f64>() / n as f64, (n as u64 + 30) / 60))
}

/// The curves of the last `span` seconds (all headline readings, or only `keys`).
pub fn history(span: u64, keys: &[String]) -> History {
    history_at(unix_now(), span, keys)
}

fn history_at(now: u64, span: u64, keys: &[String]) -> History {
    let Ok(g) = HIST.lock() else { return History::default() };
    let Some(h) = g.as_ref() else { return History { now, step: 1, ..Default::default() } };
    let want = |k: &str| keys.is_empty() || keys.iter().any(|x| x == k);
    let mut out = History { now, ..Default::default() };
    if span <= FINE_SECS {
        out.step = 1;
        // end at the newest sample, not at a second that may not be measured yet: the caller adds
        // the next live samples right after it, without a gap
        if let Some(t) = h.values().filter_map(|s| s.fine.back().map(|x| x.0)).max().filter(|t| *t <= now && t + 3 >= now) {
            out.now = t;
        }
        let now = out.now;
        let n = span.max(2);
        let first = now + 1 - n;
        for (k, s) in h.iter().filter(|(k, _)| want(k)) {
            let mut v = vec![None; n as usize];
            for (t, x) in s.fine.iter().filter(|(t, _)| *t >= first && *t <= now) {
                v[(t - first) as usize] = Some(*x);
            }
            if v.iter().any(|x| x.is_some()) {
                out.avg.insert(k.clone(), v);
            }
        }
    } else {
        out.step = 60;
        let minute = now / 60;
        out.now = minute * 60;
        let n = (span / 60).clamp(2, COARSE_MINS);
        let first = minute + 1 - n;
        for (k, s) in h.iter().filter(|(k, _)| want(k)) {
            let (mut a, mut m) = (vec![None; n as usize], vec![None; n as usize]);
            let partial = s.acc.map(|(mi, sum, hi, c)| (mi, ((sum / c as f64 * 100.0).round() / 100.0) as f32, hi));
            for (mi, avg, hi) in s.coarse.iter().copied().chain(partial) {
                if mi >= first && mi <= minute {
                    a[(mi - first) as usize] = Some(avg);
                    m[(mi - first) as usize] = Some(hi);
                }
            }
            if a.iter().any(|x| x.is_some()) {
                out.avg.insert(k.clone(), a);
                out.max.insert(k.clone(), m);
            }
        }
    }
    out
}

/// Drop every PawnIO module the sampler holds (before the driver is uninstalled or the setting is
/// turned off); they are opened again on the next retry if still possible.
pub fn release_ring0() {
    RELEASE.store(true, Ordering::Relaxed);
}

/// By how much an AMD processor's clocks run above what Windows' counters say, which count from the
/// nominal clock (`freqs`, one per logical processor): MPERF, which they divide by, ticks with the
/// TSC, and that follows a raised bus clock. At 104 MHz the effective clock was 4 % low (9800X3D /
/// X670E Taichi Carrara, 2026-12-24). 1 at the usual 100 MHz (less than 1 MHz off, as the hardware page
/// has it), and where the logical processors have different nominal clocks: which of them the TSC runs
/// at isn't known there.
fn raised_by(freqs: impl Iterator<Item = f64>, tsc_mhz: f64) -> f64 {
    let (lo, hi) = freqs.fold((f64::MAX, 0.0f64), |(lo, hi), f| (lo.min(f), hi.max(f)));
    if hi - lo > 1.0 {
        return 1.0;
    }
    clock::amd_bus(tsc_mhz, hi).filter(|bus| (bus - 100.0).abs() >= 1.0).map_or(1.0, |bus| bus / 100.0)
}

/// The CPU power reading's note: the power limits, made at each sample so it follows the language.
fn pl_note(pl1: Option<f64>, pl2: Option<f64>) -> String {
    let w = |x: Option<f64>| x.map(|v| if v >= 4000.0 { tr!("不限") } else { format!("{v:.0} W") }).unwrap_or("?".into());
    tr!("功耗墙 PL1 {pl1} / PL2 {pl2}", pl1 = w(pl1), pl2 = w(pl2))
}

/// Attempts to open the Super I/O when it fails for a reason that may pass (30 s apart).
const FAN_TRIES: u32 = 6;

/// How long a background try to open a `Part` waits for a lock that another program has before it
/// looks whether anybody still asks for the part, and waits on.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How long the sample that starts the first tries waits for them: with a free bus they take less, and
/// their readings are in it from the start.
const FIRST_WAIT: Duration = Duration::from_millis(400);

type Answer<T, E> = std::sync::mpsc::Receiver<Option<Result<T, E>>>;

/// A part of the ring-0 readings with a bus lock of its own: the fan chip, the memory, the SMU table.
/// It is opened on a thread of its own, because that waits for the lock and then may read for seconds
/// (every byte of each memory stick's SPD). In the sampler it stopped all readings for 5.4–6.9 s at
/// each try while HWiNFO and L-Connect 3 had the locks, and at 30 s from one try to the next none of
/// them met a free lock in 136 s (9800X3D / X670E Taichi Carrara, 2026-12-24).
struct Part<T, E> {
    /// the running try's answer; the `Arc` going away tells it that nobody waits for it any more
    trying: Option<(Answer<T, E>, Arc<()>, Instant)>,
    /// since when another program's lock has kept it closed
    busy: Option<Instant>,
}

impl<T, E> Default for Part<T, E> {
    fn default() -> Self {
        Part { trying: None, busy: None }
    }
}

impl<T: Send + 'static, E: Send + 'static> Part<T, E> {
    /// Try to open it in the background: when it is `due`, or because the last try met a taken lock. A
    /// try after such a one waits for the lock first, holding nothing else, and `open` gets it: given
    /// back and asked for again it goes to the next program in the queue. HWiNFO left the SMBus free for
    /// a second between two holds of 21 s, and with a lock per stick the memory took three of those gaps
    /// (56 and 66 s, 9800X3D / X670E Taichi Carrara, 2026-12-24).
    fn start(&mut self, due: bool, lock: &str, open: impl FnOnce(Option<ring0::BusLock>) -> Result<T, E> + Send + 'static) {
        if self.trying.is_some() || !(due || self.busy.is_some()) {
            return;
        }
        let wait = self.busy.is_some();
        let lock = lock.to_string();
        let asked = Arc::new(());
        let asking = Arc::downgrade(&asked);
        let (tx, rx) = std::sync::mpsc::channel();
        let run = move || {
            let mut held = None;
            while wait && held.is_none() {
                let t = Instant::now();
                held = ring0::BusLock::take(&lock, LOCK_WAIT.as_millis() as u32);
                // nobody asks any more, or it can't be had for another reason than being taken
                if asking.strong_count() == 0 || held.is_none() && t.elapsed() < LOCK_WAIT / 2 {
                    return None;
                }
            }
            if asking.strong_count() == 0 {
                return None;
            }
            let scope = ring0::MissScope::begin();
            let r = open(held);
            // a failure that met a taken lock says nothing about the hardware
            let taken = scope.missed() & ring0::lock_bit(&lock) != 0;
            if taken && r.is_err() { None } else { Some(r) }
        };
        let thread = std::thread::Builder::new().name("ring0-open".into()).spawn(move || {
            let _ = tx.send(run());
        });
        if thread.is_ok() {
            self.trying = Some((rx, asked, Instant::now()));
        }
    }

    /// What the running try brought, a first one waited for until `until`. None: nothing yet, or it met
    /// a taken lock (`busy`); `start` then tries again. `name` and `holders` go into the log.
    fn opened(&mut self, name: &str, until: Instant, holders: impl FnOnce() -> String) -> Option<Result<T, E>> {
        use std::sync::mpsc::RecvTimeoutError;
        let (rx, _, since) = self.trying.as_ref()?;
        let wait = if self.busy.is_some() { Duration::ZERO } else { until.saturating_duration_since(Instant::now()) };
        let got = match rx.recv_timeout(wait) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => return None,
            // it panicked (the log has that): the next try when it is due again
            Err(RecvTimeoutError::Disconnected) => {
                *self = Part::default();
                return None;
            }
        };
        let since = *since;
        self.trying = None;
        if got.is_none() {
            if self.busy.is_none() {
                self.busy = Some(since);
                util::log(&format!("monitor, {name}: another program has the bus lock ({}); it is read once that is free", holders()));
            }
        } else if let Some(t) = self.busy.take() {
            util::log(&format!("monitor, {name}: the bus lock came free after {} s", t.elapsed().as_secs()));
        }
        got
    }
}

#[derive(Default)]
struct Ring0Mon {
    cpu: Option<msr::CpuMon>,
    fans: Option<superio::SuperIo>,
    dimms: Option<spd::DimmTemps>,
    smu: Option<smu::SmuMon>,
    /// Intel chipset temperature
    pch: Option<msr::PchThermal>,
    pch_err: String,
    /// last attempt to open what is still missing
    tried: Option<Instant>,
    /// PL1 / PL2 for the power reading's note (W; None = unknown)
    pl: Option<(Option<f64>, Option<f64>)>,
    /// the language the kept texts (`why`, the `*_err` notes) are in
    lang: &'static str,
    /// TCC activation offset: the CPU throttles this many °C below TjMax
    tcc: f64,
    state: String,
    why: String,
    last_hwm: superio::Sample,
    last_dimms: Vec<(String, String, f64)>,
    last_pmic: Vec<(String, String, spd::PmicVolts)>,
    /// when `last_hwm` / `last_dimms` were read
    hwm_at: Option<Instant>,
    dimms_at: Option<Instant>,
    /// AMD's Tctl, package temperature and CCD temperatures (they need the PCI lock) as last read
    last_temps: Option<(Instant, Option<f64>, Option<f64>, Vec<f64>)>,
    last_smu: Option<(Instant, smu::PmNow)>,
    /// first sample of the current run of samples in which another program held a bus lock
    miss_since: Option<Instant>,
    /// while readings are missing because of a taken lock: the programs that Windows named at the last
    /// `LOOKS` looks
    looks: VecDeque<Vec<String>>,
    /// and the known monitoring programs that run, looked up once when Windows names none
    users: Option<Vec<String>>,
    fan_part: Part<superio::SuperIo, superio::OpenErr>,
    fan_err: String,
    /// failed attempts to open the Super I/O
    fan_tries: u32,
    dimm_part: Part<spd::DimmTemps, String>,
    dimm_err: String,
    smu_part: Part<smu::SmuMon, smu::OpenErr>,
    smu_err: String,
    smu_fails: u32,
    /// failed attempts to open the SMU table for a reason that may pass
    smu_tries: u32,
}

/// How long a ring-0 reading is shown on while another program holds its bus lock. L-Connect 3's
/// service took the ISA lock for 0.2–0.35 s every 3 s on the 9800X3D PC (2026-12-20), longer than the
/// sampler's 200-ms wait, which dropped the fan rows for a second now and then.
const KEEP_BUSY: Duration = Duration::from_secs(5);

fn fresh(at: Option<Instant>) -> bool {
    fresh_for(at, 1)
}

/// `fresh` for a reading taken every `every` samples: its last value is already that old when the
/// lock is found taken (the memory temperatures, read every 5 s, vanished at once otherwise).
fn fresh_for(at: Option<Instant>, every: u64) -> bool {
    at.is_some_and(|t| t.elapsed() < KEEP_BUSY + Duration::from_secs(every.saturating_sub(1)))
}

/// A monitoring program that shares the bus locks, by exe name (lower case, without ".exe"): the name
/// people know it by.
fn known_monitor(exe: &str) -> Option<&'static str> {
    const KNOWN: [(&[&str], &str); 14] = [
        // not "hwinfo": TRCC has a reader of its own by that name (`program_name`)
        (&["hwinfo64", "hwinfo32"], "HWiNFO"),
        (&["aida64"], "AIDA64"),
        (&["librehardwaremonitor"], "LibreHardwareMonitor"),
        (&["openhardwaremonitor"], "Open Hardware Monitor"),
        (&["hwmonitor_x64", "hwmonitor_x32", "hwmonitor", "hwmonitorpro_x64", "hwmonitorpro"], "HWMonitor"),
        (&["cpuz_x64", "cpuz_x32", "cpuz"], "CPU-Z"),
        (&["zentimings"], "ZenTimings"),
        (&["fancontrol"], "FanControl"),
        (&["siv64x", "siv32x"], "SIV"),
        (&["argusmonitor"], "Argus Monitor"),
        (&["l-connect-service"], "L-Connect 3"),
        (&["rzdllservice"], "Razer Synapse"),
        // had the PCI lock in 40 % of 493 looks, 0.36 s at a time (9800X3D / X870E Taichi OCF, 2026-12-24)
        (&["cc_engine_x64"], "MSI Center"),
        // the app of a CPU cooler's pump-head screen (Shenzhen YIZHIHUI; USB 1D6B:0112 "CP3 USB
        // Device") loads HWiNFO 8.33's library; on the 13900KS (2026-12-21) HWiNFO warned at its
        // start that CP3.exe held the SMBus lock ("OSMB Lock") for too long
        (&["cp3"], "CP3"),
    ];
    KNOWN.iter().find(|(names, _)| names.contains(&exe)).map(|(_, name)| *name)
}

/// The known monitoring programs among the running ones (`procs::exe_names`), each named once: for when
/// Windows doesn't say which process has a lock.
fn bus_users(exes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = exes.iter().filter_map(|e| known_monitor(e)).map(str::to_string).collect();
    out.sort();
    out.dedup();
    out
}

/// What to call the program at `path`: the name people know a monitor by, else its file name, which
/// Task Manager shows too ("AacKingstonDramHal_x64.exe"), with the folder of the whole program where
/// that says more. Thermalright's TRCC comes with a `C:\Program Files\TRCCCAP\HWINFO.exe`: called
/// "HWiNFO", it sent people to a program that wasn't open (9800X3D / X870E Taichi OCF, 2026-12-24).
fn program_name(path: &str) -> Option<String> {
    let mut dirs: Vec<&str> = path.split('\\').filter(|p| !p.is_empty()).collect();
    let file = dirs.pop()?;
    let exe = file.to_lowercase();
    let stem = exe.strip_suffix(".exe").unwrap_or(&exe);
    if let Some(name) = known_monitor(stem) {
        return Some(name.into());
    }
    // below Program Files and the like, else below the drive
    const SHARED: [&str; 6] = ["program files", "program files (x86)", "programdata", "local", "roaming", "programs"];
    let at = dirs.iter().rposition(|d| SHARED.contains(&d.to_lowercase().as_str())).map_or(1, |i| i + 1);
    let plain = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let own = plain(stem);
    let folder = dirs.get(at).filter(|d| {
        let d = plain(d);
        !["windows", "users", "windowsapps"].contains(&d.as_str()) && !own.contains(&d) && !d.contains(&own)
    });
    Some(folder.map_or(file.to_string(), |f| format!("{file} ({f})")))
}

/// The other programs that have the bus locks `bits` (`ring0::MISSED_*`) at this moment, each named once.
fn bus_holders(bits: u8) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for lock in [ring0::LOCK_PCI, ring0::LOCK_ISA, ring0::LOCK_SMBUS] {
        if bits & ring0::lock_bit(lock) == 0 {
            continue;
        }
        let pid = ring0::lock_holder(lock).filter(|p| *p != std::process::id());
        if let Some(name) = pid.and_then(|p| program_name(&procs::image_path(p))).filter(|n| !out.contains(n)) {
            out.push(name);
        }
    }
    out
}

/// How many looks at who has the locks count for the page's note: one a sample, only those that found
/// somebody.
const LOOKS: usize = 10;

/// The programs that had the locks in at least a third of these looks. Two that block each other both
/// did; one that takes a lock for a moment once it came free didn't, and isn't named for all the time
/// before: ASUS Info Hub stood there for a second after another program had kept the SMBus lock for 23 s
/// (9800X3D / X670E EXTREME, 2026-12-24).
fn had_the_locks(looks: &VecDeque<Vec<String>>) -> Vec<String> {
    let mut names: Vec<&String> = looks.iter().flatten().collect();
    names.sort();
    names.dedup();
    let often: Vec<String> = names.iter().filter(|n| looks.iter().filter(|l| l.contains(n)).count() * 3 >= looks.len()).map(|n| n.to_string()).collect();
    if often.is_empty() { names.into_iter().cloned().collect() } else { often }
}

/// How long readings must have been missing before the page says so. At a start beside another monitor
/// the memory's sensors often meet one of its short reads and open a second later: the note was up for
/// just that second (9800X3D / X870E Taichi OCF, 2026-12-24).
const TELL_AFTER: Duration = Duration::from_secs(3);

/// The bus lock (`ring0::MISSED_*`) behind each entry of `Snapshot::bus_missing`.
fn lock_of(missing: &str) -> u8 {
    match missing {
        "fans" => ring0::MISSED_ISA,
        "memory" => ring0::MISSED_SMBUS,
        _ => ring0::MISSED_PCI, // "temp", "smu"
    }
}

impl Ring0Mon {
    /// AMD's Tctl and CCD temperatures go through the PCI lock: while another program holds it, show
    /// the last reading for up to `KEEP_BUSY` instead of dropping the rows.
    fn keep_temps(&mut self, c: &mut msr::CpuNow, missed: u8) {
        if c.tctl.is_some() || c.package_temp.is_some() {
            self.last_temps = Some((Instant::now(), c.tctl, c.package_temp, c.ccds.clone()));
        } else if missed & ring0::MISSED_PCI != 0 {
            if let Some((_, tctl, pkg, ccds)) = self.last_temps.as_ref().filter(|x| fresh(Some(x.0))) {
                c.tctl = *tctl;
                c.package_temp = *pkg;
                c.ccds = ccds.clone();
            }
        }
    }

    /// A read failed. Another tool holding the PCI bus is normal now and then; five failures in a row
    /// (driver gone, module unloaded) drop the monitor so the next refresh opens it again.
    fn smu_err_once(&mut self, e: &str) {
        self.smu_fails += 1;
        if self.smu_fails >= 5 {
            util::log(&tr!("SMU 传感器表：{e}", e));
            self.smu = None;
            self.smu_fails = 0;
        }
    }

    fn refresh(&mut self) {
        if RELEASE.swap(false, Ordering::Relaxed) {
            *self = Ring0Mon::default();
        }
        // the texts kept from earlier refreshes are in the language of that moment; after a
        // language switch (the window reloads, this thread runs on) find them again
        let lang = crate::i18n::current();
        if self.lang != lang {
            if !self.lang.is_empty() {
                for e in [&mut self.fan_err, &mut self.dimm_err, &mut self.pch_err, &mut self.smu_err, &mut self.why] {
                    e.clear();
                }
                self.tried = None;
                self.fan_tries = 0;
                self.smu_tries = 0;
            }
            self.lang = lang;
        }
        if ring0::suspended().is_some() {
            if self.holds() {
                *self = Ring0Mon::default();
            }
            self.state = "suspended".into();
            self.why = tr!("上次使用时电脑没有正常关机，这次先关闭了底层读取。确认没问题后可以在设置页重新开启。");
            return;
        }
        if !ring0::enabled() {
            if self.holds() {
                *self = Ring0Mon::default();
            }
            self.state = "disabled".into();
            self.why = tr!("已在设置里关闭底层驱动功能");
            return;
        }
        crate::startup_guard::step("pawnio");
        let complete = self.cpu.is_some()
            && (self.fans.is_some() || !self.fan_err.is_empty())
            && (self.dimms.is_some() || !self.dimm_err.is_empty())
            && (self.smu.is_some() || !self.smu_err.is_empty())
            && (self.pch.is_some() || !self.pch_err.is_empty());
        if complete {
            return;
        }
        // every 30 s what is still missing is looked at again; a part that another program's lock keeps
        // closed doesn't wait for that
        let due = self.tried.is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if due {
            self.tried = Some(Instant::now());
            let st = ring0::status();
            if st.state != "ready" {
                self.why = st.message;
            }
            self.state = st.state;
        }
        // "error": the driver is ready, only the processor's registers couldn't be read (below)
        if !matches!(self.state.as_str(), "ready" | "error") {
            return;
        }
        if due && self.cpu.is_none() {
            match msr::CpuMon::new() {
                Ok(c) => {
                    self.cpu = Some(c);
                    self.why.clear();
                    if let Ok(p) = msr::power_info() {
                        self.pl = Some((p.pl1, p.pl2));
                        self.tcc = p.tcc_offset.unwrap_or(0) as f64;
                    }
                }
                Err(e) => {
                    self.state = "error".into();
                    self.why = e;
                }
            }
        }
        if due && self.pch.is_none() && self.pch_err.is_empty() {
            match msr::PchThermal::open() {
                Ok(p) => self.pch = Some(p),
                Err(e) => {
                    if e != "-" {
                        util::log(&tr!("芯片组温度：{e}", e));
                    }
                    self.pch_err = e;
                }
            }
        }
        if due && self.smu.is_none() && self.smu_err.is_empty() {
            if msr::ident().0 != msr::Vendor::Amd {
                self.smu_err = "-".into(); // Intel: there is no SMU table, nothing to say
            } else if !crate::settings::load().smu_sensors {
                self.smu_err = tr!("没有打开（设置 → 底层驱动 → 读取 AMD SMU 传感器表）");
            }
        }
        self.open_parts(due);
    }

    /// The fan chip, the memory's sensors and the SMU table, each opened in the background (`Part`).
    fn open_parts(&mut self, due: bool) {
        let (fans, dimms, smu) = (
            self.fans.is_none() && self.fan_err.is_empty(),
            self.dimms.is_none() && self.dimm_err.is_empty(),
            self.smu.is_none() && self.smu_err.is_empty(),
        );
        // each needs its own lock only: whoever holds one never waits for another (docs/notes/ring0.md)
        if fans {
            self.fan_part.start(due, ring0::LOCK_ISA, |_held| superio::SuperIo::open_whole());
        }
        if dimms {
            self.dimm_part.start(due, ring0::LOCK_SMBUS, spd::DimmTemps::open);
        }
        if smu {
            self.smu_part.start(due, ring0::LOCK_PCI, |_held| smu::SmuMon::open());
        }
        let until = Instant::now() + if due { FIRST_WAIT } else { Duration::ZERO };
        let who = |bit: u8| move || Some(bus_holders(bit).join(", ")).filter(|n| !n.is_empty()).unwrap_or("Windows names none".into());
        match self.fan_part.opened("fans", until, who(ring0::MISSED_ISA)) {
            None => {}
            Some(Ok(f)) => {
                if self.fan_tries > 0 {
                    util::log(&tr!("风扇转速：第 {n} 次尝试读到了 {chip}", n = self.fan_tries + 1, chip = f.chip));
                }
                self.fans = Some(f);
            }
            // another monitor starting at the same moment (HWiNFO, the board maker's tool) can switch
            // the chip's bank: try again when it is due (30 s)
            Some(Err(e)) if e.transient && self.fan_tries + 1 < FAN_TRIES => {
                self.fan_tries += 1;
                if self.fan_tries == 1 {
                    util::log(&tr!("风扇转速：{e}（30 秒后再试）", e = e.text));
                }
            }
            Some(Err(e)) => {
                util::log(&tr!("风扇转速：{e}", e = e.text));
                self.fan_err = e.text;
            }
        }
        match self.dimm_part.opened("memory", until, who(ring0::MISSED_SMBUS)) {
            None => {}
            Some(Ok(d)) => self.dimms = Some(d),
            Some(Err(e)) => {
                util::log(&tr!("内存温度：{e}", e));
                self.dimm_err = e;
            }
        }
        match self.smu_part.opened("SMU table", until, who(ring0::MISSED_PCI)) {
            None => {}
            Some(Ok(m)) => {
                if self.smu_tries > 0 {
                    util::log(&tr!("SMU 传感器表：第 {n} 次尝试打开成功", n = self.smu_tries + 1));
                }
                self.smu = Some(m);
            }
            // the PCI lock couldn't be had for another reason than being taken: again when it is due
            Some(Err(e)) if e.busy => {}
            // a request the SMU refused this time: the same
            Some(Err(e)) if e.retry && self.smu_tries + 1 < FAN_TRIES => {
                self.smu_tries += 1;
                if self.smu_tries == 1 {
                    util::log(&tr!("SMU 传感器表：{e}（30 秒后再试）", e = e.text));
                }
            }
            Some(Err(e)) => {
                util::log(&tr!("SMU 传感器表：{e}", e = e.text));
                self.smu_err = e.text;
            }
        }
    }

    /// Something is open, being opened or waited for.
    fn holds(&self) -> bool {
        self.cpu.is_some()
            || self.pch.is_some()
            || self.fans.is_some()
            || self.dimms.is_some()
            || self.smu.is_some()
            || self.fan_part.trying.is_some()
            || self.dimm_part.trying.is_some()
            || self.smu_part.trying.is_some()
            || !self.kept_closed().is_empty()
    }

    /// The parts that another program's lock has kept closed until now, as `Snapshot::bus_missing`
    /// names them, and since when.
    fn kept_closed(&self) -> Vec<(&'static str, Instant)> {
        [("smu", self.smu_part.busy), ("fans", self.fan_part.busy), ("memory", self.dimm_part.busy)].into_iter().filter_map(|(n, t)| Some((n, t?))).collect()
    }

    /// Tell the page which readings are missing because of taken bus locks (`gone`: ones shown before
    /// that this sample left out), since when, and who has the locks.
    fn tell_missing(&mut self, snap: &mut Snapshot, gone: Vec<&'static str>) {
        let mut since = self.miss_since.filter(|_| !gone.is_empty());
        snap.bus_missing = gone;
        for (what, t) in self.kept_closed() {
            snap.bus_missing.push(what);
            since = Some(since.map_or(t, |s| s.min(t)));
        }
        let Some(since) = since else {
            self.looks.clear();
            self.users = None;
            return;
        };
        // nobody may have them at this very moment (between two of its reads)
        let now = bus_holders(snap.bus_missing.iter().fold(0, |b, m| b | lock_of(m)));
        if !now.is_empty() {
            self.looks.push_back(now);
            if self.looks.len() > LOOKS {
                self.looks.pop_front();
            }
        }
        if since.elapsed() < TELL_AFTER {
            snap.bus_missing.clear();
            return;
        }
        snap.bus_busy = since.elapsed().as_secs();
        snap.bus_known = !self.looks.is_empty();
        snap.bus_holders = if snap.bus_known { had_the_locks(&self.looks) } else { self.users.get_or_insert_with(|| bus_users(&procs::exe_names())).clone() };
    }
}

// ------------------------------------------------------------------ sampler

#[derive(Default, Clone, Copy)]
struct Stat {
    min: f64,
    max: f64,
    sum: f64,
    n: u64,
}

struct Sampler {
    q: Option<pdh::Query>,
    qg: Option<pdh::Query>,
    /// open while somebody wants these counters, see `rates()`
    rates: Option<pdh::Query>,
    tracker: procs::Tracker,
    stats: HashMap<String, Stat>,
    lps: Vec<clock::Lp>,
    /// L3 caches (CCDs on Ryzen) and their logical processors
    l3: Vec<crate::hw::L3Domain>,
    amd: bool,
    clocks: Arc<Mutex<HashMap<u32, u32>>>,
    disk_models: HashMap<i64, String>,
    /// the disks the counters had when `disk_models` was read (None: not compared yet)
    disks_seen: Option<Vec<i64>>,
    disk_temps: HashMap<i64, (Option<i64>, Vec<disk::TempSensor>)>,
    adapters: Vec<(String, String, bool)>, // (luid key, name, npu)
    /// how the counters' adapters differed from `adapters` when it was read, and when that was
    adapters_diff: Option<(Vec<String>, Vec<String>)>,
    adapters_at: Instant,
    tick: u64,
    start: Instant,
    last_engines: Vec<GpuEngines>,
    r0: Ring0Mon,
    /// ASUS / GIGABYTE laptop fans (embedded controller, read through the maker's WMI interface,
    /// no PawnIO)
    laptop_fans: Option<LaptopFans>,
    laptop_fans_tried: bool,
    last_laptop_fans: Vec<(&'static str, u32)>,
    /// ACPI thermal zones that have read something other than the firmware placeholder (`TZ_PLACEHOLDER`)
    tz_live: std::collections::HashSet<String>,
    /// a laptop or tablet (long-term battery)
    battery: bool,
    cpu_load: CpuLoad,
    no_counters_logged: bool,
    /// battery driver readings (battery.rs), refreshed every other second
    last_batteries: Vec<crate::battery::Battery>,
    /// the graphics energy counter has moved: integrated graphics switched off in the BIOS keep it at 0
    /// (13900KS with its UHD 770 off), and then there is no 核显功耗 row
    gt_seen: bool,
    power: power::Meter,
}

/// Laptop fans that the maker's firmware reports through WMI: their tachometers sit in the
/// embedded controller, which superio.rs can't read.
enum LaptopFans {
    Asus(asusfan::AsusFans),
    Gigabyte(gbtfan::GbtFans),
}

impl LaptopFans {
    fn open() -> Option<LaptopFans> {
        if let Ok(f) = asusfan::AsusFans::open() {
            util::log(&tr!("风扇转速：通过华硕笔记本的 WMI 接口读取 {n} 个风扇", n = f.count()));
            return Some(LaptopFans::Asus(f));
        }
        if let Ok(f) = gbtfan::GbtFans::open() {
            util::log(&tr!("风扇转速：通过技嘉笔记本的 WMI 接口读取 {n} 个风扇", n = f.count()));
            return Some(LaptopFans::Gigabyte(f));
        }
        None
    }

    fn read(&self) -> Vec<(&'static str, u32)> {
        match self {
            LaptopFans::Asus(f) => f.read(),
            LaptopFans::Gigabyte(f) => f.read(),
        }
    }

    fn chip(&self) -> &'static str {
        match self {
            LaptopFans::Asus(_) => "ASUS EC",
            LaptopFans::Gigabyte(_) => "GIGABYTE EC",
        }
    }

    fn label(id: &str) -> String {
        match id {
            "GBT_1" => tr!("风扇 {n}", n = 1),
            "GBT_2" => tr!("风扇 {n}", n = 2),
            _ => asusfan::fan_label(id),
        }
    }
}

/// Windows and the vendor libraries sometimes spell the same card differently ("Radeon(TM)").
fn same_gpu(a: &str, b: &str) -> bool {
    let k = |s: &str| {
        let s = s.replace("(TM)", "").replace("(tm)", "").replace("(R)", "").replace(['™', '®'], "");
        s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    };
    k(a) == k(b)
}

/// Graphics cards (DXGI) and NPUs (compute-only adapters, which DXGI leaves out), keyed the way
/// the "GPU Engine" counter instances name them.
fn adapters() -> Vec<(String, String, bool)> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut out: Vec<(String, String, bool)> = vec![];
    let mut buses = vec![];
    if let Ok(f) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut i = 0;
        while let Ok(a) = unsafe { f.EnumAdapters1(i) } {
            i += 1;
            let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
            if d.Flags & 2 != 0 {
                continue;
            }
            let key = format!("0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart);
            if out.iter().any(|x| x.0 == key) || crate::accel::virtual_display(d.AdapterLuid) {
                continue;
            }
            let name = String::from_utf16_lossy(&d.Description).trim_matches(char::from(0)).trim().to_string();
            out.push((key, name, false));
            buses.push(crate::accel::pci_bus(d.AdapterLuid));
        }
    }
    let mut cards: Vec<(String, Option<u32>)> = out.iter().map(|x| x.1.clone()).zip(buses).collect();
    let mirror = crate::hw::mirrors(&cards);
    let (mut a, mut b) = (mirror.iter(), mirror.iter());
    out.retain(|_| a.next() != Some(&true));
    cards.retain(|_| b.next() != Some(&true));
    // identical cards numbered " #1", " #2" … like NVML's and the hardware page's names
    let names = crate::hw::number_twins(&cards);
    for (x, n) in out.iter_mut().zip(names) {
        x.1 = n;
    }
    for a in crate::accel::compute_only() {
        if !out.iter().any(|x| x.0 == a.luid) {
            out.push((a.luid, a.name, true));
        }
    }
    out
}

/// Each physical disk's model by its number, as the "PhysicalDisk" counters name them.
fn disk_models() -> HashMap<i64, String> {
    let Ok(w) = system::wmi() else { return HashMap::new() };
    system::wmi_rows(&w, "SELECT Index, Model FROM Win32_DiskDrive").iter().filter_map(|r| Some((system::var_str(r.get("Index")).parse::<i64>().ok()?, system::var_str(r.get("Model"))))).collect()
}

/// How soon the adapter list may be read again.
const ADAPTERS_AGAIN: Duration = Duration::from_secs(5);

/// The adapters of `list` that Windows' GPU counters don't have, and the counters' that `list`
/// doesn't. Some difference is normal (the software renderer is never listed); a change of it means
/// that an adapter came, went or got a new LUID.
fn adapter_diff(list: &[(String, String, bool)], present: &std::collections::BTreeSet<&str>) -> (Vec<String>, Vec<String>) {
    let mut gone: Vec<String> = list.iter().filter(|a| !present.contains(a.0.as_str())).map(|a| a.0.clone()).collect();
    gone.sort();
    let new = present.iter().filter(|p| !list.iter().any(|a| a.0 == **p)).map(|p| p.to_string()).collect();
    (gone, new)
}

/// Only the engines people recognise; the rest (security, JPEG, optical flow …) are left out.
/// NVIDIA and Intel write "VideoDecode", "Compute_0"; AMD writes "Video Codec 0", "Compute 1",
/// "High Priority 3D".
fn engine_name(t: &str) -> Option<String> {
    let t = t.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == ' ');
    let t = t.strip_prefix("High Priority ").unwrap_or(t);
    Some(match t {
        "3D" | "Graphics" => tr!("3D 渲染"),
        "Copy" => tr!("复制"),
        "VideoDecode" => tr!("视频解码"),
        "VideoEncode" => tr!("视频编码"),
        "Video Codec" => tr!("视频编解码"),
        "VideoProcessing" => tr!("视频处理"),
        "Compute" | "Cuda" => tr!("计算"),
        _ => return None,
    })
}

#[derive(Debug, PartialEq)]
enum Emi {
    Package,
    Cores,
    Graphics,
    /// per-core RAPL (Ryzen), by core number
    Core(u32),
}

/// 301.0 K (27.85 °C) in tenths of a kelvin: a value firmware returns from a thermal zone with no
/// sensor behind it. ROG STRIX Z690-A GAMING WIFI D4 (2026-12-17) and GIGABYTE AERO 15 (2026-12-16)
/// both report \_TZ.TZ00 at exactly this, unchanged for hours.
const TZ_PLACEHOLDER: f64 = 3010.0;

/// A thermal zone is shown once it has read anything but the placeholder; until then it is left out.
fn tz_shown(live: &mut std::collections::HashSet<String>, name: &str, tenths_k: f64) -> bool {
    if (tenths_k - TZ_PLACEHOLDER).abs() > 0.05 {
        live.insert(name.to_string());
    }
    live.contains(name)
}

/// Cards (by `CardLive::key`) whose driver has given a fan speed other than 0 since RigWise started. Not
/// kept in the sampler: that ends with the page when background monitoring is off, and the row is
/// to be there again when the page is.
static CARD_FANS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The fan speed an AMD card's driver gives. In a laptop the embedded controller drives the fans and
/// the driver may know nothing about them: on the ROG Strix G513QY (RX 6800M, 2026-12-25) ADLX gave
/// 0 rpm in every sample while ASUS's controller reported 3200–5400 RPM for the same fan, and the
/// monitor called it 低温停转. So on a laptop a 0 counts only once the card has given a real speed
/// (a desktop card in a Thunderbolt box does); from then on its row stays, stopped or not.
fn card_fan(live: &mut BTreeSet<String>, laptop: bool, key: &str, rpm: u32) -> Option<u32> {
    if rpm > 0 {
        live.insert(key.to_string());
    }
    (!laptop || live.contains(key)).then_some(rpm)
}

/// Energy-meter instance names: RAPL_Package0_PKG, _PP0 (cores), _PP1 (graphics), _Core4_CORE.
/// Only package 0: a second socket's counters would need their own rows.
fn emi_kind(name: &str) -> Option<Emi> {
    let n = name.to_ascii_lowercase();
    let rest = n.strip_prefix("rapl_package0_")?;
    match rest {
        "pkg" => Some(Emi::Package),
        "pp0" => Some(Emi::Cores),
        "pp1" => Some(Emi::Graphics),
        _ => rest.strip_prefix("core")?.strip_suffix("_core")?.parse().ok().map(Emi::Core),
    }
}

/// Which core each energy-meter counter `RAPL_Package0_Core<n>_CORE` belongs to, given the logical
/// processors as (id, core). Windows names them in one of two ways: after the core's number (9700X,
/// 8 cores with SMT: Core0..Core7, a busy loop pinned to LP 14 raised Core7, one on LP 6 Core3) or
/// after the core's first logical processor (9800X3D, Windows 11 25H2 build 26200, 2026-12-20:
/// Core0, Core2 … Core14; a loop pinned to LP 2 or LP 3 raised Core2, LP 6 or 7 Core6, LP 14 Core14;
/// the 7950X3D's list had Core28 too). Read as core numbers, the 9800X3D's Core2 went to core 2 and
/// cores 4–7 got nothing. A number at or past the core count can only be a logical processor's, so
/// the counters are read that way as soon as one is; without SMT both readings are the same.
fn emi_core_owner(numbers: &[u32], lps: &[(u32, u32)]) -> HashMap<u32, u32> {
    let cores = lps.iter().map(|l| l.1).collect::<std::collections::HashSet<_>>().len();
    let by_lp = numbers.iter().any(|&n| n as usize >= cores);
    numbers.iter().filter_map(|&n| Some((n, if by_lp { lps.iter().find(|l| l.0 == n)?.1 } else { n }))).collect()
}

impl Sampler {
    fn new(clocks: Arc<Mutex<HashMap<u32, u32>>>) -> Self {
        crate::startup_guard::step("counters");
        let mut q = pdh::Query::new();
        if let Some(q) = q.as_mut() {
            let pi = r"\Processor Information(*)";
            for (k, c) in [
                ("lp_time", "% Processor Time"),
                ("lp_util", "% Processor Utility"),
                ("lp_freq", "Processor Frequency"),
                ("lp_priv", "% Privileged Time"),
                ("lp_user", "% User Time"),
                ("lp_int", "% Interrupt Time"),
                ("lp_dpc", "% DPC Time"),
                ("lp_park", "Parking Status"),
                ("lp_intr", "Interrupts/sec"),
            ] {
                q.add(k, &format!(r"{pi}\{c}"));
            }
            // Windows' Energy Metering Interface: the CPU's RAPL counters in mW, no admin rights or
            // ring-0 driver needed (RAPL_Package0_PKG; per core RAPL_Package0_Core<n>_CORE on Ryzen)
            q.add("emi", r"\Energy Meter(*)\Power");
            for (k, p) in [
                ("avail", r"\Memory\Available Bytes"),
                ("commit", r"\Memory\Committed Bytes"),
                ("limit", r"\Memory\Commit Limit"),
                ("cache", r"\Memory\Cache Bytes"),
                ("pp", r"\Memory\Pool Paged Bytes"),
                ("npp", r"\Memory\Pool Nonpaged Bytes"),
                ("modified", r"\Memory\Modified Page List Bytes"),
                ("sb1", r"\Memory\Standby Cache Core Bytes"),
                ("sb2", r"\Memory\Standby Cache Normal Priority Bytes"),
                ("sb3", r"\Memory\Standby Cache Reserve Bytes"),
                ("freez", r"\Memory\Free & Zero Page List Bytes"),
                ("faults", r"\Memory\Page Faults/sec"),
                ("pages", r"\Memory\Pages/sec"),
                ("d_read", r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
                ("d_write", r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
                ("d_idle", r"\PhysicalDisk(*)\% Idle Time"),
                ("d_resp", r"\PhysicalDisk(*)\Avg. Disk sec/Transfer"),
                ("d_queue", r"\PhysicalDisk(*)\Current Disk Queue Length"),
                ("n_recv", r"\Network Interface(*)\Bytes Received/sec"),
                ("n_sent", r"\Network Interface(*)\Bytes Sent/sec"),
                ("n_bw", r"\Network Interface(*)\Current Bandwidth"),
                ("tz", r"\Thermal Zone Information(*)\High Precision Temperature"),
            ] {
                q.add(k, p);
            }
            q.collect();
        }
        let mut qg = pdh::Query::new();
        if let Some(g) = qg.as_mut() {
            g.add("g_util", r"\GPU Engine(*)\Utilization Percentage");
            g.add("g_ded", r"\GPU Adapter Memory(*)\Dedicated Usage");
            g.collect();
        }
        let mut tracker = procs::Tracker::new();
        tracker.sample();
        Sampler {
            q,
            qg,
            rates: None,
            tracker,
            stats: HashMap::new(),
            lps: clock::logical(),
            l3: crate::hw::l3_domains(&crate::hw::cpu_brand()),
            amd: crate::hw::cpu_brand().starts_with("AMD"),
            clocks,
            disk_models: disk_models(),
            disks_seen: None,
            disk_temps: HashMap::new(),
            adapters: adapters(),
            adapters_diff: None,
            adapters_at: Instant::now(),
            tick: 0,
            start: Instant::now(),
            last_engines: vec![],
            r0: Ring0Mon::default(),
            laptop_fans: None,
            laptop_fans_tried: false,
            last_laptop_fans: vec![],
            tz_live: Default::default(),
            battery: crate::hw::has_battery(),
            cpu_load: CpuLoad::default(),
            no_counters_logged: false,
            last_batteries: vec![],
            gt_seen: false,
            power: Default::default(),
        }
    }

    /// CPU power from Windows' energy meter (RAPL through the processor driver) where the ring-0
    /// path gives none: package, cores and graphics, and per-core power on Ryzen.
    fn emi_readings(&mut self, r: &mut Vec<Reading>, snap: &mut Snapshot, emi: &[(String, f64)], have_ring0: bool) {
        let g = &tr!("处理器");
        // Windows counts AMD's energy unit as 15 µJ instead of 2^-16 J (15.26): 1.7 % below our own RAPL
        // read and HWiNFO, a constant ratio of 0.983 on the 7950X3D
        let note = if self.amd {
            tr!("来自 Windows 的能耗计数器（CPU 的 RAPL），不需要管理员权限；比底层驱动和 HWiNFO 读到的低约 2%")
        } else {
            tr!("来自 Windows 的能耗计数器（CPU 的 RAPL），不需要管理员权限")
        };
        let numbers: Vec<u32> = emi.iter().filter_map(|(n, _)| if let Some(Emi::Core(c)) = emi_kind(n) { Some(c) } else { None }).collect();
        let owner = emi_core_owner(&numbers, &snap.lps.iter().map(|l| (l.id, l.core)).collect::<Vec<_>>());
        for (name, mw) in emi {
            let w = mw / 1000.0;
            let gt = emi_kind(name) == Some(Emi::Graphics);
            self.gt_seen |= gt && w > 0.0;
            // graphics at 0 W keeps its row once it has drawn power (idle in RC6), not before
            if !(w > 0.0 && w < 1000.0) && !(gt && self.gt_seen && w == 0.0) {
                continue;
            }
            match emi_kind(name) {
                Some(Emi::Package) if !have_ring0 => self.push(r, "cpu_pwr", g, &tr!("CPU 封装功耗"), "W", w, &note),
                Some(Emi::Cores) if !have_ring0 => self.push(r, "cpu_pwr_cores", g, &tr!("核心功耗"), "W", w, &note),
                Some(Emi::Graphics) if !have_ring0 => self.push(r, "cpu_pwr_gt", g, &tr!("核显功耗"), "W", w, &note),
                Some(Emi::Core(n)) => {
                    let Some(&core) = owner.get(&n) else { continue };
                    for row in snap.lps.iter_mut().filter(|l| l.core == core && l.power.is_none()) {
                        row.power = Some(w);
                    }
                }
                _ => {}
            }
        }
    }

    /// AMD SMU PM table: limits, SVI3 rails, fabric clocks, per-core power and voltage.
    fn smu_readings(&mut self, r: &mut Vec<Reading>, snap: &mut Snapshot, n: &smu::PmNow) {
        // per-core power, voltage and temperature only from layouts checked on real hardware: a wrong
        // offset there would pass the range checks and land in the core table without a note
        for row in snap.lps.iter_mut().filter(|_| n.checked) {
            let Some(c) = n.cores.iter().find(|c| c.core == row.core) else { continue };
            row.power = c.power;
            row.volt = c.voltage;
            if row.temp.is_none() {
                row.temp = c.temp; // Ryzen: the MSR path gives no per-core temperature
            }
        }
        let g = &tr!("处理器 · 供电和频率（SMU）");
        let unverified = if n.checked { String::new() } else { tr!("这一代处理器的表格布局还没在真机上核对过，数值仅供参考") };
        let with = |note: String| if unverified.is_empty() { note } else if note.is_empty() { unverified.clone() } else { format!("{note} · {unverified}") };
        let lim = |v: Option<f64>, unit: &str| v.map(|x| tr!("上限 {v}", v = format!("{x:.0} {unit}"))).unwrap_or_default();
        let mut add = |me: &mut Self, key: &str, label: String, unit: &str, v: Option<f64>, note: String| {
            if let Some(v) = v {
                me.push(r, key, g, &label, unit, v, &with(note));
            }
        };
        add(self, "smu_ppt", tr!("封装功耗 (PPT)"), "W", n.ppt, lim(n.ppt_limit, "W"));
        // mobile chips and APUs: the three power limits laptop makers tune
        add(self, "smu_stapm", tr!("持续功耗 (STAPM)"), "W", n.stapm, lim(n.stapm_limit, "W"));
        add(self, "smu_ppt_fast", tr!("短时功耗 (PPT FAST)"), "W", n.ppt_fast, lim(n.ppt_fast_limit, "W"));
        add(self, "smu_ppt_slow", tr!("长时功耗 (PPT SLOW)"), "W", n.ppt_slow, lim(n.ppt_slow_limit, "W"));
        add(self, "smu_tdc", tr!("持续电流 (TDC)"), "A", n.tdc, lim(n.tdc_limit, "A"));
        add(self, "smu_edc", tr!("峰值电流 (EDC)"), "A", n.edc, lim(n.edc_limit, "A"));
        add(self, "smu_thm", crate::i18n::t(n.thm_label), "°C", n.thm, n.thm_limit.map(|x| tr!("温度墙 {v} °C", v = format!("{x:.0}"))).unwrap_or_default());
        add(self, "smu_soc_t", tr!("SoC 部分温度"), "°C", n.soc_temp, tr!("APU 芯片里 SoC 部分（内存控制器、Infinity Fabric 等）的温度"));
        add(self, "smu_gfx_t", tr!("核显温度"), "°C", n.gfx_temp, String::new());
        if n.l3_temp_ccd2.is_some() || n.l3_clock_ccd2.is_some() {
            // 2-CCD chips that report each CCD's L3 (Dragon Range)
            add(self, "smu_l3_t", tr!("L3 缓存温度（CCD {n}）", n = 1), "°C", n.l3_temp, String::new());
            add(self, "smu_l3_t2", tr!("L3 缓存温度（CCD {n}）", n = 2), "°C", n.l3_temp_ccd2, String::new());
            add(self, "smu_l3_clk", tr!("L3 缓存频率（CCD {n}）", n = 1), "MHz", n.l3_clock, String::new());
            add(self, "smu_l3_clk2", tr!("L3 缓存频率（CCD {n}）", n = 2), "MHz", n.l3_clock_ccd2, String::new());
        } else {
            add(self, "smu_l3_t", tr!("L3 缓存温度"), "°C", n.l3_temp, String::new());
            add(self, "smu_l3_clk", tr!("L3 缓存频率"), "MHz", n.l3_clock, String::new());
        }
        let skin = n.skin_limit.map(|x| tr!("处理器估算的机身表面温度；到 {v} °C 时它会压低持续功耗", v = format!("{x:.0}"))).unwrap_or_default();
        add(self, "smu_skin", tr!("机身表面温度（估算）"), "°C", n.skin_temp, skin);
        add(self, "smu_iod", tr!("IO 芯片热点温度 (IOD)"), "°C", n.iod_temp, String::new());
        let svi = if n.svi >= 3 {
            tr!("CPU 供电芯片的遥测值（SVI3），和 HWiNFO 的 SVI3 TFN 读数同源；主板 Super I/O 量到的电压测量点不同，通常略高")
        } else {
            tr!("CPU 供电芯片的遥测值（SVI2），由 SMU 按时间平均：负载时和 HWiNFO 的 SVI2 TFN 一致，空闲时更低，因为核心休眠时的低电压也算在内")
        };
        for (k, rail, v, a, w, t) in [
            ("vdd", &n.vdd, tr!("核心电压 (VDDCR_VDD)"), tr!("核心电流"), tr!("核心供电功耗"), tr!("核心供电模块温度")),
            ("soc", &n.soc, tr!("SoC 电压 (VDDCR_SOC)"), tr!("SoC 电流"), tr!("SoC 供电功耗"), tr!("SoC 供电模块温度")),
            ("misc", &n.misc, tr!("MISC 电压 (VDD_MISC)"), tr!("MISC 电流"), tr!("MISC 供电功耗"), tr!("MISC 供电模块温度")),
        ] {
            add(self, &format!("smu_{k}_v"), v, "V", rail.volts, if k == "vdd" { svi.clone() } else { String::new() });
            add(self, &format!("smu_{k}_a"), a, "A", rail.amps, String::new());
            // the table's own power where it has one: the SVI2 core voltage is an average over time, so at idle
            // volts x amps comes out up to 30 % below it (5980HX, 2027-01-01)
            let (watts, note) = match (rail.watts, rail.volts, rail.amps) {
                (None, Some(v), Some(a)) => (Some(v * a), tr!("电压 × 电流算出来的，空闲时会偏低")),
                (w, ..) => (w, String::new()),
            };
            add(self, &format!("smu_{k}_w"), w, "W", watts, note);
            add(self, &format!("smu_{k}_t"), t, "°C", rail.vrm_temp, String::new());
        }
        add(self, "smu_fclk", tr!("Infinity Fabric 频率 (FCLK)"), "MHz", n.fclk, String::new());
        add(self, "smu_uclk", tr!("内存控制器频率 (UCLK)"), "MHz", n.uclk, String::new());
        add(self, "smu_mclk", tr!("内存频率 (MCLK)"), "MHz", n.mclk, tr!("DDR 的传输速率是它的 2 倍"));
        let bw = tr!("整颗芯片（处理器核心、核显、外设）读写内存的速度");
        add(self, "smu_dram_r", tr!("内存读取带宽"), "GB/s", n.dram_read, bw.clone());
        add(self, "smu_dram_w", tr!("内存写入带宽"), "GB/s", n.dram_write, bw);
    }

    fn push(&mut self, out: &mut Vec<Reading>, key: &str, group: &str, label: &str, unit: &str, value: f64, note: &str) {
        if !value.is_finite() {
            return;
        }
        let s = self.stats.entry(key.to_string()).or_insert(Stat { min: value, max: value, sum: 0.0, n: 0 });
        s.min = s.min.min(value);
        s.max = s.max.max(value);
        s.sum += value;
        s.n += 1;
        out.push(Reading {
            key: key.into(),
            group: group.into(),
            label: label.into(),
            unit: unit.into(),
            value,
            min: s.min,
            max: s.max,
            avg: s.sum / s.n as f64,
            note: note.into(),
            throttle: None,
        });
    }

    /// A reading this PC has but can't measure right now: the row and its column in a recording stay, without
    /// a value, instead of coming and going. Lowest, highest and average are those of the values measured.
    fn push_blank(&mut self, out: &mut Vec<Reading>, key: &str, group: &str, label: &str, unit: &str, note: &str) {
        let (min, max, avg) = self.stats.get(key).map_or((f64::NAN, f64::NAN, f64::NAN), |s| (s.min, s.max, s.sum / s.n as f64));
        out.push(Reading { key: key.into(), group: group.into(), label: label.into(), unit: unit.into(), value: f64::NAN, min, max, avg, note: note.into(), throttle: None });
    }

    /// One row of a graphics card (`end`: the end of its key). A row the card has had before stays without a
    /// value while the card sleeps or its driver gives none.
    #[allow(clippy::too_many_arguments)]
    fn push_card(&mut self, out: &mut Vec<Reading>, gpu: &adlx::CardLive, end: &str, group: &str, label: &str, unit: &str, value: Option<f64>, note: &str) {
        let key = format!("{}_{end}", gpu.key);
        match value {
            Some(x) => self.push(out, &key, group, label, unit, x, note),
            None if gpu.known.contains(&end) => {
                let note = if end == "pwr" && gpu.odd_power { tr!("驱动给的数比整张卡的还高，不可信，不显示") } else { String::new() };
                self.push_blank(out, &key, group, label, unit, &note);
            }
            None => {}
        }
    }

    /// Context switches and system calls per second, and the threads waiting for a processor (NaN = no
    /// reading). For these counters Windows lists every process and thread of the PC, 8 ms each time
    /// with 550 processes (13900KS, 2026-12-22), so they are read only while somebody wants them.
    fn rates(&mut self, wanted: bool) -> [f64; 3] {
        const COUNTERS: [&str; 3] = [r"\System\Context Switches/sec", r"\System\System Calls/sec", r"\System\Processor Queue Length"];
        if !wanted {
            self.rates = None;
        } else if let Some(q) = &self.rates {
            q.collect();
            return COUNTERS.map(|c| q.value(c).unwrap_or(f64::NAN));
        } else if let Some(mut q) = pdh::Query::new() {
            // a rate is the difference between two readings: the next sample has the first one
            for c in COUNTERS {
                q.add(c, c);
            }
            q.collect();
            self.rates = Some(q);
        }
        [f64::NAN; 3]
    }

    fn sample(&mut self, ask: Ask) -> Snapshot {
        self.tick += 1;
        let mut snap = Snapshot { seconds: self.start.elapsed().as_secs(), nvml_reopen: nvml::needs_reopen(), ..Default::default() };
        let mut r: Vec<Reading> = vec![];
        let Some(q) = self.q.take() else { return snap };
        q.collect();
        let v = |k: &str| q.value(k).unwrap_or(0.0);
        // for `push`, which leaves out what isn't a number: a counter that gave nothing (damaged or
        // disabled performance counters) is no reading, not 0
        let x = |k: &str| q.value(k).unwrap_or(f64::NAN);
        let share = |x: Option<f64>| x.map_or(f64::NAN, |x| x.min(100.0));

        // ---- logical processors
        let arr = |k: &str| -> HashMap<u32, f64> {
            q.array(k)
                .into_iter()
                .filter(|(n, _)| !n.contains("_Total"))
                .filter_map(|(n, x)| {
                    let (g, i) = n.split_once(',')?;
                    Some((g.parse::<u32>().ok()? * 64 + i.parse::<u32>().ok()?, x))
                })
                .collect()
        };
        let total = |k: &str| q.array(k).into_iter().find(|(n, _)| n == "_Total").map(|x| x.1);
        let q_has_util = q.array("lp_util").iter().any(|(n, _)| n == "_Total"); // Windows 8 and later
        let (t, pr, us, it, dp, pk, ir) = (arr("lp_time"), arr("lp_priv"), arr("lp_user"), arr("lp_int"), arr("lp_dpc"), arr("lp_park"), arr("lp_intr"));
        let clocks = self.clocks.lock().map(|c| c.clone()).unwrap_or_default();
        for lp in &self.lps {
            let g = |m: &HashMap<u32, f64>| m.get(&lp.id).copied().unwrap_or(0.0).clamp(0.0, 100.0);
            snap.lps.push(LpRow {
                id: lp.id,
                core: lp.core,
                kind: lp.kind.clone(),
                usage: g(&t),
                kernel: g(&pr),
                user: g(&us),
                interrupt: g(&it),
                dpc: g(&dp),
                interrupts_s: ir.get(&lp.id).copied().unwrap_or(0.0),
                parked: pk.get(&lp.id).copied().unwrap_or(0.0) >= 1.0,
                mhz: clocks.get(&lp.core).copied(),
                temp: None,
                ratio_mhz: None,
                power: None,
                volt: None,
            });
        }
        let g = &tr!("处理器");
        self.r0.refresh();
        snap.ring0 = self.r0.why.clone();
        snap.ring0_state = self.r0.state.clone();
        if !self.laptop_fans_tried {
            self.laptop_fans_tried = true;
            // a desktop's firmware can have the same interface, and even the first question runs the
            // maker's own ACPI code, whether PawnIO is on or not
            if crate::hw::is_laptop() {
                crate::startup_guard::step("laptop_fans");
                self.laptop_fans = LaptopFans::open();
            }
        }
        if self.r0.fans.is_none() && self.laptop_fans.is_none() {
            snap.fans_note = self.r0.fan_err.clone();
        }
        if self.r0.smu.is_none() && self.r0.smu_err != "-" {
            snap.smu_note = self.r0.smu_err.clone();
        }
        // from here to the memory temperatures, a bus lock that another program holds is waited for
        // once per sample, and its readings are shown on for up to KEEP_BUSY
        let scope = ring0::MissScope::begin();
        let mut cpu_now = self.r0.cpu.as_mut().map(|c| c.sample());
        if let Some(c) = cpu_now.as_mut() {
            self.r0.keep_temps(c, scope.missed());
        }
        // readings left out this time because a lock stayed taken for longer than that
        let mut gone: Vec<&'static str> = vec![];
        if scope.missed() & ring0::MISSED_PCI != 0 && cpu_now.as_ref().is_some_and(|c| c.tctl.is_none() && c.package_temp.is_none()) {
            gone.push("temp");
        }
        if let Some(c) = &cpu_now {
            let bus = msr::bus_mhz();
            for row in snap.lps.iter_mut() {
                let core = c.cores.iter().find(|x| x.core == row.core);
                row.temp = core.map(|x| x.temp);
                row.ratio_mhz = core.filter(|x| x.ratio > 0).map(|x| (x.ratio as f64 * bus).round() as u32);
            }
            let hybrid_r = c.cores.iter().any(|x| x.kind == "E");
            for (kind, label) in [
                ("", tr!("报告频率（倍频 × 外频，最高）")),
                ("P", tr!("性能核报告频率（倍频 × 外频，最高）")),
                ("E", tr!("能效核报告频率（倍频 × 外频，最高）")),
            ] {
                if hybrid_r == kind.is_empty() {
                    continue;
                }
                let top = c.cores.iter().filter(|x| kind.is_empty() || x.kind == kind).map(|x| x.ratio).max().unwrap_or(0);
                if top > 0 {
                    self.push(&mut r, &format!("cpu_rclk{kind}"), g, &label, "MHz", top as f64 * bus,
                        &tr!("CPU 此刻报告的倍频 × 外频，和 HWiNFO 的 Core Clock 是同一种数；它的“最高”会记下极短的瞬间；“实测频率”是真正跑出来的速度"));
                }
            }
            let tcc = self.r0.tcc;
            let tj = c.tjmax.map(|t| tj_note(t, tcc)).unwrap_or_default();
            // AMD without a Tctl offset: package temperature and Tctl are the same number, show it once
            let same = c.tctl.is_some() && c.tctl == c.package_temp;
            let throttle = c.tjmax.map(|t| t - tcc);
            if let Some(t) = c.package_temp {
                if same {
                    self.push(&mut r, "cpu_temp", g, &tr!("CPU 温度 (Tctl)"), "°C", t, &tr!("AMD 的控制温度，风扇曲线按它走"));
                } else {
                    self.push(&mut r, "cpu_temp", g, &tr!("CPU 封装温度"), "°C", t, &tj);
                }
                set_throttle(&mut r, "cpu_temp", throttle);
            }
            let hybrid = c.cores.iter().any(|x| x.kind == "E");
            for (kind, label) in [("", tr!("核心温度（最高）")), ("P", tr!("性能核温度（最高）")), ("E", tr!("能效核温度（最高）"))] {
                if !kind.is_empty() && !hybrid {
                    continue;
                }
                let v: Vec<f64> = c.cores.iter().filter(|x| kind.is_empty() || x.kind == kind).map(|x| x.temp).collect();
                if v.is_empty() {
                    continue;
                }
                let max = v.iter().cloned().fold(f64::MIN, f64::max);
                self.push(&mut r, &format!("cpu_t{kind}_max"), g, &label, "°C", max, if kind.is_empty() { &tj } else { "" });
                if kind.is_empty() {
                    set_throttle(&mut r, "cpu_t_max", throttle);
                    self.push(&mut r, "cpu_t_avg", g, &tr!("核心温度（平均）"), "°C", v.iter().sum::<f64>() / v.len() as f64, "");
                }
            }
            if let Some(t) = c.tctl.filter(|_| !same) {
                self.push(&mut r, "cpu_tctl", g, &tr!("CPU 温度 (Tctl)"), "°C", t, &tr!("AMD 的控制温度，风扇曲线按它走"));
            }
            let single = self.r0.cpu.as_ref().is_some_and(|m| m.single_die());
            for (i, t) in c.ccds.iter().enumerate() {
                if single {
                    // an APU has no chiplets: this register is the core complex
                    self.push(&mut r, &format!("cpu_ccd{i}"), g, &tr!("核心区温度"), "°C", *t, &tr!("这颗处理器是单芯片设计，没有独立的 CCD，这是 CPU 核心区域的温度"));
                } else {
                    self.push(&mut r, &format!("cpu_ccd{i}"), g, &tr!("CCD {n} 温度", n = i + 1), "°C", *t, "");
                }
            }
            if let Some(w) = c.package_power {
                let note = self.r0.pl.map(|(pl1, pl2)| pl_note(pl1, pl2)).unwrap_or_default();
                self.push(&mut r, "cpu_pwr", g, &tr!("CPU 封装功耗"), "W", w, &note);
            }
            if let Some(w) = c.cores_power {
                self.push(&mut r, "cpu_pwr_cores", g, &tr!("核心功耗"), "W", w, "");
            }
            if let Some(w) = c.gt_power {
                self.gt_seen |= w > 0.0;
                if self.gt_seen {
                    self.push(&mut r, "cpu_pwr_gt", g, &tr!("核显功耗"), "W", w, "");
                }
            }
            if let Some(t) = c.gt_temp {
                self.push(&mut r, "cpu_t_gt", g, &tr!("核显温度"), "°C", t, "");
            }
            if let Some(v) = c.vid {
                self.push(&mut r, "cpu_vid", g, &tr!("核心电压 (VID)"), "V", v, &tr!("CPU 请求的电压，和主板实际供给的 Vcore 略有差别"));
            }
            if self.r0.cpu.as_ref().is_some_and(|m| m.is_intel()) {
                let why = if c.limits.is_empty() { tr!("没有受限") } else { c.limits.join(&tr!("、")) };
                self.push(&mut r, "cpu_lim", g, &tr!("频率受限原因"), "", c.limits.len() as f64, &why);
            }
        }
        if let Some(m) = &self.r0.smu {
            match m.sample() {
                Ok(n) => {
                    self.r0.smu_fails = 0;
                    self.r0.last_smu = Some((Instant::now(), n.clone()));
                    self.smu_readings(&mut r, &mut snap, &n);
                }
                // another program holds the PCI lock: no fault of the table, so it isn't closed and
                // opened again 30 s later (HWiNFO's 21-s holds did that)
                Err(_) if scope.missed() & ring0::MISSED_PCI != 0 => match self.r0.last_smu.clone().filter(|x| fresh(Some(x.0))) {
                    Some((_, n)) => self.smu_readings(&mut r, &mut snap, &n),
                    None => gone.push("smu"),
                },
                Err(e) => self.r0.smu_err_once(&e),
            }
        }
        self.emi_readings(&mut r, &mut snap, &q.array("emi"), cpu_now.as_ref().is_some_and(|c| c.package_power.is_some()));
        // without the counter: Windows' own idle time (GetSystemTimes), which works regardless
        let idle_cpu = self.cpu_load.next();
        self.push(&mut r, "cpu_total", g, &tr!("总占用"), "%", share(total("lp_time").or(idle_cpu)), "");
        // the first sample has no rates yet
        snap.no_counters = self.tick > 2 && total("lp_time").is_none() && q.value("avail").is_none();
        if snap.no_counters && !std::mem::replace(&mut self.no_counters_logged, true) {
            util::log("performance counters: no processor and memory readings from Windows (PDH)");
        }
        // What Task Manager shows (since Windows 8): busy time scaled by the actual clock against the
        // base clock, capped at 100. HWiNFO calls it "Total CPU Utility".
        if q_has_util {
            self.push(&mut r, "cpu_util", g, &tr!("总占用（任务管理器口径）"), "%", share(total("lp_util")),
                &tr!("任务管理器显示的是这个数：按 CPU 实际频率折算，睿频时比上一行高，降频时低"));
        }
        // HWiNFO's "effective clock": the cycles a logical processor ran in one second, sleep counted as
        // 0, i.e. nominal clock × % Processor Utility (Windows takes it from APERF / MPERF, which tick
        // against the nominal clock; no admin rights). 13900KS, 2026-12-17: nominal 3200 MHz on every
        // logical processor, an E-core at 143.72 % performance = 4599 MHz = multiplier 46.
        if q_has_util {
            let (util, freq) = (arr("lp_util"), arr("lp_freq"));
            let raised = if msr::ident().0 == msr::Vendor::Amd { raised_by(freq.values().copied(), clock::tsc_hz() / 1e6) } else { 1.0 };
            let lps: Vec<(u32, String)> = self.lps.iter().map(|l| (l.id, l.kind.clone())).collect();
            let eff = |kind: Option<&str>| {
                let v: Vec<f64> = lps
                    .iter()
                    .filter(|(_, k)| kind.is_none_or(|want| k.as_str() == want))
                    .filter_map(|(id, _)| Some(freq.get(id).filter(|f| **f > 0.0)? * raised * util.get(id)?.clamp(0.0, 1000.0) / 100.0))
                    .collect();
                (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
            };
            let note = tr!("每个逻辑处理器这一秒里平均跑出的频率，休眠的时间按 0 算（HWiNFO 叫 Effective Clock）。“实测频率”那几行是核心忙起来时的速度");
            if let Some(e) = eff(None) {
                self.push(&mut r, "eff_avg", g, &tr!("有效频率（平均）"), "MHz", e, &note);
            }
            if lps.iter().any(|(_, k)| k == "E") {
                for (kind, label) in [("P", tr!("性能核有效频率（平均）")), ("E", tr!("能效核有效频率（平均）"))] {
                    if let Some(e) = eff(Some(kind)) {
                        self.push(&mut r, &format!("eff{kind}_avg"), g, &label, "MHz", e, "");
                    }
                }
            }
        }
        self.push(&mut r, "cpu_kernel", g, &tr!("内核态（系统和驱动）"), "%", share(total("lp_priv")), "");
        self.push(&mut r, "cpu_user", g, &tr!("用户态（程序）"), "%", share(total("lp_user")), "");
        self.push(&mut r, "cpu_int", g, &tr!("硬件中断"), "%", total("lp_int").unwrap_or(f64::NAN), "");
        self.push(&mut r, "cpu_dpc", g, &tr!("延迟过程调用 (DPC)"), "%", total("lp_dpc").unwrap_or(f64::NAN), "");
        let hybrid = self.lps.iter().any(|l| l.kind == "E");
        for (kind, label_max, label_avg) in [
            ("P", tr!("性能核实测频率（最高）"), tr!("性能核实测频率（平均）")),
            ("E", tr!("能效核实测频率（最高）"), tr!("能效核实测频率（平均）")),
            ("", tr!("实测频率（最高）"), tr!("实测频率（平均）")),
        ] {
            if (kind.is_empty() && hybrid) || (!kind.is_empty() && !hybrid) {
                continue;
            }
            let mut cores: Vec<u32> = self.lps.iter().filter(|l| l.kind == kind).map(|l| l.core).collect();
            cores.dedup();
            let m: Vec<f64> = cores.iter().filter_map(|c| clocks.get(c)).map(|x| *x as f64).collect();
            if !m.is_empty() {
                let max = m.iter().cloned().fold(0.0, f64::max);
                let avg = m.iter().sum::<f64>() / m.len() as f64;
                self.push(&mut r, &format!("clk{kind}_max"), g, &label_max, "MHz", max, "");
                self.push(&mut r, &format!("clk{kind}_avg"), g, &label_avg, "MHz", avg, "");
            }
        }
        // the averages below are made of the per-processor rows, whose missing counters read 0
        let (loads, parks) = (if t.is_empty() { f64::NAN } else { 1.0 }, if pk.is_empty() { f64::NAN } else { 1.0 });
        self.push(&mut r, "parked", g, &tr!("休眠中的逻辑处理器 (Parked)"), "", parks * snap.lps.iter().filter(|l| l.parked).count() as f64, "");
        // hybrid Intel: the load of each core type, like the CCD pair below. Windows puts the window in
        // front on the P-cores; a game that runs slowly with its P-core load low and the E-core load
        // high was moved onto the E-cores (a window in the background, a power plan or a tool's
        // affinity). The min / max / average columns keep that for the session.
        if hybrid {
            for (kind, label, label_parked) in [("P", tr!("性能核负载"), tr!("性能核休眠的逻辑处理器")), ("E", tr!("能效核负载"), tr!("能效核休眠的逻辑处理器"))] {
                let rows: Vec<&LpRow> = snap.lps.iter().filter(|l| l.kind == kind).collect();
                if rows.is_empty() {
                    continue;
                }
                let load = rows.iter().map(|l| l.usage).sum::<f64>() / rows.len() as f64;
                let k = kind.to_lowercase();
                self.push(&mut r, &format!("{k}core_load"), g, &label, "%", loads * load, &tr!("{n} 个逻辑处理器的平均占用", n = rows.len()));
                self.push(&mut r, &format!("{k}core_parked"), g, &label_parked, "", parks * rows.iter().filter(|l| l.parked).count() as f64, "");
            }
        }
        // one row pair per CCD or CCX (L3 domain): on a split-cache X3D this shows whether a game runs on
        // the cache CCD while the other one is parked
        if self.l3.len() > 1 {
            let l3 = std::mem::take(&mut self.l3);
            for (i, d) in l3.iter().enumerate() {
                let rows: Vec<&LpRow> = snap.lps.iter().filter(|l| d.lps.contains(&l.id)).collect();
                if rows.is_empty() {
                    continue;
                }
                let n = i + 1;
                let load = rows.iter().map(|l| l.usage).sum::<f64>() / rows.len() as f64;
                let label = if d.ccx { tr!("CCX {n} 负载", n) } else if d.vcache { tr!("CCD {n}（3D 缓存）负载", n) } else { tr!("CCD {n} 负载", n) };
                let parked = if d.ccx { tr!("CCX {n} 休眠的逻辑处理器", n) } else { tr!("CCD {n} 休眠的逻辑处理器", n) };
                self.push(&mut r, &format!("ccd{i}_load"), g, &label, "%", loads * load, &tr!("核心 {cores}", cores = d.cores_text));
                self.push(&mut r, &format!("ccd{i}_parked"), g, &parked, "", parks * rows.iter().filter(|l| l.parked).count() as f64, "");
            }
            self.l3 = l3;
        }
        self.push(&mut r, "intr", g, &tr!("中断次数"), "/s", total("lp_intr").unwrap_or(f64::NAN), "");
        let [ctx, calls, queue] = self.rates(ask.rates);
        self.push(&mut r, "ctx", g, &tr!("线程切换"), "/s", ctx, "");
        self.push(&mut r, "calls", g, &tr!("系统调用"), "/s", calls, "");
        self.push(&mut r, "queue", g, &tr!("排队等 CPU 的线程"), "", queue, "");

        // ---- memory
        let st = {
            use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
            let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if unsafe { GlobalMemoryStatusEx(&mut st) }.is_err() {
                st = MEMORYSTATUSEX::default();
            }
            st
        };
        let total_mem = st.ullTotalPhys;
        let standby = (v("sb1") + v("sb2") + v("sb3")) as u64;
        snap.mem = MemBreak {
            total: total_mem,
            in_use: total_mem.saturating_sub(q.value("avail").map_or(st.ullAvailPhys, |a| a as u64)).saturating_sub(v("modified") as u64),
            modified: v("modified") as u64,
            standby,
            // without the breakdown: all that is available, as one figure
            free: if q.value("avail").is_none() { st.ullAvailPhys } else { v("freez") as u64 },
            commit: q.value("commit").map_or(st.ullTotalPageFile.saturating_sub(st.ullAvailPageFile), |c| c as u64),
            commit_limit: q.value("limit").map_or(st.ullTotalPageFile, |c| c as u64),
            cache: v("cache") as u64,
            paged_pool: v("pp") as u64,
            nonpaged_pool: v("npp") as u64,
        };
        let gbf = |b: f64| b / 1073741824.0;
        let g = &tr!("内存");
        // in use as Task Manager counts it: modified pages waiting to be written out are neither in use
        // nor available (`memory_now`)
        if total_mem > 0 {
            self.push(&mut r, "mem_used", g, &tr!("已用"), "GB", gbf(snap.mem.in_use as f64), "");
            self.push(&mut r, "mem_commit", g, &tr!("已提交（含页面文件）"), "GB", gbf(snap.mem.commit as f64), "");
        }
        self.push(&mut r, "mem_standby", g, &tr!("备用（缓存，随时可让出）"), "GB", gbf(x("sb1") + x("sb2") + x("sb3")), "");
        self.push(&mut r, "faults", g, &tr!("页面错误"), "/s", x("faults"), "");
        self.push(&mut r, "pages", g, &tr!("硬盘换页"), "/s", x("pages"), &tr!("数值长期很高说明内存不够用"));

        // ---- graphics
        let skip_gpu = ask.light && self.battery;
        crate::startup_guard::step("nvidia");
        let nv = if skip_gpu { vec![] } else { nvml::live() };
        for gpu in &nv {
            let g = tr!("显卡 · {name}", name = gpu.name);
            let k = format!("gpu{}", gpu.index);
            if let Some(x) = gpu.temp {
                self.push(&mut r, &format!("{k}_temp"), &g, &tr!("核心温度"), "°C", x as f64, "");
            }
            if let Some(x) = gpu.margin {
                // nvidia-smi's "GPU Current T.Limit Temp": 51–52 °C at 33 °C idle on the 13900KS's RTX 5070
                self.push(&mut r, &format!("{k}_margin"), &g, &tr!("温度余量"), "°C", x as f64, &tr!("离显卡的最高工作温度还差多少度（nvidia-smi 里叫 T.Limit）。RTX 50 显卡不再报告热点温度，看这个就知道还有多少余地：降到 0 时显卡会降低频率来控温"));
            }
            if let Some(x) = gpu.util_gpu {
                self.push(&mut r, &format!("{k}_util"), &g, &tr!("占用"), "%", x as f64, "");
            }
            if let Some(x) = gpu.clock_gpu {
                self.push(&mut r, &format!("{k}_clk"), &g, &tr!("核心频率"), "MHz", x as f64, "");
            }
            if let Some(x) = gpu.clock_mem {
                // NVML's memory clock (same number as nvidia-smi / Afterburner) is half the data rate per
                // pin; HWiNFO and GPU-Z show the real memory clock, 1/8 of it on GDDR6X (10701 → 1337.75).
                let note = tr!("和 nvidia-smi、Afterburner 一致，数据速率 {g:.1} Gbps。HWiNFO、GPU-Z 显示的是显存实际时钟，数字小得多", g = x as f64 * 2.0 / 1000.0);
                self.push(&mut r, &format!("{k}_mclk"), &g, &tr!("显存频率"), "MHz", x as f64, &note);
            }
            if let (Some(u), Some(t)) = (gpu.mem_used, gpu.mem_total) {
                self.push(&mut r, &format!("{k}_vram"), &g, &vram_label(false, gbf(t as f64)), "GB", gbf(u as f64), "");
            }
            if let Some(x) = gpu.power {
                let lim = gpu.power_limit.map(|l| tr!("功耗墙 {l:.0} W", l)).unwrap_or_default();
                self.push(&mut r, &format!("{k}_pwr"), &g, &tr!("功耗"), "W", x, &lim);
            }
            if let Some(x) = gpu.fan {
                self.push(&mut r, &format!("{k}_fan"), &g, &tr!("风扇"), "%", x as f64, "");
            }
            match gpu.fan_rpm.as_slice() {
                [] => {}
                [x] => self.push(&mut r, &format!("{k}_rpm"), &g, &tr!("风扇转速"), "rpm", *x as f64, ""),
                fans => {
                    for (i, x) in fans.iter().enumerate() {
                        self.push(&mut r, &format!("{k}_rpm{}", i + 1), &g, &tr!("风扇 {n} 转速", n = i + 1), "rpm", *x as f64, "");
                    }
                }
            }
            if let Some(x) = gpu.clock_video {
                self.push(&mut r, &format!("{k}_vclk"), &g, &tr!("视频引擎频率"), "MHz", x as f64, "");
            }
            if let Some(x) = gpu.encoder {
                self.push(&mut r, &format!("{k}_enc"), &g, &tr!("视频编码"), "%", x as f64, "");
            }
            if let Some(x) = gpu.decoder {
                self.push(&mut r, &format!("{k}_dec"), &g, &tr!("视频解码"), "%", x as f64, "");
            }
            let why = if gpu.limits.is_empty() { tr!("没有受限") } else { gpu.limits.join(&tr!("、")) };
            self.push(&mut r, &format!("{k}_lim"), &g, &tr!("频率受限原因"), "", gpu.limits.len() as f64, &why);
        }
        snap.gpus = nv;
        crate::startup_guard::step("amd");
        let mut cards = if skip_gpu { vec![] } else { adlx::live() };
        if !skip_gpu {
            crate::startup_guard::step("intel");
            cards.extend(crate::igcl::live());
        }
        // ADLX's power for an integrated GPU is the whole chip, the same thing as the CPU package
        // power, and on the 7950X3D's Raphael graphics (Adrenalin 26.12.1, 2026-12-17) it isn't
        // even that much of the time: at idle 30–45 % of the reads were 0–30 W while RAPL read
        // 66–70 W (the rest 59–65 W), and during a one-thread memory copy 24 of 25 were 0–24 W
        // with RAPL at 73–84 W. The CPU group has the package power from RAPL or Windows' energy
        // meter: then leave the APU's out (the dashboard falls back to it when there is none).
        if r.iter().any(|x| x.key == "cpu_pwr") {
            for gpu in cards.iter_mut().filter(|g| g.integrated) {
                gpu.power = None;
            }
        }
        for gpu in cards.iter_mut() {
            let (mut fans, laptop) = (CARD_FANS.lock().unwrap_or_else(|e| e.into_inner()), crate::hw::is_laptop());
            gpu.fan_rpm = gpu.fan_rpm.and_then(|x| card_fan(&mut fans, laptop, &gpu.key, x));
            if laptop && !fans.contains(&gpu.key) {
                gpu.known.retain(|k| *k != "fan");
            }
        }
        for gpu in &cards {
            let g = tr!("显卡 · {name}", name = gpu.name);
            let k = &gpu.key;
            self.push_card(&mut r, gpu, "temp", &g, &tr!("核心温度"), "°C", gpu.temp, "");
            if let Some(x) = gpu.hotspot {
                self.push(&mut r, &format!("{k}_hot"), &g, &tr!("热点温度"), "°C", x, &tr!("芯片上最热的一点，通常比核心温度高 10–20 °C"));
            }
            self.push_card(&mut r, gpu, "mtemp", &g, &tr!("显存温度"), "°C", gpu.mem_temp, &tr!("显存颗粒里最热的一颗"));
            self.push_card(&mut r, gpu, "vrtemp", &g, &tr!("供电模块温度"), "°C", gpu.vr_temp, "");
            self.push_card(&mut r, gpu, "util", &g, &tr!("占用"), "%", gpu.util, "");
            let note = if gpu.clock_gpu == Some(0) { tr!("空闲时关闭") } else { String::new() };
            self.push_card(&mut r, gpu, "clk", &g, &tr!("核心频率"), "MHz", gpu.clock_gpu.map(f64::from), &note);
            let l = if gpu.integrated { tr!("内存频率") } else { tr!("显存频率") };
            self.push_card(&mut r, gpu, "mclk", &g, &l, "MHz", gpu.clock_mem.map(f64::from), "");
            if let Some(t) = gpu.mem_total {
                self.push_card(&mut r, gpu, "vram", &g, &vram_label(gpu.integrated, gbf(t as f64)), "GB", gpu.mem_used.map(|u| gbf(u as f64)), "");
            }
            // a discrete card only spills into system memory when its own is full: shown for APUs
            if let Some(u) = gpu.mem_shared.filter(|_| gpu.integrated) {
                self.push(&mut r, &format!("{k}_shared"), &g, &tr!("共享 GPU 内存"), "GB", gbf(u as f64), &tr!("核显从系统内存里借用的部分，和任务管理器里显示的一致"));
            }
            self.push_card(&mut r, gpu, "tbp", &g, &tr!("整卡功耗"), "W", gpu.board_power, "");
            if gpu.power.is_some() || gpu.known.contains(&"pwr") {
                // on an APU the driver reports the whole chip, so it rises with CPU-only load too: the 8700G's
                // matched HWiNFO's CPU PPT, the 5980HX's the SMU's core + SoC rails, 7.5 W below RAPL / STAPM
                let (l, n) = if gpu.integrated { (tr!("APU 功耗"), tr!("AMD 显卡驱动报告的整颗 APU（CPU + 核显）的功耗，CPU 忙时也会涨。各代算法不同：有的和“CPU 封装功耗”差不多，有的只算核心和 SoC 两路供电，会低几瓦到十来瓦")) } else { (tr!("芯片功耗"), String::new()) };
                self.push_card(&mut r, gpu, "pwr", &g, &l, "W", gpu.power, &n);
            }
            let note = if gpu.fan_rpm == Some(0) { tr!("低温停转") } else { String::new() };
            self.push_card(&mut r, gpu, "fan", &g, &tr!("风扇"), "rpm", gpu.fan_rpm.map(f64::from), &note);
            // the row stays while the card idles: it used to show for a second now and then, and each first
            // time cut a recording in two (9800X3D, RX 9070 XT, 2026-12-24)
            let note = if gpu.vendor == "AMD" { tr!("空闲时驱动给的数不准，不显示") } else { String::new() };
            if let Some(x) = gpu.voltage {
                self.push(&mut r, &format!("{k}_volt"), &g, &tr!("核心电压"), "mV", x as f64, &note);
            } else if gpu.voltage_idle || gpu.known.contains(&"volt") {
                self.push_blank(&mut r, &format!("{k}_volt"), &g, &tr!("核心电压"), "mV", &note);
            }
        }
        snap.cards = cards;
        if self.tick % 2 == 1 {
            if let Some(qg) = &self.qg {
                qg.collect();
                let mut by: HashMap<String, HashMap<String, f64>> = HashMap::new();
                for (n, x) in qg.array("g_util") {
                    let l = n.to_lowercase();
                    let (Some(a), Some(b)) = (l.find("luid_"), l.find("_phys")) else { continue };
                    let luid = l[a + 5..b].to_string();
                    let et = n.rsplit("engtype_").next().unwrap_or("").to_string();
                    *by.entry(luid).or_default().entry(et).or_default() += x;
                }
                let ded: HashMap<String, f64> = qg
                    .array("g_ded")
                    .into_iter()
                    .filter_map(|(n, x)| {
                        let l = n.to_lowercase();
                        let (a, b) = (l.find("luid_")?, l.find("_phys")?);
                        Some((l[a + 5..b].to_string(), x))
                    })
                    .collect();
                // a graphics driver install (or a card switched off and on) gives the adapter a new
                // LUID: with the list from the start its load read 0 % until RigWise was reopened
                let present: std::collections::BTreeSet<&str> = by.keys().chain(ded.keys()).map(String::as_str).collect();
                let mut diff = adapter_diff(&self.adapters, &present);
                let changed = self.adapters_diff.as_ref().is_some_and(|d| *d != diff);
                if changed && self.adapters_at.elapsed() >= ADAPTERS_AGAIN {
                    self.adapters = adapters();
                    self.adapters_at = Instant::now();
                    diff = adapter_diff(&self.adapters, &present);
                    self.adapters_diff = None;
                }
                // still the old list: what is gone from the counters has no reading, not 0 %
                let gone: Vec<String> = if self.adapters_diff.as_ref().is_some_and(|d| *d != diff) { diff.0.clone() } else { vec![] };
                if self.adapters_diff.is_none() && !present.is_empty() {
                    self.adapters_diff = Some(diff);
                }
                self.last_engines = self
                    .adapters
                    .iter()
                    .filter(|(key, ..)| !gone.contains(key))
                    .map(|(key, name, npu)| {
                        let m = by.get(key).cloned().unwrap_or_default();
                        let mut engines: Vec<(String, f64)> = m.iter().filter_map(|(t, x)| Some((engine_name(t)?, x.min(100.0)))).collect();
                        let mut merged: Vec<(String, f64)> = vec![];
                        for (n, x) in engines.drain(..) {
                            match merged.iter_mut().find(|m| m.0 == n) {
                                Some(m) => m.1 = (m.1 + x).min(100.0),
                                None => merged.push((n, x)),
                            }
                        }
                        merged.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                        GpuEngines {
                            name: name.clone(),
                            // an NPU's engines may have any name: its busiest one is its load
                            usage: if *npu { m.values().fold(0.0, |a: f64, b| a.max(*b)).min(100.0) } else { merged.first().map(|x| x.1).unwrap_or(0.0) },
                            engines: merged,
                            dedicated_used: ded.get(key).copied().unwrap_or(0.0) as u64,
                            npu: *npu,
                        }
                    })
                    .collect();
            }
        }
        snap.engines = self.last_engines.clone();
        for e in snap.engines.clone() {
            if snap.gpus.iter().any(|g| g.name == e.name) {
                continue; // NVML already covers it
            }
            // the maker's library covers what it reports; Windows' counters fill in the rest
            if e.npu {
                let g = tr!("NPU · {name}", name = e.name);
                self.push(&mut r, &format!("npu_{}", e.name), &g, &tr!("占用"), "%", e.usage, "");
                continue;
            }
            let card = snap.cards.iter().find(|a| same_gpu(&a.name, &e.name));
            let g = tr!("显卡 · {name}", name = e.name);
            if !card.is_some_and(|a| a.util.is_some() || a.known.contains(&"util")) {
                self.push(&mut r, &format!("eng_{}", e.name), &g, &tr!("占用"), "%", e.usage, "");
            }
            if e.dedicated_used > 0 && !card.is_some_and(|a| a.mem_used.is_some() || a.known.contains(&"vram")) {
                self.push(&mut r, &format!("engm_{}", e.name), &g, &tr!("显存占用"), "GB", gbf(e.dedicated_used as f64), "");
            }
        }

        // ---- disks
        let by_disk = |k: &str| -> HashMap<String, f64> { q.array(k).into_iter().filter(|(n, _)| n != "_Total").collect() };
        let (dr, dw, di, dresp, dq) = (by_disk("d_read"), by_disk("d_write"), by_disk("d_idle"), by_disk("d_resp"), by_disk("d_queue"));
        let mut names: Vec<&String> = dr.keys().collect();
        names.sort();
        if self.tick % 5 == 1 {
            crate::startup_guard::step("disk_temps");
            for n in &names {
                if let Some(i) = n.split_whitespace().next().and_then(|x| x.parse::<i64>().ok()) {
                    self.disk_temps.insert(i, disk::drive_temps(i));
                }
            }
        }
        let mut here: Vec<i64> = names.iter().filter_map(|n| n.split_whitespace().next()?.parse().ok()).collect();
        here.sort_unstable();
        // a disk was plugged in or taken out: another one may have its number now
        if self.disks_seen.as_ref().is_some_and(|s| *s != here) {
            self.disk_models = disk_models();
        }
        self.disks_seen = Some(here);
        for n in names {
            let idx = n.split_whitespace().next().and_then(|x| x.parse::<i64>().ok()).unwrap_or(-1);
            let letters = n.split_whitespace().skip(1).collect::<Vec<_>>().join(" ");
            let model = self.disk_models.get(&idx).cloned().unwrap_or_else(|| tr!("硬盘 {idx}", idx));
            let (temp, temps) = self.disk_temps.get(&idx).cloned().unwrap_or_default();
            let d = DiskIo {
                index: idx,
                name: model.clone(),
                letters: letters.clone(),
                read: dr.get(n).copied().unwrap_or(0.0),
                write: dw.get(n).copied().unwrap_or(0.0),
                active: (100.0 - di.get(n).copied().unwrap_or(100.0)).clamp(0.0, 100.0),
                resp_ms: dresp.get(n).copied().unwrap_or(0.0) * 1000.0,
                queue: dq.get(n).copied().unwrap_or(0.0),
                temp,
                temps,
            };
            let g = if letters.is_empty() { tr!("硬盘 · {model}", model) } else { tr!("硬盘 · {model}（{letters}）", model, letters) };
            let k = format!("disk{idx}");
            if let Some(t) = d.temp {
                self.push(&mut r, &format!("{k}_temp"), &g, &tr!("温度"), "°C", t as f64, "");
            }
            for s in &d.temps {
                self.push(&mut r, &format!("{k}_ts{}", s.n), &g, &tr!("温度传感器 {n}", n = s.n), "°C", s.c as f64, &tr!("硬盘自带的温度传感器。装在哪里由厂商决定，靠近主控的通常热得多；硬盘报告过热，看的是“温度”那一项，不是单个传感器。"));
            }
            self.push(&mut r, &format!("{k}_r"), &g, &tr!("读取"), "MB/s", d.read / 1e6, "");
            self.push(&mut r, &format!("{k}_w"), &g, &tr!("写入"), "MB/s", d.write / 1e6, "");
            self.push(&mut r, &format!("{k}_act"), &g, &tr!("忙碌时间"), "%", d.active, "");
            self.push(&mut r, &format!("{k}_resp"), &g, &tr!("平均响应"), "ms", d.resp_ms, "");
            snap.disks.push(d);
        }

        // ---- network
        let (nr, ns, nb): (HashMap<String, f64>, HashMap<String, f64>, HashMap<String, f64>) =
            (q.array("n_recv").into_iter().collect(), q.array("n_sent").into_iter().collect(), q.array("n_bw").into_iter().collect());
        let mut nets: Vec<&String> = nb.iter().filter(|(n, b)| **b > 0.0 && !n.to_lowercase().contains("isatap")).map(|x| x.0).collect();
        nets.sort();
        for n in nets {
            let x = NetIo { name: n.clone(), label: net_label(n), recv: nr.get(n).copied().unwrap_or(0.0), sent: ns.get(n).copied().unwrap_or(0.0), link: nb[n] };
            let g = tr!("网络 · {name}", name = x.label);
            self.push(&mut r, &format!("net_{n}_r"), &g, &tr!("下载"), "MB/s", x.recv / 1e6, "");
            self.push(&mut r, &format!("net_{n}_s"), &g, &tr!("上传"), "MB/s", x.sent / 1e6, "");
            snap.nets.push(x);
        }

        // ---- ACPI thermal zones (what the board reports; often not the CPU itself)
        for (n, x) in q.array("tz") {
            let c = x / 10.0 - 273.15;
            if !tz_shown(&mut self.tz_live, &n, x) {
                continue;
            }
            if c > 1.0 && c < 125.0 {
                self.push(&mut r, &format!("tz_{n}"), &tr!("主板"), &tr!("ACPI 温度区 {name}", name = n), "°C", c, &tr!("主板固件报告的温度，不一定是 CPU 核心温度"));
            }
        }
        if let Some(t) = self.r0.pch.as_ref().and_then(|p| p.read()) {
            self.push(&mut r, "pch_temp", &tr!("主板"), &tr!("芯片组温度 (PCH)"), "°C", t, &tr!("Intel 芯片组自己的温度传感器，主板上管 USB、SATA、网卡等接口的那颗芯片"));
        }

        // ---- fans (Super I/O) and memory module temperatures (SPD hub / TSOD), through PawnIO
        if let Some(f) = &self.r0.fans {
            if self.tick % 2 == 1 || self.r0.last_hwm.fans.is_empty() {
                let s = f.sample();
                let nothing = s.fans.is_empty() && s.temps.is_empty() && s.volts.is_empty();
                if !nothing || scope.missed() & ring0::MISSED_ISA == 0 {
                    if s.locked && !self.r0.last_hwm.locked {
                        util::log(&format!("{}: its monitor ports were locked again by another program, no fan speeds or board voltages", f.chip));
                    }
                    self.r0.last_hwm = s;
                    self.r0.hwm_at = Some(Instant::now());
                } else if !fresh_for(self.r0.hwm_at, 2) {
                    self.r0.last_hwm = superio::Sample::default();
                    gone.push("fans");
                }
            }
            let hwm = self.r0.last_hwm.clone();
            let chip = f.chip.clone();
            let g = tr!("主板 · 风扇（{chip}）", chip);
            for x in &hwm.fans {
                self.push(&mut r, &format!("fan_{}", x.id), &g, &x.label, "RPM", x.rpm as f64, "");
            }
            let g = tr!("主板 · 温度（{chip}）", chip);
            for x in &hwm.temps {
                self.push(&mut r, &format!("sio_t_{}", x.id), &g, &x.label, "°C", x.celsius, "");
            }
            let g = tr!("主板 · 电压（{chip}）", chip);
            let raw_note = tr!("没有这块主板的对照表：这是芯片引脚上的电压，没按主板上的分压电阻换算，只适合看变化");
            for x in &hwm.volts {
                self.push(&mut r, &format!("sio_v_{}", x.id), &g, &x.label, "V", x.volts, if x.raw { &raw_note } else { "" });
            }
            // the board's second chip (ASRock X870E Taichi OCF: +12V / +5V / +3.3V on its own chip)
            if let Some(s) = &hwm.second {
                let chip = s.chip.clone();
                let g = tr!("主板 · 温度（{chip}）", chip = chip.clone());
                for x in &s.temps {
                    self.push(&mut r, &format!("sio2_t_{}", x.id), &g, &x.label, "°C", x.celsius, "");
                }
                let g = tr!("主板 · 电压（{chip}）", chip);
                for x in &s.volts {
                    self.push(&mut r, &format!("sio2_v_{}", x.id), &g, &x.label, "V", x.volts, "");
                }
            }
            // said in the same sample that lost the readings: a report takes one sample only
            if hwm.locked {
                snap.fans_note = tr!("读不到了，主板的温度和电压也是。多半是主板厂商自己的风扇服务又锁上了传感器接口（例如华硕的 AsusFanControlService）。风扇本身不受影响。");
            }
        }
        if let Some(f) = &self.laptop_fans {
            if self.tick % 2 == 1 || self.last_laptop_fans.is_empty() {
                self.last_laptop_fans = f.read();
            }
            let g = tr!("主板 · 风扇（{chip}）", chip = f.chip());
            for (id, rpm) in self.last_laptop_fans.clone() {
                self.push(&mut r, &format!("fan_{id}"), &g, &LaptopFans::label(id), "RPM", rpm as f64, "");
            }
        }
        if self.battery {
            if self.tick % 2 == 1 || self.last_batteries.is_empty() {
                self.last_batteries = crate::battery::batteries();
            }
            let g = tr!("电池");
            let note = tr!("正数是在充电；负数是整台电脑正在从电池取电的功率，由电池自己的电量芯片测量。接着电源、没在充电时是 0");
            for (i, b) in self.last_batteries.clone().iter().enumerate() {
                let k = if i == 0 { "bat".to_string() } else { format!("bat{i}") };
                if b.full > 0 {
                    self.push(&mut r, &format!("{k}_pct"), &g, &tr!("电量"), "%", (b.remaining as f64 * 100.0 / b.full as f64).min(100.0), "");
                }
                if let Some(mw) = b.rate {
                    self.push(&mut r, &format!("{k}_w"), &g, &tr!("充放电功率"), "W", mw as f64 / 1000.0, &note);
                }
                if b.voltage > 0 {
                    self.push(&mut r, &format!("{k}_v"), &g, &tr!("电压"), "V", b.voltage as f64 / 1000.0, "");
                }
            }
        }
        if let Some(d) = &self.r0.dimms {
            if self.tick % 5 == 1 || self.r0.last_dimms.is_empty() && self.r0.last_pmic.is_empty() {
                let t = d.read();
                let p = d.read_pmic();
                let busy = scope.missed() & ring0::MISSED_SMBUS != 0;
                // a reading left out because another program held the SMBus keeps its last value a while
                let keep = busy && fresh_for(self.r0.dimms_at, 5);
                if !t.is_empty() || !busy {
                    self.r0.last_dimms = t;
                    self.r0.dimms_at = Some(Instant::now());
                } else if !keep {
                    self.r0.last_dimms.clear();
                }
                if !p.is_empty() || !busy {
                    self.r0.last_pmic = p;
                } else if !keep {
                    self.r0.last_pmic.clear();
                }
                if busy && !keep {
                    gone.push("memory");
                }
            }
            for (id, slot, t) in self.r0.last_dimms.clone() {
                self.push(&mut r, &format!("dimm_{id}"), &tr!("内存"), &tr!("内存条 {slot} 温度", slot), "°C", t, "");
            }
            for (id, slot, p) in self.r0.last_pmic.clone() {
                for (key, rail, v) in [("vdd", "VDD", p.vdd), ("vddq", "VDDQ", p.vddq), ("vpp", "VPP", p.vpp)] {
                    if let Some(v) = v {
                        self.push(&mut r, &format!("dimm_{id}_{key}"), &tr!("内存"), &tr!("内存条 {slot} {rail} 电压", slot, rail), "V", v, "");
                    }
                }
                if let Some(w) = p.watts {
                    let note = tr!("电压 × 电流，由内存条自己的供电芯片测量，误差大约 1 W");
                    self.push(&mut r, &format!("dimm_{id}_w"), &tr!("内存"), &tr!("内存条 {slot} 功耗", slot), "W", w, &note);
                }
            }
        }
        // a run of samples in which another program held a bus lock: once readings are left out, say
        // for how long and which program has it
        if scope.missed() == 0 {
            self.r0.miss_since = None;
        } else {
            self.r0.miss_since.get_or_insert_with(Instant::now);
        }
        drop(scope);
        self.r0.tell_missing(&mut snap, gone);

        let counts = process_counts();
        snap.sys = SysCounts {
            processes: counts.map(|c| c[0]),
            threads: counts.map(|c| c[1]),
            handles: counts.map(|c| c[2]),
            context_switches: Some(ctx).filter(|x| x.is_finite()),
            system_calls: Some(calls).filter(|x| x.is_finite()),
            uptime: {
                let s = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
                tr!("{n} 天 {time}", n = s / 86400, time = format!("{:02}:{:02}:{:02}", s % 86400 / 3600, s % 3600 / 60, s % 60))
            },
        };
        self.q = Some(q);
        if ask.procs {
            snap.procs = Some(self.tracker.sample());
        }
        // without the graphics card (a laptop's background samples don't wake it) there is no sum
        if !skip_gpu {
            snap.power = self.power.add(&r, &snap.gpus, &snap.cards, Instant::now());
            self.push_power(&mut r, &mut snap.power);
        }
        snap.readings = r;
        snap
    }

    /// The sum as a reading of its own, first in the list.
    fn push_power(&mut self, r: &mut Vec<Reading>, p: &mut power::Power) {
        let (key, unit) = ("pwr_sum", "W");
        if p.total.is_none() && !self.stats.contains_key(key) {
            return;
        }
        let names: Vec<&str> = p.parts.iter().filter(|x| x.watts.is_some()).map(|x| x.name.as_str()).collect();
        let note = tr!("只含能测到的部件：{list}", list = names.join(&tr!("、")));
        let mut one = vec![];
        match p.total {
            Some(w) => self.push(&mut one, key, &tr!("功率"), &tr!("能测到的部件合计"), unit, w, &note),
            None => self.push_blank(&mut one, key, &tr!("功率"), &tr!("能测到的部件合计"), unit, &tr!("有部件暂时没给出功率，等它恢复")),
        }
        (p.max, p.avg) = (Some(one[0].max), Some(one[0].avg));
        r.splice(0..0, one);
    }
}

/// Processes, threads and handles on this PC: one call, while the performance counters for them list
/// every process.
fn process_counts() -> Option<[u32; 3]> {
    use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    let mut p = PERFORMANCE_INFORMATION { cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
    unsafe { GetPerformanceInfo(&mut p, p.cb) }.ok()?;
    Some([p.ProcessCount, p.ThreadCount, p.HandleCount])
}

/// One logical processor per core in turn: measure the real clock, then pause.
fn probe_loop(stop: Arc<AtomicBool>, out: Arc<Mutex<HashMap<u32, u32>>>) {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
    let lps = clock::logical();
    let mut seen = vec![];
    let firsts: Vec<clock::Lp> = lps
        .into_iter()
        .filter(|l| {
            let new = !seen.contains(&l.core);
            seen.push(l.core);
            new
        })
        .collect();
    while !stop.load(Ordering::Relaxed) {
        let on = ctl(|c| c.probing());
        if on {
            for lp in &firsts {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if !ctl(|c| c.probing()) {
                    break;
                }
                if clock::pin(lp) {
                    if let Some(m) = clock::probe(4) {
                        clock::note_peak(&lp.kind, m.round() as u32);
                        if let Ok(mut o) = out.lock() {
                            o.insert(lp.core, m.round() as u32);
                        }
                    }
                }
            }
        } else if let Ok(mut o) = out.lock() {
            o.clear();
        }
        for _ in 0..25 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            // wanted again: don't let somebody who comes back to the page wait
            if !on && ctl(|c| c.probing()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Default)]
struct Shared {
    publisher: Option<sharedmem::Publisher>,
    /// last failed attempt (retried every 30 s)
    failed: Option<Instant>,
}

/// Write the readings into the shared memory while the setting is on; open or close it as needed.
fn publish(sh: &mut Shared, snap: &Snapshot) {
    if !ctl(|c| c.shared) {
        if let Some(p) = sh.publisher.take() {
            util::log(&tr!("共享内存已关闭：{name}", name = p.name));
        }
        sh.failed = None;
        return;
    }
    if sh.publisher.is_none() {
        if sh.failed.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        let admin = util::is_admin();
        match sharedmem::Publisher::open(admin) {
            Ok(p) => {
                util::log(&tr!("共享内存已开启：{name}", name = p.name));
                sh.failed = None;
                sh.publisher = Some(p);
            }
            Err(e) => {
                if sh.failed.is_none() {
                    util::log(&e);
                }
                sh.failed = Some(Instant::now());
                let name = if admin { sharedmem::GLOBAL_NAME } else { sharedmem::LOCAL_NAME };
                sharedmem::set_status(|s| *s = sharedmem::Status { active: false, name: name.into(), count: 0, error: e });
                return;
            }
        }
    }
    let Some(p) = sh.publisher.as_mut() else { return };
    let mut flags = 0;
    if util::is_admin() {
        flags |= sharedmem::FLAG_ADMIN;
    }
    if snap.ring0.is_empty() && snap.ring0_state == "ready" {
        flags |= sharedmem::FLAG_RING0;
    }
    let n = p.write(&snap.readings, flags);
    let name = p.name.clone();
    sharedmem::set_status(|s| *s = sharedmem::Status { active: true, name, count: n, error: String::new() });
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

/// The main window through its handle: Tauri's getters wait for the window's own thread, so a page
/// that is slow to draw would hold up the sampler.
#[derive(Default)]
struct MainWindow(Option<isize>);

impl MainWindow {
    fn state(&mut self, app: &AppHandle) -> (bool, bool) {
        if self.0.is_none() {
            self.0 = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize);
        }
        self.0.map_or((false, false), window_state)
    }
}

/// Whether a window is on screen (not hidden to the tray, not minimized, not on another virtual
/// desktop, where Windows keeps it visible but cloaked), and whether other windows cover all of it:
/// none of 25 points spread over it is its own.
fn window_state(h: isize) -> (bool, bool) {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowRect, IsIconic, IsWindowVisible, WindowFromPoint};
    let h = HWND(h as _);
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4); // stays 0 if it fails
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || cloaked != 0 {
            return (false, false);
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return (true, false);
        }
        let at = |from: i32, to: i32, i: i32| from + (to - from) * (2 * i + 1) / 10;
        let seen = (0..25).any(|n| GetAncestor(WindowFromPoint(POINT { x: at(r.left, r.right, n % 5), y: at(r.top, r.bottom, n / 5) }), GA_ROOT) == h);
        (true, !seen)
    }
}

/// Ends the clock probe with the sampler thread, however that ends. After a panic `running` is
/// cleared too, so opening the monitor again starts a new thread; it used to stay set, and the
/// readings stood still until RigWise was reopened.
struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        if std::thread::panicking() {
            ctl(|c| c.running = false);
        }
    }
}

fn run(app: AppHandle) {
    let clocks = Arc::new(Mutex::new(HashMap::new()));
    let running = Running(Arc::new(AtomicBool::new(false)));
    {
        let (s, c) = (running.0.clone(), clocks.clone());
        std::thread::spawn(move || probe_loop(s, c));
    }
    let mut window = MainWindow::default();
    let mut s = Sampler::new(clocks);
    let mut shared = Shared::default();
    std::thread::sleep(Duration::from_millis(500));
    loop {
        let t0 = Instant::now();
        // the sample's time, for the curves and the recording alike (see `record`)
        let at = chrono::Local::now();
        let quit = ctl(|c| {
            if !c.needed() {
                c.running = false;
                true
            } else {
                false
            }
        });
        if quit {
            break;
        }
        if ctl(|c| std::mem::take(&mut c.reset)) {
            s.stats.clear();
            s.power.reset();
            s.start = Instant::now();
        }
        // where the readings go: the monitor page, the stress tests' page
        let look = ctl(|c| c.want || c.recording());
        if look {
            let (shown, covered) = window.state(&app);
            ctl(|c| (c.shown, c.covered) = (shown, covered));
        }
        let (ask, shown, flyout, background) = ctl(|c| {
            let ask = Ask { procs: c.page() && s.tick % 2 == 0, rates: c.watched() || c.shared, light: !c.watched() && !c.flyout };
            (ask, look && c.shown, c.flyout, c.background)
        });
        let mut snap = s.sample(ask);
        snap.probing = ctl(|c| c.probe);
        snap.background = background;
        record(&snap, at.timestamp_millis().max(0) as u64);
        (snap.logging, snap.log_error) = ctl(|c| {
            let Some(log) = c.log.as_mut() else { return (String::new(), c.log_error.clone()) };
            match log.write(&at.format("%Y-%m-%d %H:%M:%S").to_string(), &snap.readings) {
                Ok(()) => (log.path.to_string_lossy().to_string(), String::new()),
                Err(e) => {
                    // stop rather than go on writing nothing while the window says 正在记录
                    let e = tr!("写不进记录文件 {file}：{e}", file = log.path.display(), e);
                    util::log(&e);
                    c.log = None;
                    c.log_error = e.clone();
                    (String::new(), e)
                }
            }
        });
        publish(&mut shared, &snap);
        // a window closed to the tray, minimized or on another virtual desktop needn't redraw every
        // second: it asks for the history when it comes back
        if shown {
            let _ = app.emit_to("main", "sensors", &snap);
        }
        if flyout {
            let _ = app.emit_to("flyout", "sensors", &snap);
        }
        if let Ok(mut l) = LATEST.lock() {
            *l = Some((Snapshot { procs: None, ..snap }, Instant::now()));
        }
        let spent = t0.elapsed();
        if spent < Duration::from_millis(1000) {
            std::thread::sleep(Duration::from_millis(1000) - spent);
        }
    }
}

/// The video memory row's name with the total: whole GB from 10 GB up, one decimal below, so an
/// integrated GPU's 512 MB frame buffer (Radeon 610M, BD790i) doesn't read "0 GB total".
fn vram_label(integrated: bool, total_gb: f64) -> String {
    match (integrated, total_gb >= 10.0) {
        (true, true) => tr!("专用显存占用（共 {t:.0} GB）", t = total_gb),
        (true, false) => tr!("专用显存占用（共 {t:.1} GB）", t = total_gb),
        (false, true) => tr!("显存占用（共 {t:.0} GB）", t = total_gb),
        (false, false) => tr!("显存占用（共 {t:.1} GB）", t = total_gb),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sleeping_card_keeps_its_rows() {
        use crate::adlx::CardLive;
        let mut s = super::Sampler::new(Default::default());
        let mut row = |gpu: &CardLive, end: &str, v: Option<f64>| {
            let mut out = vec![];
            s.push_card(&mut out, gpu, end, "g", "l", "W", v, "note");
            out.pop()
        };
        let awake = CardLive { key: "arc0".into(), known: vec!["temp", "pwr"], ..Default::default() };
        assert_eq!(row(&awake, "temp", Some(31.0)).unwrap().value, 31.0);
        // asleep: the row is there without a value and keeps its highest one
        let r = row(&CardLive { asleep: true, ..awake.clone() }, "temp", None).unwrap();
        assert!(r.value.is_nan() && r.max == 31.0 && r.note.is_empty() && r.key == "arc0_temp");
        // what the card never gave has no row
        assert!(row(&awake, "fan", None).is_none());
        // a chip's power left out says why, the other rows don't
        let odd = CardLive { odd_power: true, ..awake.clone() };
        let r = row(&odd, "pwr", None).unwrap();
        assert!(r.value.is_nan() && r.max.is_nan() && !r.note.is_empty() && r.note != "note");
        assert!(row(&odd, "temp", None).unwrap().note.is_empty());
    }

    /// Known monitoring programs by exe name (as `procs::exe_names` gives them), each named once.
    #[test]
    fn bus_users_by_exe() {
        let exes: Vec<String> = ["explorer", "hwinfo64", "l-connect-service", "cpuz_x64", "hwinfo32", "rigwise"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::bus_users(&exes), ["CPU-Z", "HWiNFO", "L-Connect 3"]);
        assert_eq!(super::bus_users(&["cp3".to_string(), "cp3".to_string()]), ["CP3"]);
        assert!(super::bus_users(&["hwinfo64x".to_string(), "cpuz_x64_old".to_string()]).is_empty());
    }

    /// The process that has a lock by its path: a known monitor's name, else the file name, with the
    /// program's folder where that says more.
    #[test]
    fn programs_are_named_like_people_know_them() {
        let name = |p: &str| super::program_name(p).unwrap_or_default();
        assert_eq!(name(r"C:\Program Files\HWiNFO64\HWiNFO64.EXE"), "HWiNFO");
        assert_eq!(name(r"C:\Program Files\L-Connect 3\L-Connect-Service.exe"), "L-Connect 3");
        assert_eq!(name(r"C:\Program Files (x86)\MSI\MSI Center\CC_Engine_x64.exe"), "MSI Center");
        assert_eq!(name(r"C:\Program Files\TRCCCAP\HWINFO.exe"), "HWINFO.exe (TRCCCAP)");
        assert_eq!(name(r"D:\TRCC\bin\HWINFO.exe"), "HWINFO.exe (TRCC)");
        assert_eq!(name(r"C:\Program Files (x86)\ASUS\Aac\AacKingstonDramHal_x64.exe"), "AacKingstonDramHal_x64.exe (ASUS)");
        assert_eq!(name(r"C:\Users\someone\AppData\Local\Programs\Fan Tool\x64\reader.exe"), "reader.exe (Fan Tool)");
        // the folder says nothing new, or nothing at all
        assert_eq!(name(r"C:\Program Files\RigWise\RigWise.exe"), "RigWise.exe");
        assert_eq!(name(r"C:\Program Files\Info Hub - RYUO IV\Info Hub.exe"), "Info Hub.exe");
        assert_eq!(name(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"), "powershell.exe");
        assert_eq!(name(r"C:\Users\someone\Desktop\reader.exe"), "reader.exe");
        assert_eq!(name(r"reader.exe"), "reader.exe");
        assert_eq!(super::program_name(""), None);
    }

    /// The note names who kept the locks, not who took one for a moment once they came free; two
    /// programs that block each other are both named, and a new one takes over within seconds.
    #[test]
    fn the_program_that_kept_the_lock_is_named() {
        let looks = |l: &[&[&str]]| l.iter().map(|n| n.iter().map(|s| s.to_string()).collect::<Vec<_>>()).collect::<std::collections::VecDeque<_>>();
        let who = |l: &[&[&str]]| super::had_the_locks(&looks(l));
        assert_eq!(who(&[&["a.exe"]]), ["a.exe"]);
        assert_eq!(who(&[&["a.exe"], &["a.exe"], &["a.exe"], &["b.exe"]]), ["a.exe"]);
        assert_eq!(who(&[&["b.exe", "a.exe"], &["a.exe"], &["b.exe"], &["a.exe", "b.exe"]]), ["a.exe", "b.exe"]);
        assert_eq!(who(&[&["a.exe"], &["a.exe"], &["a.exe"], &["a.exe"], &["a.exe"], &["a.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"]]), ["a.exe", "b.exe"]);
        assert_eq!(who(&[&["a.exe"], &["a.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"], &["b.exe"]]), ["b.exe"]);
        assert_eq!(who(&[&["a.exe"], &["b.exe"], &["c.exe"], &["d.exe"]]), ["a.exe", "b.exe", "c.exe", "d.exe"]);
    }

    /// A part that opens a second later is no news; from `TELL_AFTER` on the page hears of it.
    #[test]
    fn a_short_wait_is_not_told() {
        use super::{Duration, Instant};
        let mut r0 = super::Ring0Mon::default();
        let mut told = |ago: Duration| {
            r0.dimm_part.busy = Instant::now().checked_sub(ago);
            let mut snap = super::Snapshot::default();
            r0.tell_missing(&mut snap, vec![]);
            (snap.bus_busy, snap.bus_missing)
        };
        assert_eq!(told(Duration::from_millis(1500)), (0, vec![]));
        assert_eq!(told(super::TELL_AFTER + Duration::from_millis(100)), (3, vec!["memory"]));
    }

    /// The effective clock on AMD: 4 % more at 104 MHz, unchanged at 100 MHz and where Windows gives
    /// the logical processors different nominal clocks.
    #[test]
    fn effective_clock_follows_a_raised_bus_clock() {
        let by = |f: &[f64], tsc: f64| super::raised_by(f.iter().copied(), tsc);
        // 9800X3D at 104 MHz: 4700 × 114.6 % read 5386 MHz, the busy core ran at about 5590
        assert!((4700.0 * 1.146 * by(&[4700.0; 16], 4888.0) - 5601.6).abs() < 1.0);
        assert_eq!(by(&[4201.0; 32], 4200.0), 1.0); // 7950X3D
        assert_eq!(by(&[4100.0, 3200.0], 4264.0), 1.0);
        assert_eq!(by(&[], 4888.0), 1.0);
        assert_eq!(by(&[4700.0; 16], 0.0), 1.0);
    }

    /// A part whose bus lock another program has: the sampler goes on without waiting, the part opens
    /// once the lock is free, and `busy` says since when in between.
    #[test]
    fn a_part_opens_once_its_lock_is_free() {
        use super::{Part, ring0::BusLock};
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::{Duration, Instant};
        let name = format!(r"Local\RigWiseTest.Part.{}", std::process::id());
        let (held_tx, held_rx) = mpsc::channel();
        let (free_tx, free_rx) = mpsc::channel::<()>();
        let n = name.clone();
        let holder = std::thread::spawn(move || {
            let l = BusLock::take(&n, 0).expect("free lock");
            held_tx.send(()).unwrap();
            let _ = free_rx.recv();
            drop(l);
        });
        held_rx.recv().unwrap();
        let tries = Arc::new(AtomicU32::new(0));
        let free = |n: &str| {
            let n = n.to_string();
            std::thread::spawn(move || BusLock::take(&n, 0).is_some()).join().unwrap()
        };
        let open = || {
            let (n, tries) = (name.clone(), tries.clone());
            move |held: Option<BusLock>| {
                tries.fetch_add(1, Ordering::SeqCst);
                let waited = held.is_some();
                let got = BusLock::take(&n, 100).map(|_| 42).ok_or("taken");
                // the lock it waited for isn't let go before the part is open
                assert!(!waited || !free(&n), "another program could take the lock while the part opened");
                got
            }
        };
        let mut part: Part<i32, &'static str> = Part::default();
        part.start(false, &name, open());
        assert!(part.trying.is_none(), "not due, and no try met a taken lock");
        // one sample a "second": none of them waits, however long the lock stays taken
        let took = std::cell::RefCell::new(vec![]);
        let mut sample = |due: bool| {
            let t = Instant::now();
            part.start(due, &name, open());
            let got = part.opened("test", t, || "test".into());
            took.borrow_mut().push(t.elapsed());
            (got, part.busy)
        };
        assert_eq!(sample(true), (None, None));
        let t = Instant::now();
        let busy = loop {
            assert!(t.elapsed() < Duration::from_secs(5), "the first try doesn't meet the taken lock");
            std::thread::sleep(Duration::from_millis(50));
            let (got, busy) = sample(false);
            assert_eq!(got, None);
            if let Some(b) = busy {
                break b;
            }
        };
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(sample(false), (None, Some(busy)));
        }
        // a sample that waited for the lock would take the 100 ms of a try, and each of them would: with
        // the other tests running, a single one can come late by itself (85 ms on the AERO 15, 2026-12-25)
        let mut took = took.take();
        took.sort();
        assert!(took[took.len() / 2] < Duration::from_millis(60), "the samples waited: {took:?}");
        assert_eq!(tries.load(Ordering::SeqCst), 1, "the second try waits for the lock before it opens anything");
        free_tx.send(()).unwrap();
        holder.join().unwrap();
        let t = Instant::now();
        let got = loop {
            if let (Some(r), busy) = sample(false) {
                assert_eq!(busy, None);
                break r;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "not opened though the lock is free");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(got, Ok(42));
        assert_eq!(tries.load(Ordering::SeqCst), 2);
        assert!(free(&name), "the lock is given back once the part is open");
    }

    /// A try whose monitor is gone (page closed, driver turned off) opens nothing any more; one that
    /// fails while the lock is free says why.
    #[test]
    fn a_part_gives_up_with_its_monitor() {
        use super::{Part, ring0::BusLock};
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::{Duration, Instant};
        let name = format!(r"Local\RigWiseTest.PartGone.{}", std::process::id());
        let tries = Arc::new(AtomicU32::new(0));
        let open = || {
            let tries = tries.clone();
            move |_held: Option<BusLock>| {
                tries.fetch_add(1, Ordering::SeqCst);
                Err::<i32, _>("no such chip")
            }
        };
        let mut part: Part<i32, &'static str> = Part::default();
        part.start(true, &name, open());
        assert_eq!(part.opened("test", Instant::now() + Duration::from_secs(5), || "test".into()), Some(Err("no such chip")));
        assert!(part.busy.is_none() && part.trying.is_none());
        let (held_tx, held_rx) = mpsc::channel();
        let (free_tx, free_rx) = mpsc::channel::<()>();
        let n = name.clone();
        let holder = std::thread::spawn(move || {
            let l = BusLock::take(&n, 0).expect("free lock");
            held_tx.send(()).unwrap();
            let _ = free_rx.recv();
            drop(l);
        });
        held_rx.recv().unwrap();
        part.busy = Some(Instant::now()); // as after a try that met the taken lock
        part.start(false, &name, open());
        std::thread::sleep(Duration::from_millis(50));
        drop(part);
        free_tx.send(()).unwrap();
        holder.join().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(tries.load(Ordering::SeqCst), 1);
    }

    /// The header waits for the first samples; a reading that turns up after that starts a second
    /// part with every column so far plus the new one; nothing is dropped, also when stopped early.
    /// The power log holds the readings in watts only, and nothing until there is one.
    #[test]
    fn power_log_has_only_watts() {
        use super::*;
        let path = std::env::temp_dir().join(format!("rigwise_power_log_{}.csv", std::process::id()));
        let r = |key: &str, unit: &str, value: f64| Reading { key: key.into(), label: key.into(), unit: unit.into(), value, ..Default::default() };
        let mut log = CsvLog::new(path.clone(), std::fs::File::create(&path).unwrap(), true);
        log.write("t0", &[r("cpu_temp", "°C", 50.0)]).unwrap();
        for i in 0..CSV_SETTLE + 1 {
            log.write(&format!("t{}", i + 1), &[r("pwr_sum", "W", 120.5), r("cpu_temp", "°C", 50.0), r("cpu_pwr", "W", 80.5), r("gpu0_pwr", "W", 40.0)]).unwrap();
        }
        log.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!((lines.len(), lines[1]), (CSV_SETTLE + 2, "t1,120.50,80.50,40.00"));
        assert!(!lines[0].contains("cpu_temp") && lines[0].contains("gpu0_pwr (W)"));
        drop(log);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn new_readings_start_a_new_part() {
        use super::{CsvLog, Reading, CSV_SETTLE};
        let dir = std::env::temp_dir().join(format!("rw-csv-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = |k: &str, v: f64| Reading { key: k.into(), group: "G".into(), label: k.into(), value: v, ..Default::default() };
        let first = dir.join("log.csv");
        let mut log = CsvLog::new(first.clone(), std::fs::File::create(&first).unwrap(), false);
        log.write("12:00:00", &[r("a", 1.0)]).unwrap();
        log.write("12:00:00", &[r("a", 2.0), r("c", 9.0)]).unwrap(); // a clock that starts late, within the settling time
        for i in 2..CSV_SETTLE {
            log.write("12:00:00", &[r("a", i as f64 + 1.0)]).unwrap();
        }
        log.write("12:00:00", &[r("a", 7.0), r("b", 4.0)]).unwrap();
        log.write("12:00:00", &[r("b", 5.0)]).unwrap();
        let one = std::fs::read_to_string(&first).unwrap();
        let two = std::fs::read_to_string(dir.join("log_2.csv")).unwrap();
        assert_eq!(one.lines().count(), 1 + CSV_SETTLE, "{one}");
        assert!(one.lines().next().unwrap().ends_with("G a,G c"), "{one}");
        assert!(one.lines().nth(2).unwrap().ends_with("2.00,9.00"), "{one}");
        assert!(two.lines().next().unwrap().ends_with("G a,G c,G b"), "{two}");
        assert!(two.lines().nth(1).unwrap().ends_with("7.00,,4.00"), "{two}");
        assert!(two.lines().nth(2).unwrap().ends_with(",,5.00"), "{two}");
        assert_eq!(log.path, dir.join("log_2.csv"));
        drop(log);
        // stopped after two samples: both are in the file
        let short = dir.join("short.csv");
        let mut log = CsvLog::new(short.clone(), std::fs::File::create(&short).unwrap(), false);
        log.write("12:00:00", &[r("a", 1.0)]).unwrap();
        log.write("12:00:00", &[r("a", 2.0)]).unwrap();
        drop(log);
        assert_eq!(std::fs::read_to_string(&short).unwrap().lines().count(), 3);
        // finished (stop or exit) after two samples: both are in the file at once, and only once
        let fin = dir.join("finish.csv");
        let mut log = CsvLog::new(fin.clone(), std::fs::File::create(&fin).unwrap(), false);
        log.write("12:00:00", &[r("a", 1.0)]).unwrap();
        log.write("12:00:00", &[r("a", 2.0)]).unwrap();
        log.finish().unwrap();
        assert_eq!(std::fs::read_to_string(&fin).unwrap().lines().count(), 3);
        drop(log);
        assert_eq!(std::fs::read_to_string(&fin).unwrap().lines().count(), 3);
        // a write that fails is reported (a file opened read-only can't be written)
        let ro = dir.join("readonly.csv");
        std::fs::write(&ro, b"").unwrap();
        let mut log = CsvLog::new(ro.clone(), std::fs::File::open(&ro).unwrap(), false);
        log.write("12:00:00", &[r("a", 1.0)]).unwrap();
        assert!(log.finish().is_err());
        log.early.clear();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Memory in use as Task Manager counts it, five times a second apart, to hold against Task
    /// Manager's Memory line: cargo test --lib live_memory_now -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_memory_now() {
        for _ in 0..5 {
            let (used, total) = super::memory_now().expect("memory");
            println!("{:.1} / {:.1} GB ({:.0} %)", used as f64 / 1073741824.0, total as f64 / 1073741824.0, used as f64 * 100.0 / total as f64);
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    #[test]
    fn curves_keep_seconds_and_minutes() {
        use super::{Reading, Snapshot, history_at, kept, record};
        assert!(kept("bat_pct") && kept("bat_w") && !kept("bat_v"));
        assert!(kept("cpu_tctl") && kept("gpu0_temp") && kept("amd1_tbp") && kept("disk2_act") && kept("net_Wi-Fi_r") && kept("eng_Intel(R) UHD"));
        assert!(!kept("cpu_kernel") && !kept("gpu0_clk") && !kept("disk2_resp") && !kept("fan_x") && !kept("gpux_temp"));
        let snap = |v: f64| Snapshot { readings: vec![Reading { key: "cpu_pwr".into(), value: v, ..Default::default() }, Reading { key: "ctx".into(), value: v, ..Default::default() }], ..Default::default() };
        let record = |s: &Snapshot, sec: u64| record(s, sec * 1000);
        // minute 1000 (t = 60000…60059): 10 samples, a 5-second gap, then 2 more
        let t0 = 60_000;
        for i in 0..10 {
            record(&snap(i as f64), t0 + i);
        }
        record(&snap(50.0), t0 + 15);
        record(&snap(50.0), t0 + 15); // the same second twice counts once
        record(&snap(60.0), t0 + 16);
        let h = history_at(t0 + 16, 20, &[]);
        assert_eq!(h.step, 1);
        let v = &h.avg["cpu_pwr"];
        assert_eq!(v.len(), 20);
        assert_eq!(v[3], Some(0.0)); // t0 + 0 is slot 3 of t0-3 … t0+16
        assert_eq!(v[12], Some(9.0));
        assert_eq!(v[13], None); // the gap
        assert_eq!(v[18..], [Some(50.0), Some(60.0)]);
        assert!(!h.avg.contains_key("ctx"));
        // next minute: the finished one becomes a 1-minute slot, the running one is included too
        record(&snap(100.0), t0 + 61);
        // nothing about CPU load in these samples: no recent CPU power either
        assert!(super::cpu_power_from(&history_at(t0 + 61, 600, &[])).is_none());
        assert_eq!(super::net_label("Intel[R] Wi-Fi 6 AX201 160MHz"), "Intel(R) Wi-Fi 6 AX201 160MHz");
        assert_eq!(super::net_label("vEthernet [Default Switch]"), "vEthernet (Default Switch)");
        let h = history_at(t0 + 61, 3600, &["cpu_pwr".to_string()]);
        assert_eq!(h.step, 60);
        let (a, m) = (&h.avg["cpu_pwr"], &h.max["cpu_pwr"]);
        assert_eq!(a.len(), 60);
        assert_eq!(a[58], Some(12.92)); // (0+…+9 + 50 + 60) / 12 = 155 / 12
        assert_eq!(m[58], Some(60.0));
        assert_eq!((a[59], m[59]), (Some(100.0), Some(100.0)));
        assert_eq!(a[57], None);
        // ten minutes later the 1-second values are gone, the minutes stay
        let h = history_at(t0 + 61 + 700, 60, &[]);
        assert!(!h.avg.contains_key("cpu_pwr"));
        // the clock set back five seconds by a time sync: only those seconds are measured again
        for i in 0..90 {
            record(&snap(20.0), t0 + 1000 + i);
        }
        for i in 85..100 {
            record(&snap(30.0), t0 + 1000 + i);
        }
        let h = history_at(t0 + 1099, 100, &[]);
        assert_eq!(h.avg["cpu_pwr"].iter().filter(|v| **v == Some(20.0)).count(), 85);
        assert_eq!(h.avg["cpu_pwr"].iter().filter(|v| **v == Some(30.0)).count(), 15);
        let h = history_at(t0 + 1099, 3600, &[]);
        assert_eq!(h.avg["cpu_pwr"].iter().flatten().count(), 5); // minutes 0, 1, 16, 17 and 18
        // the clock set back six hours: the curves go on from there
        let back = t0 - 6 * 3600;
        record(&snap(50.0), back);
        record(&snap(60.0), back + 1);
        let h = history_at(back + 1, 20, &[]);
        assert_eq!(h.avg.values().next().map(|v| v.iter().flatten().count()), Some(2));
    }

    /// The gaps of the 9800X3D (2026-12-24), replayed: a sample every 1.003 s that takes 0.10 or 0.28 s.
    /// With the time after each sample, 8 of the 67 steps stayed in the same second and 8 skipped one.
    #[test]
    fn curves_without_holes() {
        use super::{Reading, Snapshot, history_at, record};
        let snap = |v: f64| Snapshot { readings: vec![Reading { key: "cpu_temp".into(), value: v, ..Default::default() }], ..Default::default() };
        let keys = ["cpu_temp".to_string()];
        let started = |i: u64| 9_000_000_850 + i * 1003;
        let steps = |at: &dyn Fn(u64) -> u64| (1..68).map(|i| at(i) / 1000 - at(i - 1) / 1000).collect::<Vec<_>>();
        let done = steps(&|i| started(i) + if i % 2 == 0 { 280 } else { 100 });
        assert_eq!((done.iter().filter(|s| **s == 0).count(), done.iter().filter(|s| **s == 2).count()), (8, 8));
        // now: no second twice, and the one skipped as the samples drift past it is joined
        let now = steps(&started);
        assert_eq!((now.iter().filter(|s| **s == 0).count(), now.iter().filter(|s| **s == 2).count()), (0, 1));
        for i in 0..68 {
            record(&snap(i as f64), started(i));
        }
        let end = started(67) / 1000;
        let v = &history_at(end, 69, &keys).avg["cpu_temp"];
        assert!(v.iter().all(|x| x.is_some()), "{v:?}");
        assert_eq!((v[0], v[49], v[50], v[51], v[68]), (Some(0.0), Some(49.0), Some(50.0), Some(50.0), Some(67.0)));
        // asked for before the running sample's second is over: still up to the newest one
        assert_eq!(history_at(end + 1, 69, &keys).now, end);
        // the joined second counts once in the minutes
        let h = history_at(end, 3600, &keys);
        assert_eq!(h.max["cpu_temp"].iter().flatten().last(), Some(&67.0));
        // a sample that hung for 1.6 s and a pause of 5 s stay gaps
        record(&snap(70.0), 9_000_100_900);
        record(&snap(71.0), 9_000_102_500);
        record(&snap(72.0), 9_000_107_500);
        let v = &history_at(9_000_107, 8, &keys).avg["cpu_temp"];
        assert_eq!(v[..], [Some(70.0), None, Some(71.0), None, None, None, None, Some(72.0)]);
        // the clock set back while running: nothing is joined across it
        record(&snap(80.0), 9_000_100_400);
        record(&snap(81.0), 9_000_101_400);
        let v = &history_at(9_000_101, 4, &keys).avg["cpu_temp"];
        assert_eq!(v[2..], [Some(80.0), Some(81.0)]);
    }

    /// A graphics card's voltage while it idles: the row and the recording's column stay, the value,
    /// which the driver gets wrong then, doesn't show, and lowest / highest / average don't count it.
    #[test]
    fn blank_readings_keep_their_place() {
        use super::{CsvLog, Reading, Sampler, CSV_SETTLE};
        let mut s = Sampler::new(Default::default());
        let row = |s: &mut Sampler, v: Option<f64>| {
            let mut r: Vec<Reading> = vec![];
            s.push(&mut r, "amd0_temp", "G", "temp", "°C", 50.0, "");
            match v {
                Some(v) => s.push(&mut r, "amd0_volt", "G", "volt", "mV", v, "n"),
                None => s.push_blank(&mut r, "amd0_volt", "G", "volt", "mV", "n"),
            }
            r
        };
        let r = row(&mut s, None);
        assert!(r[1].value.is_nan() && r[1].min.is_nan() && r[1].avg.is_nan());
        // the page gets null, not a number
        assert!(serde_json::to_value(&r[1]).unwrap()["value"].is_null());
        row(&mut s, Some(700.0));
        row(&mut s, Some(800.0));
        let r = row(&mut s, None);
        assert!(r[1].value.is_nan());
        assert_eq!((r[1].min, r[1].max, r[1].avg), (700.0, 800.0, 750.0));
        // recorded: one file, the column there from the start, empty while idle
        let dir = std::env::temp_dir().join(format!("rw-csv-blank-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.csv");
        let mut log = CsvLog::new(path.clone(), std::fs::File::create(&path).unwrap(), false);
        for i in 0..CSV_SETTLE + 2 {
            let r = row(&mut s, (i == CSV_SETTLE).then_some(750.0));
            log.write(&format!("12:00:0{i}"), &r).unwrap();
        }
        log.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1 + CSV_SETTLE + 2, "{text}");
        assert!(lines[0].ends_with("G temp (°C),G volt (mV)"), "{text}");
        assert_eq!((lines[1], lines[1 + CSV_SETTLE], lines[2 + CSV_SETTLE]), ("12:00:00,50.00,", "12:00:05,50.00,750.00", "12:00:06,50.00,"));
        assert!(!dir.join("log_2.csv").exists());
        drop(log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thermal_zone_placeholder() {
        let mut live = std::collections::HashSet::new();
        // a zone stuck at 27.85 °C stays hidden
        assert!(!super::tz_shown(&mut live, r"\_tz.tz00", 3010.0));
        assert!(!super::tz_shown(&mut live, r"\_tz.tz00", 3010.0));
        // a real one is shown, also when it later passes 27.85 °C
        assert!(super::tz_shown(&mut live, r"\_tz.cpuz", 3112.0));
        assert!(super::tz_shown(&mut live, r"\_tz.cpuz", 3010.0));
    }

    #[test]
    fn laptop_card_fan() {
        use super::card_fan;
        let mut live = Default::default();
        // a laptop's card whose driver never sees the fan
        assert_eq!((card_fan(&mut live, true, "amd1", 0), card_fan(&mut live, true, "amd1", 0)), (None, None));
        // a card with a fan of its own in a box beside the laptop: 0 is a stopped fan once it has turned
        assert_eq!(card_fan(&mut live, true, "arc1", 1200), Some(1200));
        assert_eq!((card_fan(&mut live, true, "arc1", 0), card_fan(&mut live, true, "amd1", 0)), (Some(0), None));
        // a desktop card is believed from the start
        assert_eq!(card_fan(&mut Default::default(), false, "amd0", 0), Some(0));
    }

    /// The row of such a card comes once, with the first real speed, and stays when the fan stops
    /// again: a recording gets one new part with the column in it, not one per stop.
    #[test]
    fn laptop_card_fan_row_stays() {
        use super::{card_fan, kept, CsvLog, Reading, Sampler, CSV_SETTLE};
        let dir = std::env::temp_dir().join(format!("rw-csv-fan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.csv");
        let mut log = CsvLog::new(path.clone(), std::fs::File::create(&path).unwrap(), false);
        let (mut s, mut live) = (Sampler::new(Default::default()), Default::default());
        let mut shown = vec![];
        let speeds = [&[0; CSV_SETTLE + 1][..], &[1200, 0, 0, 900, 0]].concat();
        for (i, rpm) in speeds.iter().enumerate() {
            let mut r: Vec<Reading> = vec![];
            s.push(&mut r, "amd0_temp", "G", "temp", "°C", 50.0, "");
            if let Some(x) = card_fan(&mut live, true, "amd0", *rpm) {
                s.push(&mut r, "amd0_fan", "G", "fan", "rpm", x as f64, "");
            }
            shown.push(r.len() == 2);
            log.write(&format!("t{i}"), &r).unwrap();
        }
        log.finish().unwrap();
        assert_eq!(shown, [&[false; CSV_SETTLE + 1][..], &[true; 5]].concat());
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        assert!(!read("log.csv").contains("fan"));
        assert_eq!(read("log.csv").lines().count(), 1 + CSV_SETTLE + 1);
        let part = read("log_2.csv");
        let lines: Vec<&str> = part.lines().collect();
        assert!(lines[0].ends_with("G temp (°C),G fan (rpm)"), "{part}");
        assert_eq!(lines[1..], ["t6,50.00,1200.00", "t7,50.00,0.00", "t8,50.00,0.00", "t9,50.00,900.00", "t10,50.00,0.00"]);
        assert!(!dir.join("log_3.csv").exists());
        // no curve is kept for a card's fan
        assert!(!kept("amd0_fan"));
        drop(log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn energy_meter_names() {
        use super::{Emi, emi_kind};
        // as PDH lists them on a Ryzen 9 7950X3D (Windows 11 26H2)
        assert_eq!(emi_kind("RAPL_Package0_PKG"), Some(Emi::Package));
        assert_eq!(emi_kind("rapl_package0_core28_core"), Some(Emi::Core(28)));
        assert_eq!(emi_kind("RAPL_Package0_PP0"), Some(Emi::Cores));
        assert_eq!(emi_kind("RAPL_Package0_PP1"), Some(Emi::Graphics));
        assert_eq!(emi_kind("_Total"), None);
        assert_eq!(emi_kind("RAPL_Package1_PKG"), None);
        assert_eq!(emi_kind("RAPL_Package0_DRAM"), None);
    }

    #[test]
    fn energy_meter_core_numbers() {
        use super::emi_core_owner;
        // 8 cores with SMT: logical processors 2k and 2k + 1 are core k
        let smt: Vec<(u32, u32)> = (0..16).map(|lp| (lp, lp / 2)).collect();
        // 9700X: Core0..Core7, named after the core
        let by_core: Vec<u32> = (0..8).collect();
        let m = emi_core_owner(&by_core, &smt);
        assert_eq!((m[&3], m[&7], m.len()), (3, 7, 8));
        // 9800X3D: Core0, Core2 … Core14, named after the core's first logical processor
        let by_lp: Vec<u32> = (0..8).map(|c| c * 2).collect();
        let m = emi_core_owner(&by_lp, &smt);
        assert_eq!((m[&0], m[&2], m[&6], m[&14], m.len()), (0, 1, 3, 7, 8));
        // without SMT both namings are the same
        let one: Vec<(u32, u32)> = (0..8).map(|c| (c, c)).collect();
        assert_eq!(emi_core_owner(&by_core, &one)[&5], 5);
        // a number that names no logical processor is dropped, not guessed
        assert_eq!(emi_core_owner(&[0, 2, 40], &smt).get(&40), None);
    }

    #[test]
    fn gpu_names_match_loosely() {
        assert!(super::same_gpu("AMD Radeon(TM) 780M Graphics", "AMD Radeon 780M Graphics"));
        assert!(super::same_gpu("AMD Radeon RX 9070 XT", "amd radeon  RX 9070 XT"));
        assert!(!super::same_gpu("AMD Radeon RX 9070 XT", "AMD Radeon RX 9070"));
    }

    #[test]
    fn a_new_adapter_luid_is_noticed() {
        let a = |k: &str| (k.to_string(), "card".to_string(), false);
        let set = |v: &[&'static str]| v.iter().copied().collect::<std::collections::BTreeSet<&str>>();
        // "sw" is the software renderer: never in the list, no reason to read it again
        let start = super::adapter_diff(&[a("old"), a("igpu")], &set(&["old", "igpu", "sw"]));
        assert_eq!(start, (vec![], vec!["sw".to_string()]));
        // the driver was replaced: the card is back under another LUID
        let swapped = super::adapter_diff(&[a("old"), a("igpu")], &set(&["new", "igpu", "sw"]));
        assert_eq!(swapped, (vec!["old".to_string()], vec!["new".to_string(), "sw".to_string()]));
        assert_ne!(start, swapped);
        assert_eq!(super::adapter_diff(&[a("new"), a("igpu")], &set(&["new", "igpu", "sw"])), start);
    }

    /// The CPU load that is left when the performance counters are broken.
    #[test]
    fn cpu_load_without_counters() {
        let mut c = super::CpuLoad::default();
        assert_eq!(c.next(), None); // needs two readings
        let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < end {
            std::hint::spin_loop();
        }
        assert!(c.next().is_none_or(|x| x > 0.0 && x <= 100.0));
    }

    #[test]
    fn engine_names_of_every_vendor() {
        let n = super::engine_name;
        assert_eq!(n("3D"), Some(tr!("3D 渲染")));
        assert_eq!(n("High Priority 3D"), Some(tr!("3D 渲染")));
        assert_eq!(n("Compute 0"), Some(tr!("计算")));
        assert_eq!(n("High Priority Compute"), Some(tr!("计算")));
        assert_eq!(n("Compute_1"), Some(tr!("计算")));
        assert_eq!(n("Video Codec 0"), Some(tr!("视频编解码")));
        assert_eq!(n("VideoDecode"), Some(tr!("视频解码")));
        assert_eq!(n("Video JPEG 0"), None);
        assert_eq!(n("Security 1"), None);
        assert_eq!(n("Timer 0"), None);
    }

    /// Who gets what: a window that is minimized, in the tray, on another virtual desktop or behind a
    /// game costs no clock measurement, and all but the last no process list; a recording and a stress test go on whatever it does.
    #[test]
    fn who_is_measured_for() {
        use super::Ctl;
        let all = |c: &Ctl| (c.page(), c.watched(), c.probing(), c.needed());
        let page = Ctl { probe: true, want: true, shown: true, ..Default::default() };
        assert_eq!(all(&page), (true, true, true, true));
        assert_eq!(all(&Ctl { covered: true, ..page }), (true, true, false, true));
        let away = Ctl { probe: true, want: true, ..Default::default() };
        assert_eq!(all(&away), (false, false, false, true), "minimized with the page open");
        let test = Ctl { probe: true, want: true, holds: 1, ..Default::default() };
        assert_eq!(all(&test), (false, true, true, true), "a stress test in a minimized window");
        assert_eq!(all(&Ctl { covered: true, ..test }), (false, true, true, true));
        assert!(!Ctl { want: true, shown: true, holds: 1, ..Default::default() }.probing(), "switched off on the page");
        let background = Ctl { probe: true, background: true, shared: true, ..Default::default() };
        assert_eq!(all(&background), (false, false, false, true));
        assert!(!Ctl { probe: true, shown: true, ..Default::default() }.needed());
    }

    /// The counts from one call against the performance counters, and the rates' first reading.
    #[test]
    fn counts_without_listing_processes() {
        let [procs, threads, handles] = super::process_counts().unwrap();
        assert!(procs > 20 && threads > procs && handles > threads, "{procs} {threads} {handles}");
        let mut q = crate::pdh::Query::new().unwrap();
        q.add("p", r"\System\Processes");
        q.add("t", r"\System\Threads");
        q.collect();
        let near = |a: f64, b: u32| (a - b as f64).abs() < b as f64 * 0.1;
        assert!(q.value("p").is_none_or(|p| near(p, procs)) && q.value("t").is_none_or(|t| near(t, threads)));
    }

    /// Every titled window of this desktop as the sampler would judge it, from the front to the back:
    /// `cargo test --lib live_window_states -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_window_states() {
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
        unsafe extern "system" fn each(h: HWND, _: LPARAM) -> windows::core::BOOL {
            let mut t = [0u16; 80];
            let n = unsafe { GetWindowTextW(h, &mut t) } as usize;
            if n > 0 && unsafe { IsWindowVisible(h) }.as_bool() {
                let (shown, covered) = super::window_state(h.0 as isize);
                println!("shown {shown:5}  covered {covered:5}  {}", String::from_utf16_lossy(&t[..n]));
            }
            true.into()
        }
        let t0 = std::time::Instant::now();
        let _ = unsafe { EnumWindows(Some(each), LPARAM(0)) };
        println!("{:?}", t0.elapsed());
    }

    /// Who has the three bus locks: Windows is asked every 20 ms for 10 s (no admin rights needed, the
    /// locks aren't touched). `cargo test --lib live_bus_holders -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bus_holders() {
        use super::{Instant, procs, ring0};
        let locks = [ring0::LOCK_PCI, ring0::LOCK_ISA, ring0::LOCK_SMBUS];
        let mut seen: Vec<std::collections::BTreeMap<String, (u32, u32, u32)>> = vec![Default::default(); 3];
        let (t0, mut looks) = (Instant::now(), 0);
        while t0.elapsed().as_secs() < 10 {
            looks += 1;
            for (lock, seen) in locks.iter().zip(&mut seen) {
                let who = ring0::lock_holder(lock).map(|p| super::program_name(&procs::image_path(p)).unwrap_or_else(|| format!("process {p}")));
                if let Some(w) = &who {
                    seen.entry(w.clone()).or_default();
                }
                for (name, (all, run, longest)) in seen.iter_mut() {
                    let has = who.as_ref() == Some(name);
                    (*all, *run) = (*all + has as u32, if has { *run + 1 } else { 0 });
                    *longest = (*longest).max(*run);
                }
            }
            std::thread::sleep(super::Duration::from_millis(20));
        }
        let ms = t0.elapsed().as_millis() as u32 / looks;
        for (lock, seen) in locks.iter().zip(&seen) {
            println!("{lock}: {}", if seen.is_empty() { "free at every look".into() } else {
                seen.iter().map(|(n, (all, _, longest))| format!("{n} {} % of {looks} looks, longest {} ms", all * 100 / looks, longest * ms)).collect::<Vec<_>>().join("; ")
            });
        }
    }

    /// The parts behind a bus lock as the monitor opens them (elevated, with PawnIO), a refresh every
    /// second for RIGWISE_LIVE_SAMPLES s (default 60): how long each refresh took, what opened when and
    /// what the page is told. With HWiNFO started first it shows how a taken lock is dealt with.
    /// `cargo test --lib live_ring0_open -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_ring0_open() {
        use super::{Duration, Instant};
        let n: u32 = std::env::var("RIGWISE_LIVE_SAMPLES").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        let mut r0 = super::Ring0Mon::default();
        let (t0, mut before, mut slowest) = (Instant::now(), String::new(), Duration::ZERO);
        for _ in 0..n {
            let t = Instant::now();
            r0.refresh();
            let spent = t.elapsed();
            slowest = slowest.max(spent);
            let mut snap = super::Snapshot::default();
            r0.tell_missing(&mut snap, vec![]);
            let is = |open: bool, err: &str| if open { "open".to_string() } else if err.is_empty() { "not yet".into() } else { format!("no ({err})") };
            let now = format!(
                "{} cpu {} | fans {} | memory {} | SMU {} | page: missing {:?}, {:?} known={}",
                r0.state, is(r0.cpu.is_some(), &r0.why), is(r0.fans.is_some(), &r0.fan_err), is(r0.dimms.is_some(), &r0.dimm_err), is(r0.smu.is_some(), &r0.smu_err),
                snap.bus_missing, snap.bus_holders, snap.bus_known
            );
            if now != before || spent > Duration::from_millis(100) {
                println!("{:5.1} s, refresh {:4} ms, {} s: {now}", t0.elapsed().as_secs_f64(), spent.as_millis(), snap.bus_busy);
                before = now;
            }
            std::thread::sleep(Duration::from_millis(1000).saturating_sub(t.elapsed()));
        }
        println!("slowest refresh {} ms", slowest.as_millis());
    }

    /// CPU time one sample costs, in the background and with the monitor page open:
    /// `cargo test --lib live_sampler_cost -- --ignored --nocapture` (with the optimised dev profile
    /// from CLAUDE.md for numbers close to a release build)
    #[test]
    #[ignore]
    fn live_sampler_cost() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        fn cpu_ms() -> f64 {
            let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            unsafe {
                let _ = GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
            }
            let ms = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
            ms(k) + ms(u)
        }
        let clocks = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut s = super::Sampler::new(clocks);
        let n = 20;
        println!("{:?} processes, threads, handles", super::process_counts());
        for (name, ask) in [("background", super::Ask { light: true, ..Default::default() }), ("monitor page", super::Ask { procs: true, rates: true, light: false })] {
            for _ in 0..3 {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                s.sample(ask);
            }
            let (c0, t0) = (cpu_ms(), std::time::Instant::now());
            for i in 0..n {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                let snap = s.sample(super::Ask { procs: ask.procs && i % 2 == 0, ..ask });
                super::record(&snap, super::unix_now() * 1000);
            }
            let c = cpu_ms() - c0;
            let wall = t0.elapsed().as_secs_f64() * 1000.0;
            println!("{name}: {:.1} ms CPU per sample = {:.2} % of one logical processor", c / n as f64, c / wall * 100.0);
        }
    }

    /// Read-only, elevated with PawnIO: Windows' Energy Meter counters next to our MSR RAPL readings,
    /// once a second (RIGWISE_LIVE_SAMPLES, default 20), and the mean ratio per rail.
    /// `cargo test --lib live_emi_vs_msr -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_emi_vs_msr() {
        let mut cpu = match crate::msr::CpuMon::new() {
            Ok(c) => c,
            Err(e) => return println!("no ring 0: {e}"),
        };
        let mut q = crate::pdh::Query::new().expect("pdh");
        q.add("emi", r"\Energy Meter(*)\Power");
        q.collect();
        cpu.sample();
        let n: usize = std::env::var("RIGWISE_LIVE_SAMPLES").ok().and_then(|v| v.parse().ok()).unwrap_or(20).max(1);
        let mut sums = std::collections::BTreeMap::<&str, (f64, f64, u32)>::new();
        for i in 0..n {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            // both cover the same second: PDH's rate and the MSR energy delta since the last call
            q.collect();
            let c = cpu.sample();
            let emi = q.array("emi");
            let w = |inst: &str| emi.iter().find(|(k, _)| k.eq_ignore_ascii_case(inst)).map(|(_, mw)| mw / 1000.0);
            let rows = [("PKG", w("RAPL_Package0_PKG"), c.package_power), ("PP0", w("RAPL_Package0_PP0"), c.cores_power), ("PP1", w("RAPL_Package0_PP1"), c.gt_power)];
            let line: Vec<String> = rows.iter().map(|(k, e, m)| format!("{k} emi {e:.2?} msr {m:.2?}")).collect();
            println!("{:>2}: {} | DRAM emi {:.2?} | all {:?}", i + 1, line.join(" | "), w("RAPL_Package0_DRAM"), emi.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>());
            for (k, e, m) in rows {
                if let (Some(e), Some(m)) = (e, m) {
                    let x = sums.entry(k).or_default();
                    (x.0, x.1, x.2) = (x.0 + e, x.1 + m, x.2 + 1);
                }
            }
        }
        for (k, (e, m, n)) in sums {
            println!("{k}: emi {:.2} W, msr {:.2} W, ratio {:.4} over {n}", e / n as f64, m / n as f64, if m > 0.0 { e / m } else { f64::NAN });
        }
    }

    #[test]
    #[ignore]
    fn live_sensors() {
        let clocks = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut s = super::Sampler::new(clocks);
        // RIGWISE_LIVE_SAMPLES (default 2): one sample a second, the last one is printed in full
        let n: usize = std::env::var("RIGWISE_LIVE_SAMPLES").ok().and_then(|v| v.parse().ok()).unwrap_or(2).max(1);
        let mut snap = None;
        for i in 0..n {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let x = s.sample(super::Ask { procs: true, rates: true, light: false });
            // RIGWISE_LIVE_KEYS="cpu_pwr,amd0_pwr": these readings every second, and each AMD GPU's
            // power as the snapshot carries it
            match std::env::var("RIGWISE_LIVE_KEYS") {
                Ok(keys) => {
                    let v: Vec<String> = keys.split(',').map(|k| format!("{k} {:?}", x.readings.iter().find(|r| r.key == k).map(|r| (r.value * 1000.0).round() / 1000.0))).collect();
                    let raw: Vec<String> = x.cards.iter().map(|g| format!("{} {:?}", g.key, g.power)).collect();
                    println!("sample {} {} | {}", i + 1, v.join(" "), raw.join(" "));
                }
                Err(_) => {
                // every power reading, to compare sources second by second (RAPL, SMU rails, ADLX, battery)
                let w: Vec<String> = x.readings.iter().filter(|r| r.unit == "W").map(|r| format!("{} {:.1}", r.key, r.value)).collect();
                println!("sample {} {}", i + 1, w.join(" · "));
                }
            }
            snap = Some(x);
        }
        let snap = snap.unwrap();
        for r in &snap.readings {
            println!("{:<28} {:<26} {:>10.2} {} {}", r.group, r.label, r.value, r.unit, r.note);
        }
        for l in snap.lps.iter().take(4).chain(snap.lps.iter().skip(16).take(2)) {
            println!("LP{} core{} {} use {:.1} k {:.1} u {:.1} int {:.2} dpc {:.2} parked {}", l.id, l.core, l.kind, l.usage, l.kernel, l.user, l.interrupt, l.dpc, l.parked);
        }
        for l in &snap.lps {
            println!("LP{} core{} mhz {:?} temp {:?} power {:?} volt {:?}", l.id, l.core, l.mhz, l.temp, l.power, l.volt);
        }
        println!("ring0 {:?} fans_note {:?} smu_note {:?}", snap.ring0, snap.fans_note, snap.smu_note);
        println!("mem {:?}", snap.mem);
        for d in &snap.disks {
            println!("disk {:?}", d);
        }
        for e in &snap.engines {
            println!("engine {:?}", e);
        }
        println!("sys {:?}", snap.sys);
        let mut p = snap.procs.unwrap_or_default();
        p.sort_by(|a, b| b.memory.cmp(&a.memory));
        for x in p.iter().take(6) {
            println!("proc {} {} cpu {:.2} k {:.2} mem {} MB commit {} MB thr {} h {} path {}", x.pid, x.name, x.cpu, x.kernel, x.memory >> 20, x.commit >> 20, x.threads, x.handles, x.path);
        }
        p.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap());
        for x in p.iter().take(4) {
            println!("busy {} {} cpu {:.2} kernel {:.2}", x.pid, x.name, x.cpu, x.kernel);
        }
        println!("procs total {}, no path {}", p.len(), p.iter().filter(|x| x.path.is_empty()).count());
        crate::ring0::clean_exit();
    }
}
