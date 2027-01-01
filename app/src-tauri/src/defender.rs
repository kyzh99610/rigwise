//! 安全体检, step one (asked for by the maintainer on 2026-12-23): does an antivirus protect this PC,
//! and scans with Microsoft Defender.
//!
//! RigWise has no engine of its own. It changes none of Defender's settings, adds no exclusion, keeps
//! no list of bad programs and removes nothing itself: what a scan finds, Defender handles the way the
//! user set it up, and what it put in quarantine is restored in Windows Security. That makes a scan the
//! one exception to "scanning never changes anything" (CLAUDE.md): the first one needs a confirmed
//! dialog (`Settings::defender_confirmed`), and the page always says beside the buttons that Defender
//! deals with finds by itself.
//!
//! What couldn't be read is said to be unread, never safe:
//! - The protection state comes from two places, each on its own thread with a time limit: Windows'
//!   security centre (which antivirus programs are registered, on or off) and Defender's own status
//!   (WMI). `decide` puts them together.
//! - A scan counts as "nothing found" only when MpCmdRun ended with 0, Defender's event log says that
//!   this very scan finished, and nothing new stands in Defender's records (`judge`). MpCmdRun's exit
//!   code alone doesn't tell: 0 is also "found and dealt with", 2 is also "the scan failed". Its text is
//!   used for an error code only, never for the result.
//! - Records are compared by Defender's own numbers (event record ids, detection ids), not by the
//!   clock, which may be set back during a scan.
//!
//! Measured on the 13900KS (2026-12-23, Defender 4.18.26110.10, elevated):
//! - `-Scan -ScanType 1` writes event 1000 with a scan id within 30 ms, then 1001 with the same id at
//!   the end: 2 min 8 s, and 19 s when run again right after.
//! - `-Scan -Cancel` returns 0 at once, and event 1002 (stop reason 1) follows. The scan's own client
//!   then ends with 2 (0x80508018), but one full scan stopped after 31 s ended with 0, and Defender's
//!   status called it the last full scan (`FullScanEndTime`): by either of them that PC would have been
//!   scanned completely. So the event log decides, for those dates too (`how_it_ended`: they lie within
//!   16 ms of the event 1001 or 1002; without one the page doesn't call the scan complete). A client that is
//!   killed ends its scan as well (stop reason 3).
//! - The scan goes on when the program that started the client has quit: Defender finished it 13 s later
//!   (event 1001). So quitting RigWise doesn't stop a scan, but nobody checks its result.
//! - A second quick scan beside a running one ends at once with 2 and 0x8050111C, without an event; the
//!   scan of a single file goes through beside it.
//! - A find (the EICAR test file, once, with the owner's OK): in a zip in the common Startup folder
//!   real-time protection left it alone, RigWise's quick scan found it. Event 1116 came 2 ms before 1001
//!   and 1117 (put in quarantine) 6.6 s after it, before the client ended, with 0. The record names the one
//!   zip three times, under containerfile:, file: (…zip->eicar.com) and startup:. It also says
//!   `DidThreatExecute`, although nothing had run: that field isn't shown. The next scan was clean.
//!
//! On other PCs (2026-12-23, same Defender):
//! - A full scan stopped after about 20 s became the last full scan on the 7700X and the 8700G, but not on
//!   the 7950X3D and the G513QY.
//! - A scheduled scan that Defender skips writes 1000 and 1002 within 2 ms (trigger 55, stop reason 4).
//!   Every update of the definitions writes event 5007 (CoreService\WdConfigHash changed), with or without
//!   RigWise: that isn't a setting somebody changed.
//! - `AntivirusSignatureLastUpdated` is when Microsoft made the definitions; Windows Security's "last
//!   update" is when this PC got them (7 hours later on the 8700G).
//! - An offline scan (a quick one, 5.5 minutes on the G513QY) writes 2030 when it is arranged and nothing at
//!   its end, neither an event nor the date of the last quick scan. What it leaves is read by
//!   `offline_log`. The 7700X crashed (0x7E in Ntfs.sys, cause unknown) while it went down for its offline
//!   scan, came straight back to Windows, and had neither the log nor `LastOfflineScan`.

use std::collections::HashSet;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wmi::WMIConnection;

use crate::progress::Reporter;
use crate::system::{self, var_list, var_str};
use crate::util::{self, log};

const NAMESPACE: &str = r"ROOT\Microsoft\Windows\Defender";
const EVENTS: &str = "Microsoft-Windows-Windows Defender/Operational";
/// Defender's product id in Windows' security centre, the same on every PC
const DEFENDER_ID: &str = "{D68DDC3A-831F-4FAE-9E44-DA132C1ACF46}";
/// how long Windows gets to answer one question
const ANSWER_SECS: u64 = 15;
/// "never" in Defender's ages: 4294967295 on the 13900KS, 65535 in Microsoft's documentation
const NEVER: [u32; 2] = [u32::MAX, 65535];

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ------------------------------------------------------------------ asking Windows with a time limit

struct Answer<T>(Receiver<Result<T, String>>);

/// Runs `f` on a thread of its own: a question to WMI or COM can hang for good, and its thread is
/// then left behind.
fn ask<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Answer<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    Answer(rx)
}

impl<T> Answer<T> {
    fn within(self, secs: u64) -> Result<T, String> {
        match self.0.recv_timeout(Duration::from_secs(secs)) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => Err(tr!("Windows 在 {n} 秒内没有回答", n = secs)),
            Err(RecvTimeoutError::Disconnected) => Err(tr!("内部错误")),
        }
    }
}

// ------------------------------------------------------------------ Windows' security centre

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Product {
    pub name: String,
    /// "on" | "off" | "snoozed" | "expired" | "unknown"
    pub state: String,
    /// its virus definitions, as it told Windows
    pub up_to_date: Option<bool>,
    /// Windows' own Microsoft Defender
    pub defender: bool,
}

#[derive(Clone, Debug, Default)]
struct Centre {
    products: Vec<Product>,
    /// WSC_SECURITY_PROVIDER_HEALTH for antivirus: 0 good, 1 not monitored, 2 poor, 3 snoozed
    health: Option<i32>,
}

const HEALTH_GOOD: i32 = 0;
const HEALTH_POOR: i32 = 2;

/// Windows' own verdict on the antivirus. Loaded at run time: wscapi.dll doesn't exist on Windows
/// Server. The windows crate's wrapper would turn S_FALSE into success, but that means the security
/// centre service isn't running, and then Windows always answers "poor".
fn centre_health() -> Result<i32, String> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{HRESULT, s, w};
    type HealthFn = unsafe extern "system" fn(u32, *mut i32) -> HRESULT;
    const ANTIVIRUS: u32 = 4; // WSC_SECURITY_PROVIDER_ANTIVIRUS
    unsafe {
        let lib = LoadLibraryExW(w!("wscapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| code_text(e.code().0))?;
        let f = GetProcAddress(lib, s!("WscGetSecurityProviderHealth")).ok_or_else(|| "WscGetSecurityProviderHealth".to_string())?;
        let f: HealthFn = std::mem::transmute(f);
        let mut health = -1;
        match f(ANTIVIRUS, &mut health).0 {
            0 => Ok(health),
            1 => Err(tr!("Windows 安全中心服务还没有运行")),
            hr => Err(code_text(hr)),
        }
    }
}

fn code_text(hr: i32) -> String {
    format!("0x{:08X}", hr as u32)
}

/// The antivirus programs registered with Windows. Their `productState` in WMI's SecurityCenter2 is
/// undocumented; this interface is what Microsoft offers instead.
fn centre_products() -> windows::core::Result<Vec<Product>> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::System::SecurityCenter::{
        IWSCProductList, WSC_SECURITY_PRODUCT_OUT_OF_DATE, WSC_SECURITY_PRODUCT_STATE_EXPIRED, WSC_SECURITY_PRODUCT_STATE_OFF,
        WSC_SECURITY_PRODUCT_STATE_ON, WSC_SECURITY_PRODUCT_STATE_SNOOZED, WSC_SECURITY_PRODUCT_UP_TO_DATE, WSC_SECURITY_PROVIDER_ANTIVIRUS,
        WSCProductList,
    };
    crate::wu::com_init();
    let mut out = vec![];
    unsafe {
        let list: IWSCProductList = CoCreateInstance(&WSCProductList, None, CLSCTX_INPROC_SERVER)?;
        list.Initialize(WSC_SECURITY_PROVIDER_ANTIVIRUS)?;
        for i in 0..list.Count()?.max(0) as u32 {
            let p = list.get_Item(i)?;
            let state = match p.ProductState() {
                Ok(WSC_SECURITY_PRODUCT_STATE_ON) => "on",
                Ok(WSC_SECURITY_PRODUCT_STATE_OFF) => "off",
                Ok(WSC_SECURITY_PRODUCT_STATE_SNOOZED) => "snoozed",
                Ok(WSC_SECURITY_PRODUCT_STATE_EXPIRED) => "expired",
                _ => "unknown",
            };
            let up_to_date = match p.SignatureStatus() {
                Ok(WSC_SECURITY_PRODUCT_UP_TO_DATE) => Some(true),
                Ok(WSC_SECURITY_PRODUCT_OUT_OF_DATE) => Some(false),
                _ => None,
            };
            out.push(Product {
                name: p.ProductName().map(|s| s.to_string().trim().to_string()).unwrap_or_default(),
                state: state.into(),
                up_to_date,
                defender: p.ProductGuid().is_ok_and(|g| g.to_string().eq_ignore_ascii_case(DEFENDER_ID)),
            });
        }
    }
    Ok(out)
}

fn centre() -> Result<Centre, String> {
    // the service first: without it the list may come back empty, which would read as "no antivirus"
    let health = centre_health()?;
    let products = centre_products().map_err(|e| code_text(e.code().0))?;
    Ok(Centre { products, health: Some(health) })
}

/// The antivirus besides Microsoft Defender that Windows lists as on, if there is one (trust.rs: what
/// an installer's failed scan means). Err = Windows gave no answer.
pub fn other_guard() -> Result<Option<String>, String> {
    centre().map(|c| guard_in(&c))
}

fn guard_in(c: &Centre) -> Option<String> {
    let p = c.products.iter().find(|p| !p.defender && p.state == "on")?;
    Some(if p.name.is_empty() { tr!("另一个杀毒软件") } else { p.name.clone() })
}

// ------------------------------------------------------------------ Defender's own status

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Defender {
    /// AMRunningMode: Microsoft names Normal, Passive and EDR Block Mode
    pub mode: String,
    /// None = Defender didn't say
    pub service: Option<bool>,
    pub antivirus: Option<bool>,
    pub realtime: Option<bool>,
    /// days since the virus definitions were made; None = never updated, or not said
    pub signature_age: Option<u32>,
    pub signature_old: bool,
    pub signature_version: String,
    pub signature_ms: Option<i64>,
    /// ends of Defender's last scans, whoever started them; None = never
    pub quick_ms: Option<i64>,
    pub full_ms: Option<i64>,
    /// how the event log says that scan ended: "done" | "stopped" | "error" | "" (nothing about it there)
    pub quick_end: String,
    pub full_end: String,
    pub version: String,
}

type Row = std::collections::HashMap<String, wmi::Variant>;

/// WMI's "20261223141726.877000-420" (local time, then minutes from UTC) as ms since 1970.
fn cim_ms(s: &str) -> Option<i64> {
    let digits = |r: std::ops::Range<usize>| s.get(r).filter(|t| t.bytes().all(|b| b.is_ascii_digit())).and_then(|t| t.parse::<u32>().ok());
    let day = chrono::NaiveDate::from_ymd_opt(digits(0..4)? as i32, digits(4..6)?, digits(6..8)?)?;
    let time = day.and_hms_milli_opt(digits(8..10)?, digits(10..12)?, digits(12..14)?, digits(15..18)?)?;
    let offset: i64 = s.get(21..25)?.parse().ok()?;
    Some(time.and_utc().timestamp_millis() - offset * 60_000)
}

impl Defender {
    fn from_row(r: &Row) -> Defender {
        let text = |k: &str| var_str(r.get(k));
        let flag = |k: &str| match text(k).as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        let age = text("AntivirusSignatureAge").parse::<u32>().ok().filter(|a| !NEVER.contains(a));
        Defender {
            mode: text("AMRunningMode"),
            service: flag("AMServiceEnabled"),
            antivirus: flag("AntivirusEnabled"),
            realtime: flag("RealTimeProtectionEnabled"),
            signature_age: age,
            signature_old: flag("DefenderSignaturesOutOfDate") == Some(true) || age.is_none_or(|a| a > 7),
            signature_version: text("AntivirusSignatureVersion"),
            signature_ms: cim_ms(&text("AntivirusSignatureLastUpdated")),
            quick_ms: cim_ms(&text("QuickScanEndTime")),
            full_ms: cim_ms(&text("FullScanEndTime")),
            quick_end: String::new(),
            full_end: String::new(),
            version: text("AMProductVersion"),
        }
    }

    /// Defender is the one that guards this PC: running as the main antivirus with everything on.
    fn protects(&self) -> bool {
        self.mode == "Normal" && [self.service, self.antivirus, self.realtime].iter().all(|f| *f == Some(true))
    }

    /// It says itself that it isn't guarding.
    fn says_off(&self) -> bool {
        [self.service, self.antivirus, self.realtime].contains(&Some(false))
    }

    /// Passive or EDR block mode: another program is meant to be the antivirus, Defender blocks nothing
    /// in real time.
    fn second_fiddle(&self) -> bool {
        self.mode.contains("Passive") || self.mode.contains("EDR Block")
    }

    /// Scans on demand work without the real-time protection, but only while Defender is the main
    /// antivirus.
    fn can_scan(&self) -> bool {
        self.mode == "Normal" && self.service == Some(true) && self.antivirus == Some(true)
    }
}

fn wmi_defender() -> Result<WMIConnection, String> {
    WMIConnection::with_namespace_path(NAMESPACE).map_err(|e| e.to_string())
}

fn defender_status() -> Result<Defender, String> {
    // SELECT *: naming a property an older Defender doesn't have fails the whole query
    let rows = system::wmi_query(&wmi_defender()?, "SELECT * FROM MSFT_MpComputerStatus")?;
    rows.first().map(Defender::from_row).ok_or_else(|| tr!("Defender 没有给出状态"))
}

/// Settings that make a scan say less than it seems. They are read and shown, never changed: the user may
/// have made them on purpose, but malware makes them, too.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Limits {
    /// files, folders and file types that no scan looks at (Microsoft: exclusions of processes concern the
    /// real-time protection only, so those aren't here)
    pub excluded: Vec<String>,
    /// how many threats the user, or a program, told Defender to let pass: their own action is Allow, NoAction
    /// or None. Windows Security lists them under its allowed threats, by name; from the number Defender's
    /// catalog (`MSFT_MpThreatCatalog`) needs 22 s for one name on the 13900KS. Microsoft: Allow "suppresses ongoing
    /// detection events", so a scan may not even report them
    pub allowed: u32,
    /// the same for every find of a severity ("Severe", "High" …). Windows Security doesn't show this
    pub levels: Vec<String>,
    /// a full scan leaves out USB sticks and memory cards / other computers' drives. Windows' default on the
    /// 13900KS, although Set-MpPreference's page says that they are scanned when nothing is set
    pub no_usb: bool,
    pub no_network: bool,
}

impl Limits {
    fn from_row(r: &Row) -> Result<Limits, String> {
        let list = |k: &str| var_list(r.get(k));
        let (paths, kinds) = (list("ExclusionPath"), list("ExclusionExtension"));
        // "N/A: Must be an administrator to view exclusions"; a policy can hide them from administrators as well
        if let Some(hidden) = paths.iter().chain(&kinds).find(|s| s.starts_with("N/A")) {
            return Err(hidden.clone());
        }
        let kinds = kinds.iter().map(|k| format!("*.{}", k.trim_start_matches(['*', '.'])));
        let passes = |action: &str| matches!(action, "6" | "9" | "11"); // Allow, NoAction, None
        let levels = ["Severe", "High", "Moderate", "Low", "Unknown"].into_iter().filter(|s| passes(&var_str(r.get(&format!("{s}ThreatDefaultAction")))));
        let left_out = |k: &str| var_str(r.get(k)) != "false"; // also when it isn't said
        Ok(Limits {
            excluded: paths.iter().cloned().chain(kinds).collect(),
            allowed: list("ThreatIDDefaultAction_Actions").iter().filter(|a| passes(a)).count() as u32,
            levels: levels.map(String::from).collect(),
            no_usb: left_out("DisableRemovableDriveScanning"),
            no_network: left_out("DisableScanningMappedNetworkDrivesForFullScan"),
        })
    }
}

fn read_limits() -> Result<Limits, String> {
    let rows = system::wmi_query(&wmi_defender()?, "SELECT * FROM MSFT_MpPreference")?;
    rows.first().ok_or_else(|| "MSFT_MpPreference".to_string()).and_then(Limits::from_row)
}

// ------------------------------------------------------------------ the verdict

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Microsoft Defender guards this PC
    Protected,
    /// another antivirus does
    Other,
    /// nothing does
    Off,
    /// couldn't be found out
    Unknown,
}

/// What the two sources say together, and why (an id the page turns into words). An error is never
/// more than Unknown, except that Windows' own "poor" with nothing registered as on is an answer even
/// while Defender doesn't give one.
fn decide(centre: &Result<Centre, String>, d: &Result<Defender, String>) -> (Verdict, &'static str) {
    if let Ok(d) = d
        && d.protects()
    {
        // Windows rates it by more than these switches
        let poor = centre.as_ref().is_ok_and(|c| c.health == Some(HEALTH_POOR));
        return (Verdict::Protected, if d.signature_old { "old_signatures" } else if poor { "poor" } else { "" });
    }
    let Ok(c) = centre else {
        return (Verdict::Unknown, if d.as_ref().is_ok_and(|d| d.says_off()) { "defender_off_no_centre" } else { "no_centre" });
    };
    let others = || c.products.iter().filter(|p| !p.defender);
    if let Some(p) = others().find(|p| p.state == "on") {
        let why = match (p.up_to_date, c.health) {
            (Some(false), _) => "old_signatures",
            (_, Some(HEALTH_POOR)) => "poor",
            _ => "",
        };
        return (Verdict::Other, why);
    }
    // from here on nobody is known to guard this PC
    if d.is_err() && c.products.iter().any(|p| p.defender && matches!(p.state.as_str(), "on" | "unknown")) {
        return (Verdict::Unknown, "no_defender"); // Windows may well mean Defender, which gives no answer
    }
    if others().any(|p| p.state == "unknown") {
        return (Verdict::Unknown, "unknown_state");
    }
    if c.health == Some(HEALTH_GOOD) {
        return (Verdict::Unknown, "conflict"); // Windows sees an antivirus that we don't
    }
    let other_off = others().next().is_some();
    match d {
        // Defender is the main antivirus and only that switch is off: a program that expired and is still
        // registered has nothing to do with it
        Ok(d) if d.says_off() => (Verdict::Off, if d.can_scan() { "realtime_off" } else if other_off { "other_off" } else { "defender_off" }),
        Ok(d) if d.second_fiddle() => (Verdict::Off, if other_off { "other_off" } else { "passive" }),
        Ok(_) => (Verdict::Unknown, "mode"), // a mode or a flag nobody has seen yet
        Err(_) if c.health == Some(HEALTH_POOR) => (Verdict::Off, if other_off { "other_off" } else { "defender_off" }),
        Err(_) => (Verdict::Unknown, "no_defender"),
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    pub checked_ms: i64,
    pub verdict: Verdict,
    pub why: String,
    pub products: Vec<Product>,
    pub centre_error: String,
    /// WSC_SECURITY_PROVIDER_HEALTH, for the diagnostic report
    pub health: Option<i32>,
    pub defender: Option<Defender>,
    pub defender_error: String,
    pub can_scan: bool,
    /// names of threats Defender knows of and hasn't dealt with; None = couldn't be read, or there was
    /// nothing in the answer to a program without administrator rights: such a program could read them on
    /// the 8700G, but Microsoft doesn't say that it always can
    pub open_threats: Option<Vec<String>>,
    /// None = couldn't be read (Defender shows its exclusions to administrators only)
    pub limits: Option<Limits>,
    pub admin: bool,
    /// a scan by this RigWise that runs now
    pub scanning: Option<Running>,
    pub last: Option<ScanResult>,
}

fn read_status() -> Status {
    let (c, d) = (ask(centre), ask(defender_status));
    let admin = util::is_admin();
    let open = ask(read_history);
    let limits = admin.then(|| ask(read_limits));
    let (c, mut d) = (c.within(ANSWER_SECS), d.within(ANSWER_SECS));
    if let Ok(d) = &mut d {
        let (quick, full) = (d.quick_ms, d.full_ms);
        let ends = ask(move || end_events(&[quick, full])).within(ANSWER_SECS).unwrap_or_default();
        (d.quick_end, d.full_end) = (how_it_ended(&ends, "1", quick).into(), how_it_ended(&ends, "2", full).into());
    }
    let (verdict, why) = decide(&c, &d);
    let open_threats = open.within(ANSWER_SECS).ok().map(|(all, known)| known.into_iter().filter(|k| k.open(&all)).map(|k| k.name).collect::<Vec<_>>());
    Status {
        checked_ms: now_ms(),
        verdict,
        why: why.into(),
        // beside another antivirus Defender steps aside, if not yet then in a moment
        can_scan: verdict != Verdict::Other && d.as_ref().is_ok_and(|d| d.can_scan()),
        centre_error: c.as_ref().err().cloned().unwrap_or_default(),
        health: c.as_ref().ok().and_then(|c| c.health),
        products: c.map(|c| c.products).unwrap_or_default(),
        defender_error: d.as_ref().err().cloned().unwrap_or_default(),
        defender: d.ok(),
        open_threats: open_threats.filter(|l| admin || !l.is_empty()),
        limits: limits.and_then(|a| a.within(ANSWER_SECS).ok()),
        admin,
        scanning: None,
        last: None,
    }
}

/// How this PC is protected, and the last scan. Read-only, works without administrator rights. "No
/// protection" and Windows' "poor" are read a second time before they are said: an antivirus that updates
/// itself is off for a moment, and so is Defender while it takes over.
pub fn status() -> Status {
    let mut s = read_status();
    if s.verdict == Verdict::Off || s.why == "poor" {
        std::thread::sleep(Duration::from_secs(2));
        s = read_status();
    }
    let store = settle(load_store());
    s.scanning = store.running.filter(|_| scanning());
    s.last = store.last;
    // the window asks again whenever it comes back: only a change goes into the log
    static LOGGED: Mutex<String> = Mutex::new(String::new());
    let line = format!("protection: {:?} {} (centre: {}, Defender: {})", s.verdict, s.why, note(&s.centre_error), note(&s.defender_error));
    let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if *logged != line {
        log(&line);
        *logged = line;
    }
    s
}

fn note(error: &str) -> &str {
    if error.is_empty() { "read" } else { error }
}

// ------------------------------------------------------------------ Defender's records

/// Microsoft's ThreatStatusID for a threat the user told Defender to leave alone
const ALLOWED: u8 = 5;

/// One entry of Defender's protection history (MSFT_MpThreatDetection).
#[derive(Clone, Debug, Default, PartialEq)]
struct Detection {
    id: String,
    threat: i64,
    status: u8,
    success: Option<bool>,
    /// AdditionalActionsBitMask: what is still to be done
    extra: u32,
    resources: Vec<String>,
    first: String,
    changed: String,
}

impl Detection {
    /// Another key means something happened to it: found again, or dealt with.
    fn key(&self) -> String {
        format!("{}|{}|{}|{}", self.id, self.status, self.first, self.changed)
    }
}

/// A threat Defender has met on this PC (MSFT_MpThreat).
#[derive(Clone, Debug, Default, PartialEq)]
struct Known {
    threat: i64,
    name: String,
    severity: u8,
    active: bool,
    resources: Vec<String>,
}

impl Known {
    /// Not dealt with yet. Microsoft doesn't say whether a threat that the user allowed still counts as
    /// active, so the newest record of it decides: that was the user's choice, not something left to do.
    fn open(&self, all: &[Detection]) -> bool {
        let newest = all.iter().filter(|d| d.threat == self.threat).max_by_key(|d| cim_ms(&d.changed).or(cim_ms(&d.first)));
        self.active && newest.is_none_or(|d| d.status != ALLOWED)
    }
}

fn known_threats(w: &WMIConnection) -> Result<Vec<Known>, String> {
    let rows = system::wmi_query(w, "SELECT * FROM MSFT_MpThreat")?;
    Ok(rows
        .iter()
        .map(|r| Known {
            threat: var_str(r.get("ThreatID")).parse().unwrap_or(0),
            name: var_str(r.get("ThreatName")),
            severity: var_str(r.get("SeverityID")).parse().unwrap_or(0),
            active: var_str(r.get("IsActive")) == "true",
            resources: var_list(r.get("Resources")),
        })
        .collect())
}

fn detections(w: &WMIConnection) -> Result<Vec<Detection>, String> {
    let rows = system::wmi_query(w, "SELECT * FROM MSFT_MpThreatDetection")?;
    Ok(rows
        .iter()
        .map(|r| {
            let text = |k: &str| var_str(r.get(k));
            Detection {
                id: text("DetectionID").to_uppercase(),
                threat: text("ThreatID").parse().unwrap_or(0),
                status: text("ThreatStatusID").parse().unwrap_or(0),
                success: match text("ActionSuccess").as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                },
                extra: text("AdditionalActionsBitMask").parse().unwrap_or(0),
                resources: var_list(r.get("Resources")),
                first: text("InitialDetectionTime"),
                changed: text("LastThreatStatusChangeTime"),
            }
        })
        .collect())
}

type History = (Vec<Detection>, Vec<Known>);

fn read_history() -> Result<History, String> {
    let w = wmi_defender()?;
    Ok((detections(&w)?, known_threats(&w)?))
}

fn history() -> Result<History, String> {
    ask(read_history).within(2 * ANSWER_SECS)
}

/// Did Defender stop a file whose path ends with `end`, at `since` (Unix ms) or later? updater.rs asks
/// when an update of RigWise didn't go in.
pub fn met(end: &str, since: i64) -> Result<bool, String> {
    Ok(met_in(&history()?.0, end, since))
}

fn met_in(all: &[Detection], end: &str, since: i64) -> bool {
    let end = end.to_lowercase();
    all.iter().any(|d| {
        d.status != ALLOWED
            && d.resources.iter().any(|r| r.trim_end().to_lowercase().ends_with(&end))
            && cim_ms(&d.changed).or(cim_ms(&d.first)).is_none_or(|t| t >= since)
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Event {
    record: u64,
    id: u32,
    /// when it was written
    ms: i64,
    data: Vec<(String, String)>,
}

impl Event {
    fn get(&self, name: &str) -> &str {
        self.data.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }
}

/// wevtutil's XML. Only numbers, ids and the threat's own name are used from it: the other texts are in
/// Windows' language.
fn events_in(xml: &str) -> Vec<Event> {
    let between = |s: &str, a: &str, b: &str| -> Option<String> {
        let i = s.find(a)? + a.len();
        Some(s[i..i + s[i..].find(b)?].to_string())
    };
    let plain = |s: &str| s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    xml.split("<Event ")
        .skip(1)
        .filter_map(|e| {
            // <EventID>1000</EventID>, or <EventID Qualifiers='0'>1000</EventID>
            let id = between(e, "<EventID", "</EventID>")?.rsplit('>').next()?.trim().parse().ok()?;
            let record = between(e, "<EventRecordID>", "</EventRecordID>")?.trim().parse().ok()?;
            // <TimeCreated SystemTime='2026-12-23T21:33:47.0887651Z'/>
            let time = between(e, "SystemTime=", "/>").and_then(|t| chrono::DateTime::parse_from_rfc3339(t.trim_matches(['\'', '"', ' '])).ok());
            let data = e
                .split("<Data Name=")
                .skip(1)
                .filter_map(|d| {
                    let quote = d.chars().next()?;
                    let (name, rest) = d[1..].split_once(quote)?;
                    let value = if rest.starts_with("/>") { "" } else { rest.strip_prefix('>')?.split("</Data>").next()? };
                    Some((name.to_string(), plain(value)))
                })
                .collect();
            Some(Event { record, id, ms: time.map(|t| t.timestamp_millis()).unwrap_or(0), data })
        })
        .collect()
}

/// How far apart Defender's two notes about the end of one scan may be, in its status and in its log. No
/// quick or full scan takes as little as that.
const SAME_END_MS: i64 = 5000;

/// The events that end a scan (1001 finished, 1002 stopped, 1005 broken off) around these times.
fn end_events(times: &[Option<i64>]) -> Result<Vec<Event>, String> {
    let at = |ms: i64| chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let near: Vec<String> =
        times.iter().flatten().map(|t| format!("TimeCreated[@SystemTime>='{}' and @SystemTime<='{}']", at(t - SAME_END_MS), at(t + SAME_END_MS))).collect();
    if near.is_empty() {
        return Ok(vec![]);
    }
    read_events(&[&format!("/q:*[System[(EventID=1001 or EventID=1002 or EventID=1005) and ({})]]", near.join(" or "))])
}

/// What the log says about the scan that Defender's status dates at `end`: a scan that was stopped has
/// a date there as well. "" = the log says nothing about it (cleared, or too long ago).
fn how_it_ended(ends: &[Event], params: &str, end: Option<i64>) -> &'static str {
    let Some(end) = end else { return "" };
    let away = |e: &&Event| (e.ms - end).abs();
    match ends.iter().filter(|e| e.get("Scan Parameters Index") == params && away(e) < SAME_END_MS).min_by_key(away).map(|e| e.id) {
        Some(1001) => "done",
        Some(1002) => "stopped",
        Some(1005) => "error",
        _ => "",
    }
}

fn read_events(args: &[&str]) -> Result<Vec<Event>, String> {
    let mut all = vec!["qe", EVENTS, "/f:xml"];
    all.extend_from_slice(args);
    let o = util::run("wevtutil", &all, Duration::from_secs(20))?;
    if !o.ok() {
        return Err(o.code.map(code_text).unwrap_or_else(|| "wevtutil".into()));
    }
    Ok(events_in(&o.stdout))
}

/// What Defender wrote down about its definitions: that they were updated (event 2000), or why not (2001).
#[derive(Clone, Debug, PartialEq)]
pub struct DefinitionNote {
    /// Unix seconds, UTC
    pub at: i64,
    /// the code and Defender's own words for it (in Windows' language); None = updated
    pub failed: Option<(u32, String)>,
}

/// Defender's notes about its definitions since `since` (Unix seconds, UTC).
pub fn definition_notes(since: i64) -> Result<Vec<DefinitionNote>, String> {
    let from = chrono::DateTime::from_timestamp(since, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S.000Z");
    let q = format!("/q:*[System[(EventID=2000 or EventID=2001) and TimeCreated[@SystemTime>='{from}']]]");
    Ok(read_events(&[&q, "/rd:true", "/c:2000"])?.iter().filter_map(definition_note).collect())
}

fn definition_note(e: &Event) -> Option<DefinitionNote> {
    let failed = match e.id {
        // 1 = against viruses; the others (spyware, network) come with it. Microsoft renamed "signature" to
        // "security intelligence"; an event with the old field names wasn't seen on any PC here
        2000 if matches!((e.get("Security intelligence Type Index"), e.get("Signature Type Index")), ("1", _) | ("", "1" | "")) => None,
        2001 => Some((crate::parse_code(e.get("Error Code")).filter(|c| *c != 0)?, e.get("Error Description").trim().to_string())),
        _ => return None,
    };
    Some(DefinitionNote { at: e.ms / 1000, failed })
}

/// The newest record in Defender's log (0 = empty): what comes after it belongs to what we do now.
fn newest_record() -> Result<u64, String> {
    Ok(read_events(&["/rd:true", "/c:1"])?.first().map(|e| e.record).unwrap_or(0))
}

/// Scan start, end, stop and failure; finds and what was done about them; the offline scan's two.
const EVENT_IDS: &[u32] = &[1000, 1001, 1002, 1005, 1006, 1007, 1008, 1015, 1116, 1117, 1118, 1119, 1160, 2030, 2031];

fn events_after(record: u64) -> Result<Vec<Event>, String> {
    let ids: Vec<String> = EVENT_IDS.iter().map(|i| format!("EventID={i}")).collect();
    let q = format!("/q:*[System[(EventRecordID>{record}) and ({})]]", ids.join(" or "));
    read_events(&[&q, "/c:2000"])
}

// ------------------------------------------------------------------ what a scan found

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Threat {
    /// Defender's name for it; untrusted text, like the paths
    pub name: String,
    /// 1 low, 2 moderate, 4 high, 5 severe (the numbers in Defender's own catalogue on the 13900KS);
    /// others aren't shown
    pub severity: u8,
    /// Microsoft's ThreatStatusID: 1 detected, 2 cleaned, 3 quarantined, 4 removed, 5 allowed,
    /// 6 blocked, 102 … 107 = that didn't work; or LOGGED
    pub status: u8,
    /// dealt with, and nothing left to do
    pub handled: bool,
    /// what is still to be done: "full" | "restart" | "manual" | "offline"
    pub todo: Vec<String>,
    /// files and registry keys, without Defender's "file:_" in front
    pub places: Vec<String>,
    pub more_places: u32,
    /// Defender knew it before this scan and hasn't dealt with it
    pub known_before: bool,
}

/// The most threats, and places per threat, that are kept and shown.
const MAX_THREATS: usize = 50;
const MAX_PLACES: usize = 5;

/// Unwanted software that Defender only wrote down (event 1160), so nobody has dealt with it. Not one of
/// Microsoft's numbers. PUA protection in audit mode does that, and Microsoft names audit mode as the
/// default on PCs that no company manages (it is set to block on the 13900KS).
const LOGGED: u8 = 200;
/// an action that didn't work
const FAILED: u8 = 105;

/// The status of a detection, as FAILED when the action it names didn't succeed.
fn shown(status: u8, success: Option<bool>) -> u8 {
    if matches!(status, 2 | 3 | 4 | 6) && success == Some(false) { FAILED } else { status }
}

fn dealt_with(status: u8, left: &[String]) -> bool {
    matches!(status, 2 | 3 | 4 | 6) && left.is_empty()
}

/// "file:_C:\x\y.exe" → "C:\x\y.exe"
fn place(s: &str) -> String {
    s.split_once(":_").map(|(_, p)| p).unwrap_or(s).to_string()
}

fn places(list: &[String]) -> (Vec<String>, u32) {
    let mut seen = HashSet::new();
    let all: Vec<String> = list.iter().map(|s| place(s)).filter(|p| !p.is_empty() && seen.insert(p.to_lowercase())).collect();
    let more = all.len().saturating_sub(MAX_PLACES) as u32;
    (all.into_iter().take(MAX_PLACES).collect(), more)
}

fn todo(bits: u32) -> Vec<String> {
    [(4, "full"), (8, "restart"), (16, "manual"), (32768, "offline")].iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| n.to_string()).collect()
}

/// Everything Defender recorded since `before` (keys of its history then), and what it already knew
/// of and hasn't dealt with. The history says it all; the event log adds what the history doesn't show.
fn found(before: &HashSet<String>, (now, known): &History, events: &[Event]) -> Vec<Threat> {
    let mut out: Vec<Threat> = vec![];
    let mut threats = HashSet::new(); // threat ids already in the list
    let mut ids = HashSet::new(); // detection ids already in the list
    for d in now.iter().filter(|d| !before.contains(&d.key())) {
        let k = known.iter().find(|k| k.threat == d.threat);
        let (places, more_places) = places(&d.resources);
        let (status, left) = (shown(d.status, d.success), todo(d.extra));
        ids.insert(d.id.clone());
        threats.insert(d.threat);
        out.push(Threat {
            name: k.map(|k| k.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| event_name(events, &d.id)),
            severity: k.map(|k| k.severity).unwrap_or(0),
            status,
            handled: dealt_with(status, &left),
            todo: left,
            places,
            more_places,
            known_before: false,
        });
    }
    // 1006 / 1116 found, 1015 suspicious behaviour, 1008 / 1118 / 1119 dealing with it failed, 1160 only
    // written down
    let listed = threats.clone();
    for e in events.iter().filter(|e| matches!(e.id, 1006 | 1008 | 1015 | 1116 | 1118 | 1119 | 1160)) {
        let id = e.get("Detection ID").to_uppercase();
        if id.is_empty() && e.get("Threat ID").parse().is_ok_and(|t| listed.contains(&t)) {
            continue; // the detection above
        }
        if !ids.insert(if id.is_empty() { format!("{}|{}", e.get("Threat ID"), e.get("Path")) } else { id.clone() }) {
            continue;
        }
        let same = |x: &&Event| !id.is_empty() && x.get("Detection ID").eq_ignore_ascii_case(&id);
        let failed = matches!(e.id, 1008 | 1118 | 1119) || events.iter().filter(same).any(|x| matches!(x.id, 1008 | 1118 | 1119));
        // 1117: an action worked; which one is its Action ID (1 clean, 2 quarantine, 3 remove, 6 allow, 10 block)
        let done = events.iter().filter(same).find(|x| matches!(x.id, 1007 | 1117));
        let status = match done.map(|x| x.get("Action ID")) {
            Some("1") => 2,
            Some("2") => 3,
            Some("3") => 4,
            Some("6") => ALLOWED,
            Some("10") => 6,
            Some(_) => 0,
            None if failed => FAILED,
            None if e.id == 1160 => LOGGED,
            None => 1,
        };
        let left = todo(done.and_then(|x| x.get("Additional Actions ID").parse().ok()).unwrap_or(0));
        let paths: Vec<String> = e.get("Path").split("; ").map(str::to_string).collect();
        let (places, more_places) = places(&paths);
        threats.insert(e.get("Threat ID").parse().unwrap_or(0));
        out.push(Threat {
            name: e.get("Threat Name").to_string(),
            severity: e.get("Severity ID").parse().unwrap_or(0),
            status,
            handled: dealt_with(status, &left),
            todo: left,
            places,
            more_places,
            known_before: false,
        });
    }
    for k in known.iter().filter(|k| k.open(now) && !threats.contains(&k.threat)) {
        let (places, more_places) = places(&k.resources);
        out.push(Threat { name: k.name.clone(), severity: k.severity, status: 1, places, more_places, known_before: true, ..Default::default() });
    }
    out
}

fn event_name(events: &[Event], detection: &str) -> String {
    events.iter().find(|e| e.get("Detection ID").eq_ignore_ascii_case(detection)).map(|e| e.get("Threat Name").to_string()).unwrap_or_default()
}

// ------------------------------------------------------------------ the result of a scan

/// How the event log says the scan ended.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Finished,
    Stopped,
    Error,
    /// no such event
    Missing,
}

const HR_BUSY: &str = "0x8050111C"; // another quick or full scan runs
const HR_SERVICE: &str = "0x800106BA"; // Defender's service is off

/// How many threats the records hold after a scan. The list itself is cut after MAX_THREATS.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Counts {
    /// found by this scan …
    pub new: u32,
    /// … of these: not dealt with, let pass, and only written down (those are among the first as well)
    pub open: u32,
    pub allowed: u32,
    pub logged: u32,
    /// known before it, and nobody has dealt with them
    pub old: u32,
}

impl Counts {
    fn of(list: &[Threat]) -> Counts {
        let n = |f: &dyn Fn(&Threat) -> bool| list.iter().filter(|t| f(t)).count() as u32;
        Counts {
            new: n(&|t| !t.known_before),
            open: n(&|t| !t.known_before && !t.handled && t.status != ALLOWED),
            allowed: n(&|t| !t.known_before && t.status == ALLOWED),
            logged: n(&|t| !t.known_before && t.status == LOGGED),
            old: n(&|t| t.known_before),
        }
    }
}

/// (outcome, reason) of a scan: "found", "clean", "stopped" or "failed", with an id that says why it
/// failed. Anything new that Defender recorded counts first, whatever became of the scan. An old threat
/// doesn't hide that the scan never ran. "clean" needs all three: exit code 0, a scan that finished,
/// and nothing in the records, new or old.
fn judge(exit: Option<i32>, end: End, hr: &str, asked_to_stop: bool, found: Result<Counts, ()>) -> (&'static str, &'static str) {
    match found {
        Ok(f) if f.new > 0 => ("found", ""),
        _ if hr.eq_ignore_ascii_case(HR_BUSY) => ("failed", "busy"),
        // without the records it isn't even known whether something was found until then
        _ if end == End::Stopped || (asked_to_stop && end != End::Finished) => ("stopped", if found.is_err() { "records" } else { "" }),
        _ if hr.eq_ignore_ascii_case(HR_SERVICE) => ("failed", "service"),
        _ if end == End::Error => ("failed", "error"),
        Err(()) => ("failed", "records"),
        Ok(_) if end == End::Missing => ("failed", "no_end"),
        Ok(f) if f.old > 0 => ("found", ""),
        Ok(_) if exit == Some(0) => ("clean", ""),
        Ok(_) => ("failed", "exit"),
    }
}

/// Our scan's own events: the start (its scan id) and how it ended. `params` is 1 for a quick and 2
/// for a full scan; trigger 60 = on demand on the 13900KS (Microsoft doesn't document that field, so a
/// start without it counts as well).
fn end_of_scan<'a>(events: &'a [Event], params: &str) -> (End, Option<&'a Event>) {
    let start = events.iter().find(|e| e.id == 1000 && e.get("Scan Parameters Index") == params && matches!(e.get("Scan Trigger Index"), "60" | ""));
    let Some(id) = start.map(|s| s.get("Scan ID")).filter(|id| !id.is_empty()) else { return (End::Missing, None) };
    match events.iter().find(|e| matches!(e.id, 1001 | 1002 | 1005) && e.get("Scan ID") == id) {
        Some(e) => (match e.id { 1001 => End::Finished, 1002 => End::Stopped, _ => End::Error }, Some(e)),
        None => (End::Missing, None),
    }
}

/// Kept as numbers and ids, so that the page says it in the language of the day.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ScanResult {
    /// "quick" | "full" | "offline"
    pub kind: String,
    /// "clean" | "found" | "stopped" | "failed" | "unsure" (an offline scan: Windows doesn't say how it went)
    pub outcome: String,
    pub reason: String,
    /// an error code, for the reasons that have one
    pub code: String,
    pub started_ms: i64,
    pub ended_ms: i64,
    /// the virus definitions the scan used
    pub signature_version: String,
    pub signature_ms: Option<i64>,
    /// updating them first didn't work: the error code, or "timeout"
    pub update_failed: String,
    pub threats: Vec<Threat>,
    pub more_threats: u32,
    pub counts: Counts,
    /// something was found, but the scan didn't get to its end
    pub partial: bool,
    /// MpCmdRun says that something is left to do, and none of the finds says what
    pub leftover: bool,
    pub blind: Blind,
}

/// What Defender's settings kept this scan from looking at, or from saying (`Limits` at its start).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Blind {
    /// the settings couldn't be read
    pub unread: bool,
    /// so many places and file types
    pub excluded: u32,
    /// finds are let pass, and may not have been reported
    pub allows: bool,
    /// a full scan without USB sticks / without other computers' drives
    pub no_usb: bool,
    pub no_network: bool,
}

impl Blind {
    fn of(kind: &str, limits: Result<Limits, String>) -> Blind {
        match limits {
            Ok(l) => Blind {
                unread: false,
                excluded: l.excluded.len() as u32,
                allows: l.allowed > 0 || !l.levels.is_empty(),
                no_usb: kind == "full" && l.no_usb,
                no_network: kind == "full" && l.no_network,
            },
            Err(e) => {
                log(&format!("Defender's exclusions weren't read: {e}"));
                Blind { unread: true, ..Default::default() }
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Running {
    pub kind: String,
    pub started_ms: i64,
    /// the newest record in Defender's log when the scan itself began; None = the definitions are still
    /// being updated
    pub record: Option<u64>,
    /// the RigWise that runs it
    pid: u32,
}

/// An offline scan was arranged: Windows restarts for it, so the next RigWise looks for the outcome.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Offline {
    asked_ms: i64,
    record: u64,
    /// keys of Defender's history before it
    seen: Vec<String>,
    signature_version: String,
    signature_ms: Option<i64>,
    blind: Blind,
    /// the traces of the offline scan before this one
    mark: OfflineMark,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Store {
    last: Option<ScanResult>,
    running: Option<Running>,
    offline: Option<Offline>,
}

/// Set only while the file can't hold it: no secured private folder, or writing it failed.
static MEMORY: Mutex<Option<Store>> = Mutex::new(None);

fn store_file() -> Option<PathBuf> {
    Some(util::private_dir()?.join("defender-scan.json"))
}

fn load_store() -> Store {
    if let Some(s) = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return s;
    }
    store_file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_store(s: &Store) {
    let write = |p: PathBuf| serde_json::to_string_pretty(s).map_err(|e| e.to_string()).and_then(|t| util::write_atomic(&p, t).map_err(|e| e.to_string()));
    let saved = store_file().map(write);
    if let Some(Err(e)) = &saved {
        log(&format!("the scan result wasn't saved: {e}"));
    }
    *MEMORY.lock().unwrap_or_else(|e| e.into_inner()) = if saved == Some(Ok(())) { None } else { Some(s.clone()) };
}

/// What earlier runs left open: a scan whose RigWise was closed has no result, and an offline scan is
/// looked up after its restart.
fn settle(mut s: Store) -> Store {
    let before = s.clone();
    let restarted = s.running.as_ref().is_some_and(|r| boot_ms() > r.started_ms);
    if let Some(r) = s.running.clone()
        && !scanning()
        // after a restart another program may have the number of the RigWise that ran it
        && (restarted || r.pid == std::process::id() || !crate::ring0::process_alive(r.pid))
    {
        // Defender goes on by itself: its log may know the end now, or the next time somebody looks
        let end = r.record.map(|base| events_after(base).map(|e| end_of_scan(&e, params(&r.kind)).0));
        let old = now_ms() - r.started_ms > 24 * 3_600_000;
        let over = match &end {
            Some(Ok(End::Missing)) => restarted || old,
            Some(Err(_)) => false, // the log couldn't be read
            _ => true,
        };
        if over || old {
            s.running = None;
        }
        if s.last.as_ref().is_none_or(|l| l.started_ms <= r.started_ms) {
            s.last = Some(closed(&r, end.map(|e| e.unwrap_or(End::Missing)), over));
        }
    }
    if let Some(o) = s.offline.clone()
        && boot_ms() > o.asked_ms
        && let (Ok(events), Ok(h)) = (events_after(o.record), history())
    {
        let r = offline_result(&o, &events, &h, offline_log(), &last_offline_scan());
        if r.reason == "offline_error" || uptime_ms() > OFFLINE_LOOK_MS {
            s.offline = None;
        }
        s.last = Some(r);
    }
    if s != before {
        save_store(&s);
    }
    s
}

/// So long after the restart an offline scan's outcome is looked up again each time: when Defender
/// writes down what it found there isn't documented.
const OFFLINE_LOOK_MS: i64 = 10 * 60_000;

/// RigWise was closed during this scan. `end`: what Defender's log says about it since; None = the scan
/// itself hadn't begun. `over`: it can't be going on any more.
fn closed(r: &Running, end: Option<End>, over: bool) -> ScanResult {
    let reason = match end {
        None => "closed_early",
        Some(End::Finished) => "closed_done",
        Some(_) if over => "closed_cut",
        Some(_) => "closed",
    };
    ScanResult { kind: r.kind.clone(), outcome: "failed".into(), reason: reason.into(), started_ms: r.started_ms, ended_ms: r.started_ms, ..Default::default() }
}

fn uptime_ms() -> i64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() as i64 }
}

fn boot_ms() -> i64 {
    now_ms() - uptime_ms()
}

/// What an offline scan leaves behind. Microsoft documents neither; read on two PCs that had one arranged
/// on 2026-12-23: the G513QY's ran to its end, the 7700X's never ran. The times in there are the recovery
/// environment's (an hour off on the G513QY), so they are only compared with their old values.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct OfflineMark {
    /// the first line of the newest run in its log
    run: String,
    /// `LastOfflineScan`, written at the end of a scan (`OfflineScanRun` isn't of use: it stayed 0 on both)
    scan: String,
}

/// The offline scan's own log. Only SYSTEM and administrators can change it. None = there is none.
fn offline_log() -> Result<Option<String>, String> {
    let p = Path::new(&util::windir()).join(r"Microsoft Antimalware\Support\msssWrapper.log");
    let bytes = match std::fs::File::open(&p).and_then(|f| {
        let mut b = vec![];
        f.take(32 << 20).read_to_end(&mut b).map(|_| b)
    }) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    Ok(Some(match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        b => util::decode(b),
    }))
}

fn last_offline_scan() -> String {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows Defender\Scan");
    key.and_then(|k| k.get_raw_value("LastOfflineScan")).map(|v| v.bytes.iter().map(|b| format!("{b:02X}")).collect()).unwrap_or_default()
}

/// The newest run in that log.
#[derive(Debug, Default, PartialEq)]
struct OfflineRun {
    /// its first line: the date and time, thread and process, so every run has another one
    start: String,
    /// "Offline scan completed with 0x…"; None = it doesn't say that it got there
    result: Option<u32>,
    threats: Option<u32>,
}

fn last_offline_run(text: &str) -> Option<OfflineRun> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let first = lines.iter().rposition(|l| l.strip_prefix("START").is_some_and(|r| r.starts_with(char::is_whitespace)))?;
    let after = |words: &str, base: u32| {
        let rest = lines[first..].iter().rev().find_map(|l| l.split_once(words))?.1;
        u32::from_str_radix(&rest.chars().take_while(|c| c.is_digit(base)).collect::<String>(), base).ok()
    };
    Some(OfflineRun { start: lines[first].into(), result: after("Offline scan completed with 0x", 16), threats: after("threat count=", 10) })
}

/// What came of an offline scan after its restart. "clean" needs the same three things as another scan: its
/// program ended with 0, its log says that it got to the end (and counted no threat), and Defender's records
/// hold nothing new.
fn offline_result(o: &Offline, events: &[Event], h: &History, text: Result<Option<String>, String>, last_scan: &str) -> ScanResult {
    let threats = found(&o.seen.iter().cloned().collect(), h, events);
    let refused = events.iter().find(|e| e.id == 2031);
    let run = text.map(|t| t.and_then(|t| last_offline_run(&t)).filter(|r| r.start != o.mark.run));
    let (mut counted, mut code) = (0, String::new());
    let known = Counts::of(&threats);
    let (outcome, reason) = match &run {
        _ if known.new > 0 => ("found", ""),
        _ if refused.is_some() => ("failed", "offline_error"),
        Ok(Some(OfflineRun { result: Some(0), threats: Some(0), .. })) if known.old > 0 => ("found", ""), // as `judge`
        Ok(Some(OfflineRun { result: Some(0), threats: Some(0), .. })) => ("clean", ""),
        // it found something that Defender's records don't show (yet)
        Ok(Some(OfflineRun { result: Some(0), threats: Some(n), .. })) => {
            counted = *n;
            ("unsure", "offline_threats")
        }
        Ok(Some(OfflineRun { result: Some(0), threats: None, .. })) => ("unsure", "offline"),
        // the registry says that it got to its end, in other words than these
        Ok(Some(OfflineRun { result: None, .. })) if last_scan != o.mark.scan => ("unsure", "offline"),
        Ok(Some(r)) => {
            code = r.result.map(|c| code_text(c as i32)).unwrap_or_default();
            ("failed", "offline_cut")
        }
        // it ran, but where this Windows keeps its log isn't known; or the log can't be read
        Ok(None) if last_scan != o.mark.scan => ("unsure", "offline"),
        Ok(None) => ("failed", "offline_none"),
        Err(_) => ("unsure", "offline"),
    };
    if let Some(e) = refused {
        code = e.get("Error Code").to_string();
    }
    let mut r = ScanResult {
        kind: "offline".into(),
        outcome: outcome.into(),
        reason: reason.into(),
        code,
        started_ms: o.asked_ms,
        ended_ms: o.asked_ms,
        signature_version: o.signature_version.clone(),
        signature_ms: o.signature_ms,
        partial: outcome == "found" && matches!(&run, Ok(Some(r)) if r.result != Some(0)),
        blind: o.blind.clone(),
        ..Default::default()
    }
    .with_threats(threats);
    r.counts.new += counted;
    r
}

impl ScanResult {
    fn with_threats(mut self, mut list: Vec<Threat>) -> Self {
        self.counts = Counts::of(&list);
        // what still needs the user first
        list.sort_by_key(|t| (t.handled, std::cmp::Reverse(t.severity)));
        self.more_threats = list.len().saturating_sub(MAX_THREATS) as u32;
        list.truncate(MAX_THREATS);
        self.threats = list;
        self
    }
}

// ------------------------------------------------------------------ scanning

static SCANNING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// this scan got as far as starting Defender's client
static CLIENT: AtomicBool = AtomicBool::new(false);

/// A scan of this RigWise runs, from the update before it to the check after it.
pub fn scanning() -> bool {
    SCANNING.load(Ordering::SeqCst)
}

/// How far our scan is, for the question before quitting: "" (none), "update" (quitting means no scan)
/// or "scan" (Defender goes on, and nobody checks its result).
pub fn stage() -> &'static str {
    match (scanning(), CLIENT.load(Ordering::SeqCst)) {
        (false, _) => "",
        (_, false) => "update",
        _ => "scan",
    }
}

/// For the self-updater, which has Defender check its download on a thread of its own: Defender would
/// do both at once, but the safety check goes first.
pub fn wait_until_done() {
    while scanning() {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The page's 停止 (and only while a scan of ours runs: `-Cancel` would end anyone's).
pub fn stop() -> bool {
    let running = scanning();
    if running {
        STOP.store(true, Ordering::SeqCst);
        log("Defender scan: stop asked for");
    }
    running
}

struct Active;

impl Active {
    fn begin() -> Active {
        STOP.store(false, Ordering::SeqCst);
        CLIENT.store(false, Ordering::SeqCst);
        SCANNING.store(true, Ordering::SeqCst);
        Active
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        SCANNING.store(false, Ordering::SeqCst);
    }
}

/// Runs MpCmdRun until it ends (exit code, output) or `each`, asked five times a second, says not to
/// wait any longer (None; the program goes on by itself). No time limit of its own: Microsoft's is a
/// day for a quick scan and 7 days for a full one, and `util::run` would end the program with its scan.
fn client(exe: &Path, args: &[&str], mut each: impl FnMut(&mut Child) -> bool) -> Result<Option<(Option<i32>, String)>, String> {
    let mut child = Command::new(exe)
        .args(args)
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(util::CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())?;
    fn reader(mut r: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut b = vec![];
            let _ = r.read_to_end(&mut b);
            let _ = tx.send(b);
        });
        rx
    }
    let pipes = [child.stdout.take().map(reader), child.stderr.take().map(reader)];
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let text: Vec<u8> = pipes.into_iter().flatten().filter_map(|p| p.recv_timeout(Duration::from_secs(3)).ok()).flatten().collect();
            return Ok(Some((status.code(), util::decode(&text))));
        }
        if !each(&mut child) {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// "" when Defender's virus definitions are up to date now, else why not. Nothing depends on it: the
/// result says how old they were.
fn update_signatures(exe: &Path) -> String {
    let start = Instant::now();
    match client(exe, &["-SignatureUpdate"], |_| !STOP.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(600)) {
        Ok(Some((Some(0), _))) => String::new(),
        Ok(Some((code, out))) => {
            crate::verify::hresult_in(&out).map(str::to_string).unwrap_or_else(|| code.map(code_text).unwrap_or_else(|| "?".into()))
        }
        Ok(None) => "timeout".into(),
        Err(e) => e,
    }
}

/// The scan itself; ends early on `stop()`.
fn run_scan(exe: &Path, kind: &str) -> Result<(Option<i32>, String), String> {
    let (mut asked, mut last): (Option<Instant>, Option<Instant>) = (None, None);
    CLIENT.store(true, Ordering::SeqCst);
    let r = client(exe, &["-Scan", "-ScanType", params(kind)], |child| {
        if STOP.load(Ordering::SeqCst) {
            let first = *asked.get_or_insert_with(Instant::now);
            // again every few seconds: asked before the scan is under way, there is nothing to cancel yet
            if last.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                let r = util::run(&exe.to_string_lossy(), &["-Scan", "-Cancel"], Duration::from_secs(20));
                log(&format!("Defender scan: cancel → {:?}", r.map(|o| o.code)));
                last = Some(Instant::now());
            }
            if first.elapsed() > Duration::from_secs(60) {
                let _ = child.kill(); // Defender ends the scan of a program that is gone
            }
        }
        true
    })?;
    Ok(r.unwrap_or_default())
}

fn params(kind: &str) -> &'static str {
    if kind == "full" { "2" } else { "1" }
}

/// Updates the virus definitions, scans, and says what came of it. `kind`: "quick" or "full". Err only
/// when nothing was started.
pub fn scan(kind: &str, rep: &Reporter) -> Result<ScanResult, String> {
    let _active = Active::begin();
    let d = ask(defender_status).within(ANSWER_SECS).map_err(|e| tr!("查不到 Microsoft Defender 的状态，先不扫描：{e}", e))?;
    let exe = crate::verify::mpcmdrun().filter(|_| d.can_scan()).ok_or_else(|| tr!("Microsoft Defender 现在不是这台电脑的主要杀毒软件，不能用它扫描"))?;
    let mut r = ScanResult { kind: kind.into(), started_ms: now_ms(), ..Default::default() };
    let mut store = load_store();
    store.offline = store.offline.filter(|o| boot_ms() <= o.asked_ms); // this scan's result is the newer one
    store.running = Some(Running { kind: kind.into(), started_ms: r.started_ms, record: None, pid: std::process::id() });
    save_store(&store);

    rep.send("scan", "update", &tr!("先从微软更新病毒库…"));
    r.update_failed = update_signatures(&exe);
    if let Ok(d) = ask(defender_status).within(ANSWER_SECS) {
        (r.signature_version, r.signature_ms) = (d.signature_version, d.signature_ms);
    }
    r.blind = Blind::of(kind, ask(read_limits).within(ANSWER_SECS));
    let r = run_and_judge(r, rep);
    let outcome: Vec<&str> = [&r.outcome, &r.reason, &r.code].into_iter().map(|s| s.as_str()).filter(|s| !s.is_empty()).collect();
    log(&format!(
        "Defender {} scan: {}, {} threats, {} s, definitions {}{}",
        r.kind,
        outcome.join(" "),
        r.counts.new + r.counts.old,
        (r.ended_ms - r.started_ms) / 1000,
        r.signature_version,
        if r.update_failed.is_empty() { String::new() } else { format!(" (update failed: {})", r.update_failed) }
    ));
    let mut store = load_store(); // an offline scan's outcome may have come in meanwhile
    store.running = None;
    store.last = Some(r.clone());
    save_store(&store);
    Ok(r)
}

fn run_and_judge(mut r: ScanResult, rep: &Reporter) -> ScanResult {
    let fail = |mut r: ScanResult, reason: &str, code: String| {
        (r.outcome, r.reason, r.code, r.ended_ms) = ("failed".into(), reason.into(), code, now_ms());
        r
    };
    if STOP.load(Ordering::SeqCst) {
        (r.outcome, r.reason, r.ended_ms) = ("stopped".into(), "early".into(), now_ms());
        r.update_failed.clear();
        return r;
    }
    // without the records from before nothing could be said about the scan afterwards
    let (base, before) = match (newest_record(), history()) {
        (Ok(b), Ok((d, _))) => (b, d.iter().map(Detection::key).collect::<HashSet<_>>()),
        (Err(e), _) | (_, Err(e)) => return fail(r, "records_before", e),
    };
    let mut store = load_store();
    if let Some(run) = &mut store.running {
        run.record = Some(base);
        save_store(&store);
    }
    // the update may have brought a new platform folder
    let Some(exe) = crate::verify::mpcmdrun() else { return fail(r, "start", String::new()) };
    let message = if r.kind == "full" { tr!("Defender 正在全盘扫描…") } else { tr!("Defender 正在快速扫描…") };
    rep.send("scan", "scan", &message);
    let (exit, out) = match run_scan(&exe, &r.kind) {
        Ok(x) => x,
        Err(e) => return fail(r, "start", e),
    };
    rep.send("scan", "check", &tr!("扫描结束，正在核对 Defender 的记录…"));
    let hr = crate::verify::hresult_in(&out).unwrap_or("").to_string();
    log(&format!("Defender scan: MpCmdRun ended with {exit:?} {hr}"));

    // The end event comes with the client's end or a moment later; a find is dealt with after that. Whether
    // one may also be written down after the end isn't known, so "nothing" has to hold for some seconds.
    let started = Instant::now();
    let mut quiet: Option<Instant> = None;
    let (mut events, mut end, mut list);
    loop {
        events = events_after(base);
        end = events.as_ref().map(|e| end_of_scan(e, params(&r.kind)).0).unwrap_or(End::Missing);
        list = match (&events, history()) {
            (Ok(e), Ok(h)) => Ok(found(&before, &h, e)),
            (Err(e), _) => Err(e.clone()),
            (_, Err(e)) => Err(e),
        };
        let open = list.as_ref().is_ok_and(|l| l.iter().any(|t| !t.known_before && t.status <= 1));
        let wait = if open { 30 } else if hr.eq_ignore_ascii_case(HR_BUSY) { 0 } else { 15 };
        let settled = match &list {
            Ok(l) if !open && end != End::Missing => Counts::of(l).new > 0 || quiet.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3),
            _ => false,
        };
        if settled || started.elapsed() > Duration::from_secs(wait) {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let (outcome, reason) = judge(exit, end, &hr, STOP.load(Ordering::SeqCst), list.as_ref().map(|l| Counts::of(l)).map_err(|_| ()));
    (r.outcome, r.reason, r.ended_ms) = (outcome.into(), reason.into(), now_ms());
    r.code = match reason {
        "error" => events.as_ref().ok().and_then(|e| end_of_scan(e, params(&r.kind)).1).map(|e| e.get("Error Code").to_string()).unwrap_or(hr),
        "exit" => if hr.is_empty() { exit.map(|c| c.to_string()).unwrap_or_default() } else { hr },
        "records" => list.as_ref().err().cloned().unwrap_or_default(),
        _ => hr,
    };
    r.partial = outcome == "found" && !(end == End::Finished && matches!(exit, Some(0 | 2)));
    let list = list.unwrap_or_default();
    r.leftover = outcome == "found" && !r.partial && exit == Some(2) && list.iter().all(|t| t.handled);
    r.with_threats(list)
}

// ------------------------------------------------------------------ offline scan

/// Whether Defender's offline scan may be started from here. `blockers` are ids, "…_unknown" where
/// Windows gave no answer, which stops it as well: the scan restarts the PC at once, and with BitLocker
/// on Windows may ask for the recovery key afterwards. RigWise doesn't suspend BitLocker.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct OfflineCheck {
    pub ok: bool,
    pub blockers: Vec<String>,
}

const X64: u16 = 0x8664;
const X86: u16 = 0x014C;

/// The processor type Windows runs on, also when this x64 program runs emulated on ARM.
fn native_machine() -> Option<u16> {
    use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE;
    use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
    let (mut process, mut native) = (IMAGE_FILE_MACHINE(0), IMAGE_FILE_MACHINE(0));
    unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) }.ok()?;
    Some(native.0)
}

/// `reagentc /info`: its words follow Windows' language, its values don't. With the recovery
/// environment on it names a place ("\\?\GLOBALROOT\device\harddisk0\partition4\Recovery\WindowsRE")
/// and a boot entry; with it off the place is empty and the entry all zeros. None = neither.
fn recovery_on(text: &str) -> Option<bool> {
    let place = text.to_lowercase().contains(r"\\?\globalroot\device\");
    let id = |w: &&str| w.len() == 36 && w.split('-').map(str::len).eq([8, 4, 4, 4, 12]);
    let entries: Vec<&str> = text.split(|c: char| !c.is_ascii_hexdigit() && c != '-').filter(id).collect();
    let entry = entries.iter().any(|e| e.bytes().any(|b| b != b'0' && b != b'-'));
    match (place, entry) {
        (true, true) => Some(true),
        (false, false) if !entries.is_empty() => Some(false),
        _ => None,
    }
}

/// Whether BitLocker (or device encryption) protects the Windows drive now.
pub(crate) fn system_drive_locked() -> Result<bool, String> {
    let w = WMIConnection::with_namespace_path(r"ROOT\CIMV2\Security\MicrosoftVolumeEncryption").map_err(|e| e.to_string())?;
    let drive = util::system_drive();
    let rows = system::wmi_query(&w, "SELECT DriveLetter, ProtectionStatus FROM Win32_EncryptableVolume")?;
    let row = rows.iter().find(|r| var_str(r.get("DriveLetter")).eq_ignore_ascii_case(&drive));
    // 0 off (or suspended), 1 on, 2 unknown: the drive is locked
    match row.map(|r| var_str(r.get("ProtectionStatus"))).as_deref() {
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        other => Err(format!("ProtectionStatus {}", other.unwrap_or("-"))),
    }
}

fn blockers(machine: Option<u16>, defender: Option<bool>, recovery: Option<bool>, locked: Option<bool>) -> Vec<String> {
    let mut b = vec![];
    match machine {
        Some(X64 | X86) => {}
        Some(_) => b.push("arm"),
        None => b.push("arm_unknown"),
    }
    match defender {
        Some(true) => {}
        Some(false) => b.push("defender"),
        None => b.push("defender_unknown"),
    }
    match recovery {
        Some(true) => {}
        Some(false) => b.push("recovery"),
        None => b.push("recovery_unknown"),
    }
    match locked {
        Some(false) => {}
        Some(true) => b.push("bitlocker"),
        None => b.push("bitlocker_unknown"),
    }
    b.into_iter().map(String::from).collect()
}

/// Read-only; needs administrator rights (recovery environment, BitLocker).
pub fn offline_check() -> OfflineCheck {
    let (defender, locked) = (ask(defender_status), ask(system_drive_locked));
    let recovery = util::run("reagentc", &["/info"], Duration::from_secs(ANSWER_SECS)).ok().filter(|o| o.ok()).and_then(|o| recovery_on(&o.stdout));
    let defender = defender.within(ANSWER_SECS).ok().map(|d| d.can_scan());
    let locked = locked.within(ANSWER_SECS);
    let blockers = blockers(native_machine(), defender, recovery, locked.as_ref().ok().copied());
    log(&format!("offline scan check: {blockers:?}, BitLocker {locked:?}"));
    OfflineCheck { ok: blockers.is_empty(), blockers }
}

/// Has Windows restart into Defender's offline scan, at once. Returns only when it didn't restart, with
/// the reason.
pub fn offline_start(rep: &Reporter) -> Result<(), String> {
    system::may_restart()?;
    if !offline_check().ok {
        return Err(tr!("现在不能开始离线扫描，请重新检查一次"));
    }
    let record = newest_record()?;
    let (seen, _) = history()?;
    let d = ask(defender_status).within(ANSWER_SECS)?;
    let mut store = load_store();
    store.offline = Some(Offline {
        asked_ms: now_ms(),
        record,
        seen: seen.iter().map(Detection::key).collect(),
        signature_version: d.signature_version,
        signature_ms: d.signature_ms,
        blind: Blind::of("offline", ask(read_limits).within(ANSWER_SECS)),
        mark: OfflineMark {
            run: offline_log().ok().flatten().and_then(|t| last_offline_run(&t)).map(|r| r.start).unwrap_or_default(),
            scan: last_offline_scan(),
        },
    });
    save_store(&store);
    rep.send("scan", "offline", &tr!("正在安排离线扫描，Windows 马上会重启…"));
    // Microsoft's own way in; the restart it asks for ends this program
    let failed = match util::powershell("Start-MpWDOScan -ErrorAction Stop", &[], Duration::from_secs(300)) {
        Ok(o) if o.ok() => None,
        Ok(o) => Some(crate::verify::hresult_in(&format!("{}\n{}", o.stdout, o.stderr)).map(str::to_string).unwrap_or_else(|| o.code.map(code_text).unwrap_or_default())),
        Err(e) => Some(e),
    };
    let start = Instant::now();
    let failed = failed.or_else(|| {
        while start.elapsed() < Duration::from_secs(90) {
            std::thread::sleep(Duration::from_secs(3));
            if let Some(e) = events_after(record).ok().and_then(|l| l.into_iter().find(|e| e.id == 2031)) {
                return Some(e.get("Error Code").to_string());
            }
        }
        None
    });
    match failed {
        Some(e) => {
            store.offline = None;
            save_store(&store);
            log(&format!("offline scan not arranged: {e}"));
            Err(tr!("Windows 没能安排离线扫描（{e}）", e))
        }
        None => Err(tr!("离线扫描安排好了，但 Windows 没有自己重启。保存好文件后重启一次电脑，离线扫描就会开始")),
    }
}

// ------------------------------------------------------------------ Windows Security

/// The addresses of Windows Security's pages. Microsoft documents only `ms-settings:windowsdefender`,
/// which is opened where the app isn't registered; the others are the ones Windows' own programs use
/// (each opened its page on Windows 11 26300, 13900KS, 2026-12-23).
/// Its action links (turn the real-time protection on, start a scan) are never used: RigWise changes
/// none of Defender's settings.
pub fn security_page(page: &str) -> &'static str {
    let registered = winreg::RegKey::predef(winreg::enums::HKEY_CLASSES_ROOT).open_subkey("windowsdefender").is_ok();
    match page {
        _ if !registered => "ms-settings:windowsdefender",
        "threat" => "windowsdefender://threat/",
        "settings" => "windowsdefender://threatsettings/",
        "history" => "windowsdefender://history/",
        "providers" => "windowsdefender://providers/",
        _ => "windowsdefender:",
    }
}

/// For the diagnostic report: what was read, without paths or names of threats. English like the raw
/// hardware data there.
pub fn report_lines(s: &Status) -> String {
    let flag = |f: Option<bool>| f.map(|b| if b { "on" } else { "off" }).unwrap_or("?");
    let time = |t: Option<i64>| t.and_then(chrono::DateTime::from_timestamp_millis).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "never".into());
    let end = |ms: Option<i64>, how: &str| if ms.is_none() { String::new() } else { format!(" ({})", if how.is_empty() { "end not in the log" } else { how }) };
    let mut r = format!("  verdict: {:?} {}\n", s.verdict, s.why);
    match &s.defender {
        Some(d) => r.push_str(&format!(
            "  Microsoft Defender {}: mode \"{}\", service {}, antivirus {}, real-time {}; definitions {} of {}, age {}; quick scan {}{}, full scan {}{}\n",
            d.version,
            d.mode,
            flag(d.service),
            flag(d.antivirus),
            flag(d.realtime),
            d.signature_version,
            time(d.signature_ms),
            d.signature_age.map(|a| a.to_string()).unwrap_or_else(|| "?".into()),
            time(d.quick_ms),
            end(d.quick_ms, &d.quick_end),
            time(d.full_ms),
            end(d.full_ms, &d.full_end)
        )),
        None => r.push_str(&format!("  Microsoft Defender: not read: {}\n", s.defender_error)),
    }
    if s.centre_error.is_empty() {
        r.push_str(&format!("  Security centre: health {}\n", s.health.map(|h| h.to_string()).unwrap_or_else(|| "?".into())));
        for p in &s.products {
            r.push_str(&format!("    {}: {}, up to date: {}\n", p.name, p.state, p.up_to_date.map(|b| b.to_string()).unwrap_or_else(|| "?".into())));
        }
    } else {
        r.push_str(&format!("  Security centre: not read: {}\n", s.centre_error));
    }
    r.push_str(&format!("  threats not dealt with: {}\n", s.open_threats.as_ref().map(|t| t.len().to_string()).unwrap_or_else(|| "not read".into())));
    r.push_str(&match &s.limits {
        Some(l) => format!(
            "  excluded from scans: {}; let pass: {} threats, severities: {}; a full scan leaves out USB sticks: {}, network drives: {}\n",
            l.excluded.len(),
            l.allowed,
            if l.levels.is_empty() { "none".into() } else { l.levels.join(" ") },
            l.no_usb,
            l.no_network
        ),
        None => "  exclusions: not read\n".into(),
    });
    if let Some(l) = &s.last {
        r.push_str(&format!("  last scan: {} {} {} {} at {}, {:?}, {:?}\n", l.kind, l.outcome, l.reason, l.code, time(Some(l.started_ms)), l.counts, l.blind));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(name: &str, state: &str) -> Product {
        Product { name: name.into(), state: state.into(), up_to_date: Some(true), defender: name == "Windows Defender" }
    }

    fn centre_of(health: i32, products: &[(&str, &str)]) -> Result<Centre, String> {
        Ok(Centre { health: Some(health), products: products.iter().map(|(n, s)| product(n, s)).collect() })
    }

    fn defender(mode: &str, on: [bool; 3]) -> Result<Defender, String> {
        Ok(Defender { mode: mode.into(), service: Some(on[0]), antivirus: Some(on[1]), realtime: Some(on[2]), signature_age: Some(0), ..Default::default() })
    }

    const ON: [bool; 3] = [true; 3];

    /// Which antivirus stands in when Defender can't scan an installer.
    #[test]
    fn another_guard_must_be_on() {
        let c = |l: &[(&str, &str)]| guard_in(&centre_of(HEALTH_GOOD, l).unwrap());
        assert_eq!(c(&[("Windows Defender", "off"), ("Norton 360", "on")]), Some("Norton 360".into()));
        for off in ["off", "snoozed", "expired", "unknown"] {
            assert_eq!(c(&[("Windows Defender", "on"), ("Norton 360", off)]), None, "{off}");
        }
        assert_eq!(c(&[]), None);
    }

    /// Every mix of the two sources: who protects this PC.
    #[test]
    fn who_protects() {
        let err = || Err::<Defender, String>("0x800106BA".into());
        let no_centre = || Err::<Centre, String>("0x80070422".into());
        let wd_on = || centre_of(HEALTH_GOOD, &[("Windows Defender", "on")]);
        let v = |c, d| decide(&c, &d);
        // this PC
        assert_eq!(v(wd_on(), defender("Normal", ON)), (Verdict::Protected, ""));
        // Defender guards, the security centre gives no answer
        assert_eq!(v(no_centre(), defender("Normal", ON)), (Verdict::Protected, ""));
        // old definitions
        let mut old = defender("Normal", ON).unwrap();
        old.signature_old = true;
        assert_eq!(v(wd_on(), Ok(old)), (Verdict::Protected, "old_signatures"));
        // Defender says that it guards, Windows isn't content
        assert_eq!(v(centre_of(HEALTH_POOR, &[("Windows Defender", "on")]), defender("Normal", ON)), (Verdict::Protected, "poor"));

        // another antivirus, Defender out of the way in its three ways
        let other = |s| centre_of(HEALTH_GOOD, &[("Windows Defender", "off"), ("Norton 360", s)]);
        assert_eq!(v(other("on"), defender("Passive Mode", ON)), (Verdict::Other, ""));
        assert_eq!(v(other("on"), defender("Not running", [false; 3])), (Verdict::Other, ""));
        assert_eq!(v(other("on"), err()), (Verdict::Other, ""));
        let mut stale = other("on").unwrap();
        stale.products[1].up_to_date = Some(false);
        assert_eq!(v(Ok(stale), err()), (Verdict::Other, "old_signatures"));
        let mut poor = other("on").unwrap();
        poor.health = Some(HEALTH_POOR);
        assert_eq!(v(Ok(poor), err()), (Verdict::Other, "poor"));

        // nothing guards
        let poor = |s| centre_of(HEALTH_POOR, &[("Windows Defender", "off"), ("Norton 360", s)]);
        for s in ["off", "expired", "snoozed"] {
            assert_eq!(v(poor(s), defender("Not running", [false; 3])), (Verdict::Off, "other_off"), "{s}");
            assert_eq!(v(poor(s), defender("Passive Mode", ON)), (Verdict::Off, "other_off"), "{s}");
            assert_eq!(v(poor(s), err()), (Verdict::Off, "other_off"), "{s}");
            // Defender took over and only its switch is off: the old program isn't the matter
            assert_eq!(v(poor(s), defender("Normal", [true, true, false])), (Verdict::Off, "realtime_off"), "{s}");
            assert_eq!(v(poor(s), defender("Passive Mode", [true, true, false])), (Verdict::Off, "other_off"), "{s}");
        }
        let alone = || centre_of(HEALTH_POOR, &[("Windows Defender", "off")]);
        assert_eq!(v(alone(), defender("Normal", [true, true, false])), (Verdict::Off, "realtime_off"));
        assert_eq!(v(alone(), defender("Not running", [false; 3])), (Verdict::Off, "defender_off"));
        assert_eq!(v(alone(), defender("Passive Mode", ON)), (Verdict::Off, "passive"));
        assert_eq!(v(alone(), defender("EDR Block Mode", ON)), (Verdict::Off, "passive"));
        assert_eq!(v(centre_of(HEALTH_POOR, &[]), err()), (Verdict::Off, "defender_off"));
    }

    /// What wasn't read or isn't known is never "protected".
    #[test]
    fn unread_is_not_safe() {
        let err = || Err::<Defender, String>("timeout".into());
        let no_centre = || Err::<Centre, String>("timeout".into());
        let v = |c, d| decide(&c, &d);
        assert_eq!(v(no_centre(), err()), (Verdict::Unknown, "no_centre"));
        assert_eq!(v(no_centre(), defender("Passive Mode", ON)), (Verdict::Unknown, "no_centre"));
        assert_eq!(v(no_centre(), defender("Normal", [true, true, false])), (Verdict::Unknown, "defender_off_no_centre"));
        assert_eq!(v(centre_of(HEALTH_GOOD, &[("Windows Defender", "on")]), err()), (Verdict::Unknown, "no_defender"));
        assert_eq!(v(centre_of(HEALTH_GOOD, &[("Windows Defender", "off")]), err()), (Verdict::Unknown, "conflict"));
        assert_eq!(v(centre_of(HEALTH_POOR, &[("Windows Defender", "on")]), err()), (Verdict::Unknown, "no_defender"));
        assert_eq!(v(centre_of(1, &[("Windows Defender", "off")]), err()), (Verdict::Unknown, "no_defender"));
        // a mode Microsoft doesn't name, or a flag that isn't there
        let wd = || centre_of(HEALTH_POOR, &[("Windows Defender", "on")]);
        assert_eq!(v(wd(), defender("Something New", ON)), (Verdict::Unknown, "mode"));
        assert_eq!(v(wd(), defender("", ON)), (Verdict::Unknown, "mode"));
        let mut half = defender("Normal", ON).unwrap();
        half.realtime = None;
        assert!(!half.protects());
        assert_eq!(v(wd(), Ok(half)), (Verdict::Unknown, "mode"));
        // a product whose state couldn't be read
        for health in [HEALTH_POOR, HEALTH_GOOD] {
            assert_eq!(v(centre_of(health, &[("X", "unknown")]), defender("Not running", [false; 3])), (Verdict::Unknown, "unknown_state"));
        }
        assert_eq!(v(centre_of(HEALTH_POOR, &[("Windows Defender", "unknown")]), err()), (Verdict::Unknown, "no_defender"));
        assert_eq!(v(centre_of(HEALTH_GOOD, &[]), defender("Not running", [false; 3])), (Verdict::Unknown, "conflict"));
        for mode in ["Passive Mode", "EDR Block Mode", "Not running", "Something New", ""] {
            assert!(!defender(mode, ON).unwrap().can_scan(), "{mode}");
        }
        assert!(defender("Normal", [true, true, false]).unwrap().can_scan());
    }

    #[test]
    fn status_row() {
        use wmi::Variant::*;
        let mut r = Row::new();
        for (k, v) in [
            ("AMRunningMode", String("Normal".into())),
            ("AMServiceEnabled", Bool(true)),
            ("AntivirusEnabled", Bool(true)),
            ("RealTimeProtectionEnabled", Bool(true)),
            ("AntivirusSignatureAge", UI4(0)),
            ("DefenderSignaturesOutOfDate", Bool(false)),
            ("AntivirusSignatureVersion", String("1.467.140.0".into())),
            ("AntivirusSignatureLastUpdated", String("20261223081640.000000-420".into())),
            ("QuickScanEndTime", String("20261223141726.877000-420".into())),
            ("FullScanEndTime", Null),
        ] {
            r.insert(k.into(), v);
        }
        let d = Defender::from_row(&r);
        assert!(d.protects() && !d.signature_old && d.full_ms.is_none(), "{d:?}");
        assert_eq!(d.quick_ms, chrono::DateTime::parse_from_rfc3339("2026-12-23T21:17:26.877Z").ok().map(|t| t.timestamp_millis()));
        // never updated, in both of its spellings
        for never in NEVER {
            r.insert("AntivirusSignatureAge".into(), UI4(never));
            let d = Defender::from_row(&r);
            assert!(d.signature_age.is_none() && d.signature_old);
        }
        // an empty answer protects nobody
        assert!(!Defender::from_row(&Row::new()).protects());
        assert_eq!(cim_ms("20261223081640.000000+060"), cim_ms("20261223071640.000000+000"));
        assert_eq!(cim_ms(""), None);
        assert_eq!(cim_ms("2026122308164"), None);
    }

    const NONE: Counts = Counts { new: 0, open: 0, allowed: 0, logged: 0, old: 0 };
    const NEW: Counts = Counts { new: 1, ..NONE };
    const OLD: Counts = Counts { old: 1, ..NONE };

    #[test]
    fn what_scans_leave_out() {
        use wmi::Variant::*;
        let list = |l: &[&str]| Array(l.iter().map(|s| String(s.to_string())).collect());
        let row = |more: Vec<(&str, wmi::Variant)>| {
            let mut r = Row::new();
            for (k, v) in [
                ("ExclusionPath", Null),
                ("ExclusionExtension", Null),
                ("ThreatIDDefaultAction_Actions", Null),
                ("SevereThreatDefaultAction", UI1(0)),
                ("DisableRemovableDriveScanning", Bool(true)),
                ("DisableScanningMappedNetworkDrivesForFullScan", Bool(true)),
            ] {
                r.insert(k.into(), v);
            }
            r.extend(more.into_iter().map(|(k, v)| (k.to_string(), v)));
            Limits::from_row(&r)
        };
        // the 13900KS: nothing set
        let plain = Limits { no_usb: true, no_network: true, ..Default::default() };
        assert_eq!(row(vec![]), Ok(plain.clone()));
        let all = row(vec![("DisableRemovableDriveScanning", Bool(false)), ("DisableScanningMappedNetworkDrivesForFullScan", Bool(false))]).unwrap();
        assert!(!all.no_usb && !all.no_network);
        // Defender doesn't say: they may be left out
        assert!(row(vec![("DisableRemovableDriveScanning", Null)]).unwrap().no_usb);
        // only a full scan leaves those out
        let blind = |kind, l: &Limits| Blind::of(kind, Ok(l.clone()));
        assert_eq!((blind("quick", &plain), blind("offline", &plain)), (Blind::default(), Blind::default()));
        assert_eq!(blind("full", &plain), Blind { no_usb: true, no_network: true, ..Default::default() });
        assert_eq!(blind("full", &all), Blind::default());
        // settings that couldn't be read aren't "nothing left out"
        assert!(Blind::of("quick", Err("timeout".into())).unread);
        let l = row(vec![("ExclusionPath", list(&[r"C:\Dev", r"D:\Games\x.exe"])), ("ExclusionExtension", list(&["vhd", ".iso"]))]).unwrap();
        assert_eq!((l.excluded.join(" "), blind("quick", &l)), (r"C:\Dev D:\Games\x.exe *.vhd *.iso".to_string(), Blind { excluded: 4, ..Default::default() }));
        // hidden from this program: not "none"
        assert!(row(vec![("ExclusionPath", list(&["N/A: Must be an administrator to view exclusions"]))]).is_err());
        // 6 allow, 9 no action, 11 none; 2 is quarantine
        for (action, allows) in [(0, false), (2, false), (10, false), (6, true), (9, true), (11, true)] {
            let l = row(vec![("SevereThreatDefaultAction", UI1(action))]).unwrap();
            assert_eq!((l.levels == ["Severe"], l.allowed, blind("quick", &l).allows), (allows, 0, allows), "{action}");
            let l = row(vec![("ThreatIDDefaultAction_Actions", Array(vec![UI1(2), UI1(action), UI1(action)]))]).unwrap();
            assert_eq!((l.allowed, l.levels.is_empty(), blind("quick", &l).allows), (if allows { 2 } else { 0 }, true, allows), "{action}");
        }
    }

    /// Exit code × how the scan ended × what stands in the records: "clean" exactly once.
    #[test]
    fn judged_by_three_things() {
        let mut clean = 0;
        for exit in [Some(0), Some(2), Some(1), None] {
            for end in [End::Finished, End::Stopped, End::Error, End::Missing] {
                for found in [Ok(NONE), Ok(NEW), Ok(OLD), Err(())] {
                    for hr in ["", HR_BUSY, HR_SERVICE, "0x80508018"] {
                        for asked in [false, true] {
                            let (o, why) = judge(exit, end, hr, asked, found);
                            let done = end == End::Finished && hr != HR_BUSY && hr != HR_SERVICE;
                            let case = format!("{exit:?} {end:?} {found:?} {hr} {asked}");
                            assert_eq!(o == "clean", done && exit == Some(0) && found == Ok(NONE), "{case}");
                            // an old threat is a find only when the scan got to its end
                            assert_eq!(o == "found", found == Ok(NEW) || (done && found == Ok(OLD)), "{case}");
                            // a stop isn't "nothing found until then" when the records couldn't be read
                            assert_eq!(why.is_empty(), o != "failed" && !(o == "stopped" && found.is_err()), "{case}");
                            clean += (o == "clean") as u32;
                        }
                    }
                }
            }
        }
        assert_eq!(clean, 4);
        // the cases seen on the 13900KS
        assert_eq!(judge(Some(0), End::Finished, "", false, Ok(NONE)), ("clean", ""));
        assert_eq!(judge(Some(2), End::Stopped, "0x80508018", true, Ok(NONE)), ("stopped", ""));
        assert_eq!(judge(Some(0), End::Stopped, "", true, Ok(NONE)), ("stopped", "")); // a full scan
        assert_eq!(judge(Some(0), End::Stopped, "", false, Ok(NONE)), ("stopped", "")); // stopped by someone else
        assert_eq!(judge(Some(2), End::Missing, "0x8050111c", false, Ok(NONE)), ("failed", "busy"));
        // exit 2 without a find or an error: something is left for the user, so not clean
        assert_eq!(judge(Some(2), End::Finished, "", false, Ok(NONE)), ("failed", "exit"));
        assert_eq!(judge(Some(0), End::Missing, "", false, Ok(NONE)), ("failed", "no_end"));
        assert_eq!(judge(Some(0), End::Finished, "", false, Err(())), ("failed", "records"));
        assert_eq!(judge(Some(2), End::Error, "0x80508023", false, Ok(NONE)), ("failed", "error"));
        // Defender was busy, or the scan was stopped: an old threat doesn't hide that
        assert_eq!(judge(Some(2), End::Missing, HR_BUSY, false, Ok(OLD)), ("failed", "busy"));
        assert_eq!(judge(Some(2), End::Stopped, "", true, Ok(OLD)), ("stopped", ""));
        assert_eq!(judge(Some(2), End::Finished, "", false, Ok(OLD)), ("found", ""));
    }

    /// Three events of the 13900KS (2026-12-23, names and SID replaced).
    const XML: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Windows Defender' Guid='{11cd958a-c507-4ef3-b3f2-5fd9dfbd2c78}'/><EventID>1000</EventID><Version>0</Version><EventRecordID>2957</EventRecordID></System><EventData><Data Name='Product Name'>Microsoft Defender Antivirus</Data><Data Name='Scan ID'>{5262852A-86C2-4710-B730-F8224DC425F7}</Data><Data Name='Scan Parameters Index'>1</Data><Data Name='Scan Parameters'>Quick Scan</Data><Data Name='User'>A &amp; B</Data><Data Name='Scan Resources'></Data><Data Name='Scan Trigger Index'>60</Data></EventData></Event><Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID Qualifiers='0'>1002</EventID><TimeCreated SystemTime='2026-12-23T21:13:45.5971917Z'/><EventRecordID>2961</EventRecordID></System><EventData><Data Name='Scan ID'>{5262852A-86C2-4710-B730-F8224DC425F7}</Data><Data Name='Scan Parameters Index'>1</Data><Data Name='Stop Reason Index'>1</Data><Data Name='Stop Reason'/></EventData></Event><Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><EventID>1001</EventID><EventRecordID>2965</EventRecordID></System><EventData><Data Name='Scan ID'>{7AFB2CD7-CA58-413B-8DFC-7526CCAB8810}</Data><Data Name='Scan Parameters Index'>1</Data></EventData></Event>";

    #[test]
    fn events_of_a_scan() {
        let e = events_in(XML);
        assert_eq!(e.iter().map(|e| (e.record, e.id)).collect::<Vec<_>>(), [(2957, 1000), (2961, 1002), (2965, 1001)]);
        assert_eq!((e[0].get("User"), e[0].get("Scan Resources"), e[1].get("Stop Reason"), e[1].get("nothing")), ("A & B", "", "", ""));
        // Defender's status dates a stopped scan as well: the same second as the event, the same kind
        let end = chrono::DateTime::parse_from_rfc3339("2026-12-23T14:13:45-07:00").unwrap().timestamp_millis();
        assert_eq!((e[1].ms - end, e[0].ms), (597, 0));
        assert_eq!((how_it_ended(&e, "1", Some(end)), how_it_ended(&e, "2", Some(end)), how_it_ended(&e, "1", Some(end - 20_000))), ("stopped", "", ""));
        assert_eq!((how_it_ended(&e, "1", None), how_it_ended(&[], "1", Some(end))), ("", ""));
        let at = |id: u32, ms: i64| Event { record: 1, id, ms, data: vec![("Scan Parameters Index".into(), "2".into())] };
        // two ends close together: the nearer one is this scan's
        let ends = [at(1002, 1_000), at(1001, 4_000), at(1005, 90_000)];
        assert_eq!((how_it_ended(&ends, "2", Some(4_003)), how_it_ended(&ends, "2", Some(1_002)), how_it_ended(&ends, "2", Some(90_001))), ("done", "stopped", "error"));
        // the 1001 belongs to another scan: this one was stopped
        assert_eq!(end_of_scan(&e, "1").0, End::Stopped);
        // no full scan was started
        assert_eq!(end_of_scan(&e, "2").0, End::Missing);
        // started, no end yet
        assert_eq!(end_of_scan(&e[..1], "1").0, End::Missing);
        // a scheduled scan isn't ours
        let mut scheduled = e.clone();
        scheduled[0].data.retain(|(n, _)| n != "Scan Trigger Index");
        // the field isn't documented: a start without it is taken for ours
        assert_eq!(end_of_scan(&scheduled, "1").0, End::Stopped);
        scheduled[0].data.push(("Scan Trigger Index".into(), "55".into()));
        assert_eq!(end_of_scan(&scheduled, "1").0, End::Missing);
        assert!(events_in("").is_empty());
        // its notes about the definitions: 2000 as on the 13900KS, 2001 as on the 7700X (both 2026-12-30). "Current"
        // is the version that didn't go in there, "Previous" the one in use
        let note = |id: u32, data: &str| {
            let xml = format!("<Event xmlns='x'><System><EventID>{id}</EventID><TimeCreated SystemTime='2026-12-30T08:14:35.5Z'/><EventRecordID>9</EventRecordID></System><EventData>{data}</EventData></Event>");
            events_in(&xml).first().and_then(definition_note).map(|n| (n.at - 1_798_618_475, n.failed))
        };
        assert_eq!(note(2000, "<Data Name='Security intelligence Type Index'>1</Data>"), Some((0, None)));
        assert_eq!(note(2000, "<Data Name='Security intelligence Type Index'>2</Data>"), None);
        assert_eq!(note(2000, "<Data Name='Signature Type Index'>2</Data>"), None);
        let failed = "<Data Name='Current security intelligence Version'>1.469.44.0</Data><Data Name='Previous security intelligence Version'>1.469.41.0</Data>\
            <Data Name='Update Source Index'>1</Data><Data Name='Update Source'>User</Data><Data Name='Unused'></Data><Data Name='Security intelligence Type Index'>1</Data>\
            <Data Name='Security intelligence Type'>AntiVirus</Data><Data Name='Update Type Index'>2</Data><Data Name='Error Code'>0x80070241</Data>\
            <Data Name='Error Description'>A &amp; B </Data><Data Name='Update State Index'>3</Data><Data Name='Update State'>Install</Data><Data Name='Source Path'></Data>";
        assert_eq!(note(2001, failed), Some((0, Some((0x80070241, "A & B".into())))));
        assert_eq!(note(2001, "<Data Name='Error Code'>0x00000000</Data>"), None);
        assert_eq!(note(2001, "<Data Name='Error Code'></Data>"), None);
        assert_eq!(note(1000, ""), None);
    }

    /// The record of the COLORFUL X870E when Defender stopped RigWise 0.11.6's installer (2027-01-01).
    #[test]
    fn a_stopped_installer_is_found_in_the_history() {
        let file = r"C:\ProgramData\RigWise\downloads\rigwise-update\RigWise_0.11.6_x64-setup.exe";
        let d = Detection {
            status: 3,
            resources: vec![format!("file:_{file}"), "process:_pid:9384,ProcessStart:134433010513314726".into()],
            first: "20270101181732.000000+000".into(),
            changed: "20270101181746.000000+000".into(),
            ..Default::default()
        };
        let clicked = chrono::DateTime::parse_from_rfc3339("2027-01-01T18:17:29Z").unwrap().timestamp_millis();
        let met = |d: &Detection, end: &str, since| met_in(std::slice::from_ref(d), end, since);
        assert!(met(&d, "rigwise_0.11.6_X64-setup.exe", clicked) && met(&d, "_0.11.6_x64-setup.exe", 0));
        assert!(!met(&d, "_0.11.7_x64-setup.exe", 0), "another version");
        assert!(!met(&d, "_0.11.6_x64-setup.exe", clicked + 3_600_000), "an older record");
        assert!(!met(&Detection { status: ALLOWED, ..d.clone() }, "_0.11.6_x64-setup.exe", 0), "the user allowed it");
    }

    fn event(id: u32, data: &[(&str, &str)]) -> Event {
        Event { record: 1, id, ms: 0, data: data.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn finds_are_what_is_new() {
        let old = Detection { id: "{A}".into(), threat: 1, status: 3, first: "1".into(), changed: "2".into(), ..Default::default() };
        let new = Detection {
            id: "{B}".into(),
            threat: 2,
            status: 3,
            success: Some(true),
            extra: 8,
            resources: vec![r"file:_C:\x\eicar.com".into(), r"FILE:_C:\X\EICAR.com".into()],
            first: "3".into(),
            changed: "4".into(),
        };
        let known = |active| {
            vec![
                Known { threat: 1, name: "Old".into(), severity: 4, active, ..Default::default() },
                Known { threat: 2, name: "Virus:DOS/EICAR_Test_File".into(), severity: 5, ..Default::default() },
            ]
        };
        let before: HashSet<String> = [old.key()].into();
        // nothing new, the old one is dealt with
        assert!(found(&before, &(vec![old.clone()], known(false)), &[]).is_empty());
        // nothing new, but the old one isn't dealt with
        let f = found(&before, &(vec![old.clone()], known(true)), &[]);
        assert!(f.len() == 1 && f[0].known_before && !f[0].handled, "{f:?}");
        // the user allowed it since: nothing left to do, unless it was found again after that
        let at = |status, day: &str| Detection { id: format!("{{{day}}}"), threat: 1, status, changed: format!("202612{day}120000.000000+060"), ..Default::default() };
        let left = |all: &[Detection]| known(true)[0].open(all);
        assert!(left(&[]) && left(&[at(3, "01")]) && !left(&[at(3, "01"), at(ALLOWED, "02")]));
        assert!(!left(&[at(ALLOWED, "02"), at(3, "01")]) && left(&[at(ALLOWED, "02"), at(1, "03")]));
        let allowed = at(ALLOWED, "02");
        assert!(found(&[allowed.key()].into(), &(vec![allowed.clone()], known(true)), &[]).is_empty());
        // a new one, once, although the event log names it too
        let log = [event(1116, &[("Detection ID", "{b}"), ("Threat Name", "Virus:DOS/EICAR_Test_File"), ("Threat ID", "2")])];
        let f = found(&before, &(vec![old.clone(), new.clone()], known(false)), &log);
        assert_eq!(f.len(), 1);
        // in quarantine, but Defender still wants a restart
        assert_eq!((f[0].name.as_str(), f[0].severity, f[0].status, f[0].handled), ("Virus:DOS/EICAR_Test_File", 5, 3, false));
        assert_eq!((f[0].places.as_slice(), f[0].todo.as_slice()), ([r"C:\x\eicar.com".to_string()].as_slice(), ["restart".to_string()].as_slice()));
        let of = |d: Detection| found(&before, &(vec![d], known(false)), &[]).pop().map(|t| (t.status, t.handled)).unwrap();
        assert_eq!(of(Detection { extra: 0, ..new.clone() }), (3, true));
        // putting it into quarantine didn't work: that isn't "in quarantine"
        assert_eq!(of(Detection { extra: 0, success: Some(false), ..new.clone() }), (FAILED, false));
        assert_eq!(of(Detection { extra: 0, status: ALLOWED, ..new.clone() }), (ALLOWED, false));
        // the old one was found again
        let mut again = old.clone();
        again.changed = "9".into();
        assert_eq!(found(&before, &(vec![again], known(false)), &[]).len(), 1);
        // only the event log knows: dealt with, not dealt with, failed
        let one = |more: &[Event]| {
            let mut l = vec![event(1116, &[("Detection ID", "{C}"), ("Threat Name", "T"), ("Severity ID", "5"), ("Path", r"file:_C:\a; file:_C:\b")])];
            l.extend_from_slice(more);
            let f = found(&before, &(vec![], vec![]), &l);
            assert!(f.len() == 1 && f[0].places == [r"C:\a", r"C:\b"], "{f:?}");
            (f[0].status, f[0].handled)
        };
        assert_eq!(one(&[]), (1, false));
        assert_eq!(one(&[event(1117, &[("Detection ID", "{C}"), ("Action ID", "2")])]), (3, true));
        assert_eq!(one(&[event(1117, &[("Detection ID", "{C}"), ("Action ID", "2"), ("Additional Actions ID", "8")])]), (3, false));
        assert_eq!(one(&[event(1117, &[("Detection ID", "{C}"), ("Action ID", "6")])]), (ALLOWED, false));
        assert_eq!(one(&[event(1118, &[("Detection ID", "{C}"), ("Action ID", "2")])]), (FAILED, false));
        // unwanted software in audit mode: only written down, here without a detection id, each file once
        let pua = |path: &str| event(1160, &[("Threat Name", "PUA:Win32/X"), ("Threat ID", "7"), ("Path", path)]);
        let f = found(&before, &(vec![], vec![]), &[event(1001, &[]), pua(r"file:_C:\a"), pua(r"file:_C:\a"), pua(r"file:_C:\b")]);
        assert_eq!(f.iter().map(|t| (t.status, t.handled, t.places[0].as_str())).collect::<Vec<_>>(), [(LOGGED, false, r"C:\a"), (LOGGED, false, r"C:\b")]);
        // the same one in Defender's list counts once
        let f = found(&before, &(vec![Detection { threat: 7, ..new.clone() }], vec![]), &[pua(r"file:_C:\a")]);
        assert_eq!((f.len(), f[0].status), (1, new.status));
    }

    /// The find on the 13900KS (2026-12-23): Defender's record and its two events, shortened.
    #[test]
    fn a_real_find() {
        const ZIP: &str = r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Startup\rigwise-eicar-test.zip";
        let all = format!("containerfile:_{ZIP}; file:_{ZIP}->eicar.com; startup:_{ZIP}");
        let xml = |id: u32, action: u32| {
            let path = all.replace('>', "&gt;");
            format!("<Event xmlns='x'><System><EventID>{id}</EventID><EventRecordID>{id}</EventRecordID></System><EventData><Data Name='Detection ID'>{{B1}}</Data><Data Name='Threat ID'>2147519003</Data><Data Name='Threat Name'>Virus:DOS/EICAR_Test_File</Data><Data Name='Severity ID'>5</Data><Data Name='Path'>{path}</Data><Data Name='Action ID'>{action}</Data><Data Name='Additional Actions ID'>0</Data></EventData></Event>")
        };
        let events = events_in(&(xml(1116, 9) + &xml(1117, 2)));
        let d = Detection { id: "{B1}".into(), threat: 2147519003, status: 3, success: Some(true), resources: all.split("; ").map(str::to_string).collect(), ..Default::default() };
        let k = Known { threat: d.threat, name: "Virus:DOS/EICAR_Test_File".into(), severity: 5, ..Default::default() };
        // with the history, and from the events alone: one threat, in quarantine, each place once
        for history in [(vec![d], vec![k]), (vec![], vec![])] {
            let f = found(&HashSet::new(), &history, &events);
            assert_eq!(f.iter().map(|t| (t.name.as_str(), t.severity, t.status, t.handled, t.todo.len())).collect::<Vec<_>>(), [("Virus:DOS/EICAR_Test_File", 5, 3, true, 0)]);
            assert_eq!(f[0].places, [ZIP.to_string(), format!("{ZIP}->eicar.com")]);
            // MpCmdRun had ended with 0
            assert_eq!(judge(Some(0), End::Finished, "", false, Ok(Counts::of(&f))), ("found", ""));
        }
    }

    #[test]
    fn unhandled_first_and_capped() {
        let t = |n: usize, handled, severity| Threat { name: n.to_string(), handled, severity, ..Default::default() };
        let mut l: Vec<Threat> = (0..60).map(|n| t(n, true, 1)).collect();
        l.push(t(99, false, 4));
        l.push(t(98, false, 5));
        l.extend((0..70).map(|_| Threat { status: ALLOWED, ..t(1, false, 1) }));
        l.push(Threat { status: LOGGED, ..t(2, false, 1) });
        l.push(Threat { known_before: true, ..t(3, false, 1) });
        let r = ScanResult::default().with_threats(l);
        assert_eq!((r.threats.len(), r.more_threats), (50, 84));
        // counted before the list was cut: the two open ones and the one only written down, 70 let pass
        assert_eq!(r.counts, Counts { new: 133, open: 3, allowed: 70, logged: 1, old: 1 });
        assert_eq!((r.threats[0].name.as_str(), r.threats[1].name.as_str()), ("98", "99"));
        let many: Vec<String> = (0..9).map(|i| format!(r"file:_C:\{i}")).collect();
        assert_eq!((places(&many).0.len(), places(&many).1), (5, 4));
    }

    /// The G513QY's log of 2026-12-23, shortened: a scan that ran to its end, with the errors it has anyway.
    const OFFLINE: &str = "ERRORS_ONLY=0\r\nMAX_SIZE=5120\r\nAPPEND=1\r\nMAX_LINE_SIZE=256\r\n--------\r\nSTART\t2026/12/23 16:03:41:838 TID:2056 PID:1384\r\nINFO\t2026/12/23 16:03:49:197 TID:2056 PID:1384\r\nAutomatic scan started\r\nINFO\t2026/12/23 16:09:13:214 TID:2056 PID:1384\r\nCALLBACK: Scan complete.  hResult=0x0, threat count=0\r\nINFO\t2026/12/23 16:09:13:214 TID:1056 PID:1384\r\nScan completed successfully, attempting to clean any active malware.  Number of threats from scan: 0\r\nERROR\t2026/12/23 16:09:13:231 TID:1056 PID:1384\r\nUnable to open the offline HKLM hive with 0x80070020\r\nINFO\t2026/12/23 16:09:13:231 TID:1056 PID:1384\r\nSetOfflineScanRunFlag returned 0x80070020\r\nINFO\t2026/12/23 16:09:13:231 TID:1056 PID:1384\r\nOffline scan completed with 0x00000000\r\nFINISH\t2026/12/23 16:09:13:231 TID:1056 PID:1384\r\n";

    #[test]
    fn offline_log_newest_run() {
        let one = last_offline_run(OFFLINE).unwrap();
        assert_eq!(one, OfflineRun { start: "START\t2026/12/23 16:03:41:838 TID:2056 PID:1384".into(), result: Some(0), threats: Some(0) });
        // the next run is written after it: broken off, then with a find, then failed
        let more = |rest: &str| last_offline_run(&format!("{OFFLINE}START\t2026/12/24 09:00:00:000 TID:1 PID:2\r\n{rest}")).map(|r| (r.start.contains("12/24"), r.result, r.threats)).unwrap();
        assert_eq!(more("INFO\t…\r\nAutomatic scan started\r\n"), (true, None, None));
        assert_eq!(more("CALLBACK: Scan complete.  hResult=0x0, threat count=12\r\nOffline scan completed with 0x00000000\r\n"), (true, Some(0), Some(12)));
        assert_eq!(more("Offline scan completed with 0x8007045B"), (true, Some(0x8007045B), None));
        assert_eq!(last_offline_run("Starting\r\nSTARTED 1"), None);
    }

    /// After the restart of an offline scan: "clean" only when its own log and Defender's records agree.
    #[test]
    fn offline_scan_outcomes() {
        let o = Offline { asked_ms: 1, record: 5, ..Default::default() };
        let none: History = (vec![], vec![]);
        let arranged = [event(2030, &[])];
        let full = |o: &Offline, e: &[Event], h: &History, log: Result<Option<&str>, String>, scan: &str| offline_result(o, e, h, log.map(|l| l.map(String::from)), scan);
        let r = |e: &[Event], h: &History, log: Result<Option<&str>, String>| {
            let r = full(&o, e, h, log, "");
            (r.outcome, r.reason, r.code)
        };
        let t = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        // the G513QY
        assert_eq!(r(&arranged, &none, Ok(Some(OFFLINE))), t("clean", "", ""));
        // the 7700X: arranged, the PC restarted, nothing was left behind
        assert_eq!(r(&arranged, &none, Ok(None)), t("failed", "offline_none", ""));
        assert_eq!(r(&[], &none, Ok(None)), t("failed", "offline_none", ""));
        // the newest run is the one from before
        let before = Offline { mark: OfflineMark { run: last_offline_run(OFFLINE).unwrap().start, scan: "6F".into() }, ..o.clone() };
        assert_eq!(full(&before, &arranged, &none, Ok(Some(OFFLINE)), "6F").reason, "offline_none");
        // it ran, but how it went isn't known: that isn't "clean"
        for (log, scan) in [(Ok(None), "70"), (Err("denied".to_string()), "6F"), (Ok(Some("START 1\nOffline scan completed with 0x00000000")), "70")] {
            let r = full(&before, &arranged, &none, log, scan);
            assert_eq!((r.outcome.as_str(), r.reason.as_str()), ("unsure", "offline"));
        }
        // no line about its end, although the registry has a new date
        assert_eq!(full(&before, &arranged, &none, Ok(Some("START 1\nAutomatic scan started")), "70").reason, "offline");
        // broken off, failed, refused
        assert_eq!(r(&arranged, &none, Ok(Some("START 1\nAutomatic scan started"))), t("failed", "offline_cut", ""));
        assert_eq!(r(&arranged, &none, Ok(Some("START 1\nthreat count=0\nOffline scan completed with 0x8007045B"))), t("failed", "offline_cut", "0x8007045B"));
        assert_eq!(r(&[event(2031, &[("Error Code", "0x80070002")])], &none, Ok(None)), t("failed", "offline_error", "0x80070002"));
        // it counted a threat that Defender's records don't show
        let two = "START 1\nthreat count=2\nOffline scan completed with 0x00000000";
        let x = full(&o, &arranged, &none, Ok(Some(two)), "");
        assert_eq!((x.outcome.as_str(), x.reason.as_str(), x.counts), ("unsure", "offline_threats", Counts { new: 2, ..NONE }));
        // Defender's records have it: they count first, whatever became of the scan
        let h = (vec![Detection { id: "{A}".into(), status: 4, ..Default::default() }], vec![]);
        for (log, partial) in [(Ok(Some(two)), false), (Ok(None), false), (Ok(Some("START 1")), true)] {
            let r = full(&o, &arranged, &h, log, "");
            assert_eq!((r.outcome.as_str(), r.partial, r.counts), ("found", partial, NEW));
        }
        // one from before that is still open isn't what the offline scan found, and isn't forgotten
        let h = (vec![], vec![Known { threat: 1, name: "Old".into(), active: true, ..Default::default() }]);
        let r = full(&o, &arranged, &h, Ok(Some(OFFLINE)), "");
        assert!(r.outcome == "found" && !r.partial && r.counts == OLD && r.threats[0].known_before, "{r:?}");
    }

    #[test]
    fn closed_during_a_scan() {
        let r = Running { kind: "full".into(), started_ms: 7, ..Default::default() };
        let why = |end, over| {
            let c = closed(&r, end, over);
            assert_eq!((c.kind.as_str(), c.outcome.as_str(), c.started_ms), ("full", "failed", 7));
            c.reason
        };
        // while the definitions were being updated: no scan was started
        assert_eq!(why(None, true), "closed_early");
        // Defender finished it by itself; it didn't; nothing is known, it may still be at it
        assert_eq!(why(Some(End::Finished), true), "closed_done");
        for end in [End::Stopped, End::Error, End::Missing] {
            assert_eq!(why(Some(end), true), "closed_cut");
        }
        assert_eq!(why(Some(End::Missing), false), "closed");
    }

    #[test]
    fn offline_only_when_everything_is_known() {
        let b = |m, d, r, l| blockers(m, d, r, l).join(" ");
        assert_eq!(b(Some(X64), Some(true), Some(true), Some(false)), "");
        assert_eq!(b(Some(0xAA64), Some(true), Some(true), Some(false)), "arm");
        assert_eq!(b(Some(X64), Some(false), Some(false), Some(true)), "defender recovery bitlocker");
        assert_eq!(b(None, None, None, None), "arm_unknown defender_unknown recovery_unknown bitlocker_unknown");
    }

    #[test]
    fn recovery_without_words() {
        let on = "Windows RE location:       \\\\?\\GLOBALROOT\\device\\harddisk0\\partition4\\Recovery\\WindowsRE\r\nBoot Configuration Data (BCD) identifier: 1c962140-2d75-11f1-acd8-ad8f345ba4bd\r\nRecovery image location:\r\nRecovery image index:      0\r\n";
        let off = "Windows RE location:\r\nBoot Configuration Data (BCD) identifier: 00000000-0000-0000-0000-000000000000\r\nRecovery image location:\r\n";
        assert_eq!(recovery_on(on), Some(true));
        assert_eq!(recovery_on(off), Some(false));
        assert_eq!(recovery_on("REAGENTC.EXE: Operation failed: 5\r\n"), None);
        // a place without its boot entry: unclear
        assert_eq!(recovery_on(&on.replace("1c962140-2d75-11f1-acd8-ad8f345ba4bd", "00000000-0000-0000-0000-000000000000")), None);
    }

    /// A file from a later version, or a broken one, must not break the page.
    #[test]
    fn stored_result_reads_back() {
        let s = Store {
            last: Some(ScanResult { kind: "quick".into(), outcome: "found".into(), ..Default::default() }.with_threats(vec![Threat { name: "T".into(), status: 3, ..Default::default() }])),
            running: Some(Running { kind: "full".into(), started_ms: 7, record: Some(5), pid: 4 }),
            offline: Some(Offline::default()),
        };
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&text).unwrap(), s);
        assert_eq!(serde_json::from_str::<Store>(r#"{"last":{"outcome":"clean","new_field":1}}"#).unwrap().last.unwrap().outcome, "clean");
        // an offline scan that a version without `mark` arranged
        let o = serde_json::from_str::<Store>(r#"{"offline":{"asked_ms":1,"record":5,"seen":["a"],"signature_version":"1","signature_ms":2}}"#).unwrap().offline.unwrap();
        assert_eq!((o.record, o.seen.len(), o.mark), (5, 1, OfflineMark::default()));
    }

    /// Read-only: `cargo test --lib live_protection_status -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_protection_status() {
        let t = Instant::now();
        let s = read_status();
        println!("{:.1} s, admin {}\n{}", t.elapsed().as_secs_f64(), s.admin, report_lines(&s));
        println!("{:?}\n{:?}", s.products, s.defender);
        assert!(s.verdict != Verdict::Unknown || !s.why.is_empty());
    }

    /// Read-only, elevated: what the page has to go on without administrator rights.
    #[test]
    #[ignore]
    fn live_status_with_normal_rights() {
        let exe = std::env::current_exe().unwrap();
        let args = ["--exact", "defender::tests::live_protection_status", "--ignored", "--nocapture"].map(String::from);
        let o = crate::elevation::run_as_user(&exe.to_string_lossy(), &args, Duration::from_secs(60)).unwrap();
        println!("{:?}\n{}", o.code, o.stdout);
        assert!(o.stdout.contains("admin false"));
    }

    /// The last scan as the page gets it. One whose RigWise is gone is settled first, as at a start.
    #[test]
    #[ignore]
    fn live_last_scan() {
        let l = status().last.unwrap_or_default();
        println!("last: {} {} {}, still looked for: {}", l.kind, l.outcome, l.reason, load_store().running.is_some());
    }

    /// Read-only: what the offline scan would be stopped by on this PC.
    #[test]
    #[ignore]
    fn live_offline_check() {
        let t = Instant::now();
        println!("{:?} in {:.1} s, machine {:04X?}", offline_check(), t.elapsed().as_secs_f64(), native_machine());
    }

    /// A real scan by Microsoft Defender (elevated; about 2 minutes): updates the definitions, then
    /// `RIGWISE_SCAN`=quick|full, stopped after `RIGWISE_SCAN_STOP` seconds.
    #[test]
    #[ignore]
    fn live_defender_scan() {
        let kind = std::env::var("RIGWISE_SCAN").unwrap_or_else(|_| "quick".into());
        if let Some(s) = std::env::var("RIGWISE_SCAN_STOP").ok().and_then(|s| s.parse::<u64>().ok()) {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(s));
                println!("stop asked for: {}", stop());
            });
        }
        let t = Instant::now();
        let r = scan(&kind, &Reporter::silent("safety"));
        println!("{:.1} s\n{r:#?}", t.elapsed().as_secs_f64());
        assert!(!scanning());
    }
}
