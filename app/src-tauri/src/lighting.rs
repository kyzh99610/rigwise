//! ASUS's lighting parts (HALs) and the registrations they share.
//!
//! LightingService (32-bit) loads one HAL per kind of hardware. Most are DLLs in its own process, a few
//! are programs of their own (motherboard, extension card, ASUS memory). Such a program can only hand its
//! devices over while Windows has the interfaces of its type library registered
//! (`Classes\Interface\{iid}`), and all of ASUS's parts declare the same interfaces (`IAacLedDevice` …).
//!
//! The fault (9800X3D / ROG CROSSHAIR X670E EXTREME, 2026-12-24): uninstalling the Kingston and Patriot
//! lighting plug-ins, each with its own uninstaller, took seven of those interfaces out of both registry
//! views, all of them registered for the motherboard part's library. `/unregserver` unregisters every
//! interface its library names, whoever still needs it. From the next start on LightingService found only
//! the keyboard, mouse and headset; the motherboard's lights, its strip headers and its AniMe Matrix,
//! found at every start before, were gone. The 13900KS lost the same seven the next day.
//!
//! ASUS's own setup doesn't help with /repair: its MSI registers the program only when it is not
//! installed yet. So `repair` runs what that setup runs then, the part's own programs with /regserver.
//!
//! Parts for hardware that isn't there (`idle`): Armoury Crate installs its "Optional Hal" parts, one per
//! maker of memory, drive or card, whatever the PC has. LightingService's logs say at each start how many
//! devices each part found; one that said 0 at every start can go (`clean`), after a click, one at a time,
//! with the shared registrations saved before and compared after each.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{ITypeLib, TKIND_DISPATCH, TKIND_INTERFACE};
use windows::Win32::System::Ole::{LoadTypeLibEx, REGKIND_NONE, TYPEFLAG_FOLEAUTOMATION};
use windows::core::{BSTR, HSTRING};
use serde::Serialize;
use winreg::RegKey;
use winreg::enums::*;

use crate::armoury::{self, ASUS_SIGNER, AURA_HAL, Lost, Optional, Repaired};
use crate::progress::Reporter;
use crate::util::{self, log};
use crate::verify::{self, SigState};

/// The 64-bit and the 32-bit half of the registered classes.
const VIEWS: [&str; 2] = [r"SOFTWARE\Classes", r"SOFTWARE\Classes\WOW6432Node"];
/// Windows' own proxy for interfaces described by a type library: it needs that library registered.
const OLE_PROXY: &str = "{00020424-0000-0000-C000-000000000046}";
const SERVICE: &str = "LightingService";
const MOTHERBOARD: &str = "{E7C8DA76-C9B9-4297-8681-DD878330AFE7}";
/// A program registers itself in well under a second.
const REGISTER_WAIT: Duration = Duration::from_secs(60);
/// How long LightingService may take to ask all its parts: on the X670E EXTREME 41 s with 17 parts, one of
/// which held the SMBus for good, and 8 s without the three that were uninstalled.
const DEVICES_WAIT: Duration = Duration::from_secs(90);
/// So many starts of LightingService have to say that a part found nothing. One scan proves little: a USB
/// filter driver being installed made the motherboard part count 0 four times within three minutes
/// (9950X, 2026-12-23), a keyboard part counted 1 and 0 by turns (9700X).
const MIN_STARTS: usize = 5;
/// LightingService's logs looked at, newest first, 10 MB each: 38 starts in nine weeks on the X670E EXTREME.
const LOGS: usize = 3;
/// Optional parts that are never offered. While SnDDR and NuDDR5Light had lost their version keys Armoury
/// Crate reported error 4152 on every try (7700X, 2026-12-21); how they lost them isn't known.
const KEEP: [&str; 2] = ["{CDED78BA-D5E9-43BC-9871-276FC12EDB1D}", "{49BDAD71-2CE2-450D-BCBC-904419C07F5B}"];
/// What the optional parts are for, where their names say it for certain.
const WHAT: &[(&str, &str)] = &[
    ("{05B8E7A3-7D5D-41DE-B6CC-5E6205837FB7}", tk!("用 ENE 芯片的内存灯")),
    ("{EE372C60-0016-43B5-865C-D5BB2CDDAE6B}", tk!("用 Holtek 芯片的内存灯")),
    ("{D152D981-D7D7-4794-9602-73CFC80D6478}", tk!("金士顿内存灯")),
    ("{4DEC904B-9381-4E53-9E1F-7F8168A715F3}", tk!("Patriot 内存灯")),
    ("{D1545328-2417-4E4A-801A-A7CED274AAE5}", tk!("Patriot M.2 固态硬盘的灯")),
    ("{D37DAC4A-CEDC-453D-8659-6AD9451C9AA8}", tk!("这款固态硬盘卡的灯")),
    ("{662181CB-F1F8-4AD8-ABDD-3661A51A85C7}", tk!("华硕扩展卡的灯")),
];

/// An installed lighting part that is a program of its own.
#[derive(Debug, Clone, PartialEq)]
struct Part {
    /// its class, "{…}"
    id: String,
    name: String,
    version: String,
    /// its programs, 64-bit and 32-bit, with the view each is registered in
    programs: Vec<(&'static str, PathBuf)>,
    /// its type library's id
    library: String,
}

fn hklm(path: &str) -> Option<RegKey> {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ).ok()
}

fn default_value(path: &str) -> String {
    hklm(path).and_then(|k| k.get_value::<String, _>("").ok()).unwrap_or_default().trim().to_string()
}

/// The lighting parts LightingService starts as programs. They register below their device class:
/// `CLSID\{class}\Instance\{AURA_HAL}\Instance\{part}`.
fn programs() -> Vec<Part> {
    let mut out: Vec<Part> = vec![];
    for view in VIEWS {
        let Some(classes) = hklm(&format!(r"{view}\CLSID")) else { continue };
        for class in util::sub_keys(&classes) {
            let Ok(parts) = classes.open_subkey_with_flags(format!(r"{class}\Instance\{AURA_HAL}\Instance"), KEY_READ) else { continue };
            for id in util::sub_keys(&parts).into_iter().filter(|p| crate::apps::is_guid_key(p)) {
                let Some(exe) = program_of(&default_value(&format!(r"{view}\CLSID\{id}\LocalServer32"))) else { continue };
                if let Some(p) = out.iter_mut().find(|p| p.id.eq_ignore_ascii_case(&id)) {
                    if !p.programs.iter().any(|(v, _)| *v == view) {
                        p.programs.push((view, exe));
                    }
                    continue;
                }
                let text = |n: &str| parts.open_subkey_with_flags(&id, KEY_READ).and_then(|k| k.get_value::<String, _>(n)).unwrap_or_default();
                let name = [text("Name"), text("Description")].into_iter().find(|n| !n.trim().is_empty()).unwrap_or_else(|| id.clone());
                out.push(Part { name, version: text("Version"), programs: vec![(view, exe)], library: default_value(&format!(r"{view}\CLSID\{id}\TypeLib")), id });
            }
        }
    }
    out
}

/// The program of a LocalServer32 value: a full path, with or without quotes and switches after it.
fn program_of(command: &str) -> Option<PathBuf> {
    let c = command.trim();
    let path = match c.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => &c[..c.to_ascii_lowercase().find(".exe")? + 4],
    };
    let p = PathBuf::from(path);
    (p.is_absolute() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"))).then_some(p)
}

/// The file of a registered type library.
fn library_file(id: &str) -> Option<PathBuf> {
    let root = format!(r"{}\TypeLib\{id}", VIEWS[0]);
    util::sub_keys(&hklm(&root)?).into_iter().find_map(|version| {
        let languages = hklm(&format!(r"{root}\{version}"))?;
        util::sub_keys(&languages).into_iter().find_map(|l| {
            ["win32", "win64"].iter().map(|w| PathBuf::from(default_value(&format!(r"{root}\{version}\{l}\{w}")))).find(|p| p.is_absolute() && p.is_file())
        })
    })
}

/// The interfaces Windows registers for a type library, id and name: the ones made for automation
/// (RegisterTypeLib leaves the others out). Registers nothing.
fn interfaces(file: &Path) -> Result<Vec<(String, String)>, String> {
    // Windows takes a name that is no type library for a moniker and runs what that names, so only an
    // existing file that no normal program can change gets there
    if !file.is_file() || util::admin_only(file) != Some(true) {
        return Err("not a file only administrators can change".into());
    }
    let lib: ITypeLib = unsafe { LoadTypeLibEx(&HSTRING::from(file.as_os_str()), REGKIND_NONE) }.map_err(|e| e.message())?;
    let mut out = vec![];
    for i in 0..unsafe { lib.GetTypeInfoCount() } {
        let info = unsafe { lib.GetTypeInfo(i) }.map_err(|e| e.message())?;
        let a = unsafe { info.GetTypeAttr() }.map_err(|e| e.message())?;
        let (kind, id, flags) = unsafe { ((*a).typekind, (*a).guid, (*a).wTypeFlags as i32) };
        unsafe { info.ReleaseTypeAttr(a) };
        if kind == TKIND_DISPATCH || (kind == TKIND_INTERFACE && flags & TYPEFLAG_FOLEAUTOMATION.0 != 0) {
            let mut name = BSTR::new();
            let _ = unsafe { lib.GetDocumentation(i as i32, Some(&mut name), None, std::ptr::null_mut(), None) };
            out.push((format!("{{{id:?}}}"), name.to_string()));
        }
    }
    Ok(out)
}

/// Whether Windows can pass this interface between two programs of that half. Which part's library it is
/// registered with doesn't matter, the last one registered wins (the motherboard's on the 9800X3D and
/// 13900KS, ASUS's or Kingston's memory part on the 9700X and 7700X), but that library must be there:
/// uninstalling its part may leave the interface behind.
fn registered(view: &str, interface: &str) -> bool {
    let key = format!(r"{view}\Interface\{interface}");
    let proxy = default_value(&format!(r"{key}\ProxyStubClsid32"));
    if !proxy.eq_ignore_ascii_case(OLE_PROXY) {
        return !proxy.is_empty();
    }
    let library = default_value(&format!(r"{key}\TypeLib"));
    !library.is_empty() && library_file(&library).is_some()
}

/// The interfaces a part needs and Windows doesn't have, per half; Err = its type library couldn't be
/// read, so nothing is known.
fn missing(p: &Part) -> Result<Vec<String>, String> {
    if p.library.is_empty() {
        return Ok(vec![]); // it brings its own way of passing objects, or none
    }
    if hklm(&format!(r"{}\TypeLib\{}", VIEWS[0], p.library)).is_none() {
        return Ok(vec![p.library.clone()]);
    }
    let file = library_file(&p.library).ok_or("no such file")?;
    let all = interfaces(&file)?;
    Ok(p.programs.iter().flat_map(|(view, _)| all.iter().filter(|(id, _)| !registered(view, id)).map(|(_, name)| name.clone())).collect())
}

/// Lighting parts that are installed while the interfaces they hand their devices over with aren't
/// registered (any more), and the names of those that couldn't be looked at. Read-only.
pub fn unregistered() -> (Vec<Lost>, Vec<String>) {
    let (mut out, mut unread) = (vec![], vec![]);
    for p in programs() {
        // a class whose program is gone is another fault: there is nothing left to register
        if !p.programs.iter().all(|(_, exe)| exe.is_file()) {
            continue;
        }
        match missing(&p) {
            Ok(m) if m.is_empty() => {}
            Ok(m) => {
                log(&format!("lighting part {} {}: {} registrations are gone: {}", p.name, p.version, m.len(), m.join(", ")));
                out.push(Lost { id: p.id, name: p.name, version: p.version });
            }
            Err(e) => {
                log(&format!("lighting part {} {}: its type library couldn't be read: {e}", p.name, p.version));
                unread.push(p.name);
            }
        }
    }
    (out, unread)
}

/// Register the parts among `ids` that still have the fault again, each with its own programs, then
/// restart LightingService and look at what it finds.
pub fn repair(ids: &[String], rep: &Reporter) -> Vec<Repaired> {
    let mut wanted: Vec<Part> = programs().into_iter().filter(|p| ids.iter().any(|i| i.eq_ignore_ascii_case(&p.id))).collect();
    // the motherboard part has every shared interface in its library, and it is the one that stays
    wanted.sort_by_key(|p| !p.id.eq_ignore_ascii_case(MOTHERBOARD));
    let mut out: Vec<Repaired> = vec![];
    for p in &wanted {
        rep.send(&p.id, "install", &tr!("正在让 {name} 重新登记…", name = p.name));
        // the parts share their interfaces, so an earlier one may have brought them all back
        let r = match missing(p) {
            Ok(m) if m.is_empty() => Ok(()),
            _ => register(p),
        };
        let (ok, message) = match r {
            Ok(()) => (true, String::new()), // said once the service has been asked
            Err(e) => (false, e),
        };
        log(&format!("lighting part {}: registered again: {ok}, {message}", p.name));
        out.push(Repaired { id: p.id.clone(), name: p.name.clone(), ok, reboot: false, connected: false, lights: true, message });
    }
    if out.iter().any(|r| r.ok) {
        for p in wanted.iter().filter(|p| out.iter().any(|r| r.ok && r.id == p.id)) {
            rep.send(&p.id, "install", &tr!("正在重启华硕的灯光服务，看它认出了哪些设备…"));
        }
        let (reboot, said) = restart_and_look();
        for r in out.iter_mut().filter(|r| r.ok) {
            r.reboot = reboot;
            r.message = tr!("{first}{second}", first = tr!("登记已经补回。"), second = after(&r.id, reboot, said.as_deref()));
        }
    }
    for r in &out {
        rep.send(&r.id, if r.ok { "done" } else { "error" }, &r.message);
    }
    out
}

/// What the restarted service says about a part; `found` None = nothing to go by.
fn after(id: &str, reboot: bool, found: Option<&[Found]>) -> String {
    let devices = found.and_then(|f| f.iter().find(|x| x.id.eq_ignore_ascii_case(id))).map(|x| x.devices);
    match devices {
        _ if reboot => tr!("灯光服务没能重启，重启电脑后生效。"),
        Some(Some(n)) if n > 0 && id.eq_ignore_ascii_case(MOTHERBOARD) => tr!("灯光服务重启后认出了主板灯。"),
        Some(_) if id.eq_ignore_ascii_case(MOTHERBOARD) => tr!("但灯光服务重启后还是没认出主板灯。重启电脑，再到 Armoury Crate 里看看。"),
        // no hardware for the other parts is nothing wrong
        _ => tr!("灯光服务已经重启，到 Armoury Crate 里看看灯光。"),
    }
}
/// The part's own programs with /regserver, as its setup runs them when it installs them. Only ASUS's
/// signed programs, and only from below Program Files, where no normal program can swap them.
fn register(p: &Part) -> Result<(), String> {
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86};
    let homes: Vec<PathBuf> = [&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86].into_iter().filter_map(util::known_folder).collect();
    // all of them are checked before the first one runs
    for (_, exe) in &p.programs {
        let below = |home: &PathBuf| exe.to_string_lossy().to_lowercase().starts_with(&format!(r"{}\", home.to_string_lossy().to_lowercase()));
        if !homes.iter().any(below) || util::admin_only(exe) != Some(true) || !exe.parent().is_some_and(|d| crate::leftovers::admin_folder(&d.to_string_lossy())) {
            return Err(tr!("它的程序放在普通程序也能改的位置，为安全起见没有运行"));
        }
        let sig = verify::authenticode(exe);
        if sig.state != SigState::Valid || !sig.signer.eq_ignore_ascii_case(ASUS_SIGNER) {
            return Err(tr!("它的程序没有有效的华硕数字签名，没有运行"));
        }
    }
    for (_, exe) in &p.programs {
        log(&format!("{} /regserver", exe.display()));
        let w = util::run_and_wait(exe, &["/regserver".to_string()], || false, || {}, REGISTER_WAIT, REGISTER_WAIT)?;
        if w.timed_out || !w.ended {
            return Err(tr!("等了 1 分钟还没结束。重启电脑后重新扫描看看"));
        }
        match w.code.unwrap_or(-1) {
            0 => {}
            code => return Err(tr!("它的程序返回错误 {code}", code)),
        }
    }
    match missing(p) {
        Ok(m) if m.is_empty() => Ok(()),
        _ => Err(tr!("它的程序说登记好了，但登记还是没有回来")),
    }
}

/// Restart LightingService, which keeps what it found when it started: (the PC has to be restarted for it,
/// what its parts found then; None = its log doesn't say).
fn restart_and_look() -> (bool, Option<Vec<Found>>) {
    if !crate::startup::service_is_running(SERVICE) {
        return (false, None); // its next start finds the registrations
    }
    let from = chrono::Local::now().naive_local();
    if let Err(e) = crate::blockers::restart_service(SERVICE) {
        log(&format!("{SERVICE} not restarted: {e}"));
        return (true, None);
    }
    let t = Instant::now();
    while t.elapsed() < DEVICES_WAIT {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(f) = service_log().and_then(|l| found_after(&l, from)) {
            log(&format!("{SERVICE} restarted, devices per part: {}", f.iter().map(|x| format!("{} {:?}", x.id, x.devices)).collect::<Vec<_>>().join(", ")));
            return (false, Some(f));
        }
    }
    log(&format!("{SERVICE} restarted; its log doesn't say what its parts found"));
    (false, None)
}

/// LightingService's log, which it starts anew at 10 MB; older ones get a number (…log.1 the newest).
fn log_file(older: usize) -> PathBuf {
    let dir = PathBuf::from(util::env("ProgramData")).join(r"ASUS\ARMOURY CRATE Diagnosis\LightingService");
    dir.join(if older == 0 { "LightingService.log".to_string() } else { format!("LightingService.log.{older}") })
}

/// The end of the newest log; one start writes less than 1 MB.
fn service_log() -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(log_file(0)).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(4 << 20))).ok()?;
    let mut b = vec![];
    f.read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

/// What one lighting part told LightingService.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    /// the part's class
    id: String,
    /// None = the service couldn't ask it: the log has no number then, which is not the same as 0
    devices: Option<u32>,
}

/// One round of LightingService asking all its parts.
#[derive(Debug, Clone, PartialEq)]
struct Scan {
    /// the service's start: its process, and the day because process numbers come again
    start: String,
    begun: chrono::NaiveDateTime,
    parts: Vec<Found>,
    /// every part has answered or was given up
    complete: bool,
}

/// Reads LightingService's log line by line. The service asks each part in a thread of its own, so the
/// thread's number (the last one in `aurals_<version>_<process>_<thread>`) says which part an answer
/// belongs to. Its lists of device names (GetAuraControllers, GetAllPossibleDeviceId) also name devices
/// the PC doesn't have.
#[derive(Default)]
struct Scans {
    all: Vec<Scan>,
    /// which part of the newest scan a thread asks
    threads: std::collections::HashMap<String, usize>,
}

impl Scans {
    fn line(&mut self, line: &str) {
        const ASK: &str = "Target GUID => ";
        const COUNT: &str = "The enumerated device count of the hal ==> ";
        if !line.contains("[DeviceScanner::") {
            return;
        }
        let Some(time) = line.get(..23).and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S,%3f").ok()) else { return };
        let (process, thread) = line.split_whitespace().nth(2).and_then(|w| w.rsplit_once('_')).unwrap_or(("", ""));
        if line.contains("Enumerated count of hals ==>") {
            self.threads.clear();
            // the same process on the day after is still the same start
            let start = match self.all.last() {
                Some(s) if s.start.split(' ').next() == Some(process) && time - s.begun < chrono::Duration::hours(20) => s.start.clone(),
                _ => format!("{process} {}", time.date()),
            };
            self.all.push(Scan { start, begun: time, parts: vec![], complete: false });
        }
        // a log may begin in the middle of a scan, and its lines then belong to none
        let Some(scan) = self.all.last_mut().filter(|s| !s.complete && s.start.split(' ').next() == Some(process)) else { return };
        if let Some((_, id)) = line.split_once(ASK) {
            self.threads.insert(thread.to_string(), scan.parts.len());
            scan.parts.push(Found { id: id.trim().to_string(), devices: None });
        } else if let Some((_, n)) = line.split_once(COUNT) {
            if let Some(p) = self.threads.get(thread).and_then(|i| scan.parts.get_mut(*i)) {
                p.devices = n.trim().parse().ok();
            }
        } else if line.contains("Total time elapsed for enumerating hal(s)") {
            scan.complete = true;
        }
    }

    fn of(log: &str) -> Vec<Scan> {
        let mut s = Scans::default();
        log.lines().for_each(|l| s.line(l));
        s.all
    }
}

/// What the parts found in the first complete scan that began after `from`; None before one is complete.
fn found_after(log: &str, from: chrono::NaiveDateTime) -> Option<Vec<Found>> {
    Scans::of(log).into_iter().find(|s| s.complete && s.begun >= from).map(|s| s.parts)
}

/// Every scan in LightingService's newest logs, oldest first.
fn history() -> Vec<Scan> {
    use std::io::{BufRead, BufReader};
    let mut s = Scans::default();
    for n in (0..LOGS).rev() {
        let Ok(f) = std::fs::File::open(log_file(n)) else { continue };
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut b = vec![];
        while r.read_until(b'\n', &mut b).is_ok_and(|n| n > 0) {
            // most of its lines are about something else
            if b.get(..160.min(b.len())).is_some_and(|h| h.windows(16).any(|w| w == b"[DeviceScanner::")) {
                s.line(&String::from_utf8_lossy(&b));
            }
            b.clear();
        }
    }
    s.all
}

/// An optional part that found no device at any start of LightingService its logs still have.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Idle {
    /// its class
    pub id: String,
    pub name: String,
    pub version: String,
    /// the hardware it is for, "" = not known for certain
    pub what: String,
    /// so many starts said so
    pub starts: usize,
    /// since this day
    pub since: String,
}

/// At how many starts a part said that it has no device, and since when; None unless that is certain:
/// at least `MIN_STARTS` of them, the newest scan among them, and never a device at any other. A scan
/// counts only when it is complete and some part found something. No number (the part failed, was
/// skipped or couldn't be asked) says nothing.
fn never_found(scans: &[Scan], id: &str) -> Option<(usize, chrono::NaiveDate)> {
    let mut starts: Vec<(&str, chrono::NaiveDate)> = vec![];
    let mut newest = None;
    for s in scans.iter().filter(|s| s.complete) {
        let devices = s.parts.iter().find(|p| p.id.eq_ignore_ascii_case(id)).and_then(|p| p.devices);
        newest = devices;
        match devices {
            Some(0) if s.parts.iter().any(|p| p.devices.is_some_and(|n| n > 0)) => {
                if !starts.iter().any(|(x, _)| *x == s.start) {
                    starts.push((&s.start, s.begun.date()));
                }
            }
            Some(n) if n > 0 => return None,
            _ => {}
        }
    }
    (newest == Some(0) && starts.len() >= MIN_STARTS).then(|| (starts.len(), starts[0].1))
}

/// Whether interfaces other parts need are registered with this part's type library: they would lose them
/// with it for good (on the 7700X they name Kingston's).
fn holds_for_others(p: &Part, all: &[Part]) -> bool {
    all.iter().filter(|q| q.id != p.id).any(|q| {
        let needed = library_file(&q.library).and_then(|f| interfaces(&f).ok());
        // not readable = not known, so it stays
        needed.is_none_or(|n| n.iter().any(|(i, _)| VIEWS.iter().any(|v| default_value(&format!(r"{v}\Interface\{i}\TypeLib")).eq_ignore_ascii_case(&p.library))))
    })
}

/// The optional parts that are installed and never found a device. Read-only.
pub fn idle(optional: &[Optional]) -> Vec<Idle> {
    let installed: Vec<&Optional> = optional.iter().filter(|o| !o.installed.is_empty() && !KEEP.iter().any(|k| k.eq_ignore_ascii_case(&o.id))).collect();
    if installed.is_empty() {
        return vec![];
    }
    let (scans, programs) = (history(), programs());
    installed
        .into_iter()
        .filter_map(|o| {
            let (starts, since) = never_found(&scans, &o.id)?;
            if programs.iter().find(|p| p.id.eq_ignore_ascii_case(&o.id)).is_some_and(|p| holds_for_others(p, &programs)) {
                log(&format!("lighting part {}: no device at {starts} starts, but other parts use its type library", o.model));
                return None;
            }
            let (_, name, _) = armoury::hal_bundle(&o.id)?;
            let what = WHAT.iter().find(|(i, _)| i.eq_ignore_ascii_case(&o.id)).map(|(_, w)| crate::i18n::t(w)).unwrap_or_default();
            Some(Idle { id: o.id.clone(), name, version: o.installed.clone(), what, starts, since: since.format("%Y-%m-%d").to_string() })
        })
        .collect()
}

/// One registration as it was.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    view: &'static str,
    id: String,
    name: String,
    library: String,
    version: String,
}

fn registration(view: &'static str, id: &str) -> Option<Saved> {
    let key = format!(r"{view}\Interface\{id}");
    if !default_value(&format!(r"{key}\ProxyStubClsid32")).eq_ignore_ascii_case(OLE_PROXY) {
        return None;
    }
    let version = hklm(&format!(r"{key}\TypeLib")).and_then(|k| k.get_value::<String, _>("Version").ok()).unwrap_or_default();
    Some(Saved { view, id: id.to_string(), name: default_value(&key), library: default_value(&format!(r"{key}\TypeLib")), version })
}

/// The registrations of every interface the parts in `programs` need.
fn registrations(programs: &[Part]) -> Result<Vec<Saved>, String> {
    let mut out: Vec<Saved> = vec![];
    for p in programs.iter().filter(|p| !p.library.is_empty()) {
        let file = library_file(&p.library).ok_or_else(|| p.name.clone())?;
        for (id, _) in interfaces(&file)? {
            for (view, _) in &p.programs {
                if let Some(s) = registration(view, &id).filter(|s| !out.contains(s)) {
                    out.push(s);
                }
            }
        }
    }
    Ok(out)
}

/// Write back what an uninstall took or changed; how many it were. One whose library went with the
/// uninstalled part stays away: it would lead nowhere.
fn put_back(saved: &[Saved]) -> Result<usize, String> {
    let mut n = 0;
    for s in saved {
        if registration(s.view, &s.id).as_ref() == Some(s) || library_file(&s.library).is_none() {
            continue;
        }
        let write = || -> std::io::Result<()> {
            let (key, _) = RegKey::predef(HKEY_LOCAL_MACHINE).create_subkey(format!(r"{}\Interface\{}", s.view, s.id))?;
            key.set_value("", &s.name)?;
            key.create_subkey("ProxyStubClsid32")?.0.set_value("", &OLE_PROXY)?;
            let (library, _) = key.create_subkey("TypeLib")?;
            library.set_value("", &s.library)?;
            library.set_value("Version", &s.version)
        };
        write().map_err(|e| tr!("登记没能补回去：{e}", e))?;
        n += 1;
    }
    Ok(n)
}

/// Copies of the registrations as .reg files in the admin-only folder, before anything is uninstalled.
fn back_up(saved: &[Saved]) -> Result<PathBuf, String> {
    let base = util::private_dir().filter(|_| util::is_admin()).ok_or_else(|| tr!("机灵的专用文件夹权限没设置好，为安全起见没有卸载"))?;
    let dir = base.join("backups").join("lighting").join(chrono::Local::now().format("%Y%m%d_%H%M%S").to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for s in saved {
        let half = if s.view == VIEWS[0] { "64" } else { "32" };
        crate::registry::export_key(&format!(r"HKEY_LOCAL_MACHINE\{}\Interface\{}", s.view, s.id), &dir.join(format!("{half}-{}.reg", s.id)))?;
    }
    Ok(dir)
}

/// The parts among `before` that found devices and don't any more. Only `programs` are asked about: the
/// others hand their devices over without the shared registrations, and what is plugged in may change.
fn worse(before: &[Found], now: &[Found], programs: &[Part]) -> Vec<String> {
    programs
        .iter()
        .filter(|p| {
            let count = |f: &[Found]| f.iter().find(|x| x.id.eq_ignore_ascii_case(&p.id)).and_then(|x| x.devices).unwrap_or(0);
            count(before) > count(now)
        })
        .map(|p| p.name.clone())
        .collect()
}

/// Uninstall the parts among `ids` that still have no device, one at a time, each with its own setup.
/// After each one the registrations it took along are written back and LightingService has to find what it
/// found before; if it doesn't, the rest stays installed.
pub fn clean(ids: &[String], optional: &[Optional], rep: &Reporter) -> Vec<Repaired> {
    let wanted: Vec<Idle> = idle(optional).into_iter().filter(|i| ids.iter().any(|x| x.eq_ignore_ascii_case(&i.id))).collect();
    let mut out: Vec<Repaired> = vec![];
    let mut stop: Option<String> = None;
    let mut before = history().into_iter().rev().find(|s| s.complete).map(|s| s.parts).unwrap_or_default();
    if !unregistered().0.is_empty() {
        stop = Some(tr!("先修复灯光组件的登记，再来清理"));
    }
    let saved = match registrations(&programs()).and_then(|s| back_up(&s).map(|d| (s, d))) {
        Ok((s, dir)) => {
            log(&format!("{} registrations of the lighting parts saved in {}", s.len(), dir.display()));
            s
        }
        Err(e) => {
            stop.get_or_insert(tr!("没能备份灯光组件的登记，为安全起见没有卸载：{e}", e));
            vec![]
        }
    };
    for i in &wanted {
        let r = match &stop {
            Some(why) => Err(why.clone()),
            None => clean_one(i, &saved, &mut before, rep),
        };
        let (ok, reboot, message) = match r {
            Ok((reboot, m)) => (true, reboot, m),
            Err(e) => {
                stop.get_or_insert(tr!("前面一个没弄好，这个没有动"));
                (false, false, e)
            }
        };
        log(&format!("lighting part {} {}: uninstalled {ok}: {message}", i.name, i.version));
        rep.send(&i.id, if ok { "done" } else { "error" }, &message);
        out.push(Repaired { id: i.id.clone(), name: i.name.clone(), ok, reboot, connected: false, lights: true, message });
    }
    out
}

/// (a restart completes it, what to say)
fn clean_one(i: &Idle, saved: &[Saved], before: &mut Vec<Found>, rep: &Reporter) -> Result<(bool, String), String> {
    rep.send(&i.id, "install", &tr!("正在卸载 {name}…", name = i.name));
    let (bundle, _, _) = armoury::hal_bundle(&i.id).ok_or_else(|| tr!("它的安装程序不在 Windows 的安装缓存里，没法卸载"))?;
    let done = armoury::run_setup(&bundle, "/uninstall");
    // whatever the setup says: what it took from the others comes back first
    let rest: Vec<Part> = programs().into_iter().filter(|p| !p.id.eq_ignore_ascii_case(&i.id)).collect();
    let back = put_back(saved);
    log(&format!("registrations written back: {back:?}"));
    for p in &rest {
        if !matches!(missing(p), Ok(m) if m.is_empty()) {
            register(p)?;
        }
    }
    back?;
    let reboot = done?;
    if !reboot && armoury::hal_bundle(&i.id).is_some() {
        return Err(tr!("它的卸载程序说卸好了，但它还在"));
    }
    rep.send(&i.id, "install", &tr!("正在重启华硕的灯光服务，核对其他设备还在不在…"));
    match restart_and_look() {
        (true, _) => Ok((true, tr!("已经卸载，但灯光服务没能重启。重启电脑后看看灯光。"))),
        (_, None) => Ok((reboot, tr!("已经卸载。灯光服务的日志里还没看到它认出了哪些设备，到 Armoury Crate 里看看灯光。"))),
        (_, Some(now)) => {
            let gone = worse(before, &now, &rest);
            if !gone.is_empty() {
                return Err(tr!("已经卸载，登记也补回了，但灯光服务找到的设备变少了：{list}。重启电脑，再到 Armoury Crate 里看看", list = gone.join(&tr!("、"))));
            }
            *before = now;
            Ok((reboot, tr!("已经卸载，主板灯这些设备都还在。")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_of_local_servers() {
        let mb = PathBuf::from(r"C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe");
        for c in [r"C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe", r#""C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe""#, r#""C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe" -Embedding"#, r"C:\Program Files\ASUS\AacMB\Aac3572MbHal_x86.exe /Automation"] {
            assert_eq!(program_of(c).as_ref(), Some(&mb), "{c}");
        }
        for c in ["", "Aac3572MbHal_x86.exe", r"C:\Program Files\ASUS\AacMB\AacHal.dll", r#""""#] {
            assert_eq!(program_of(c), None, "{c}");
        }
    }

    const EXTENSION: &str = "{662181CB-F1F8-4AD8-ABDD-3661A51A85C7}";
    const MEMORY: &str = "{4BBABBFE-17CA-4AFA-8959-3B1DEFC4421D}";

    /// One scan as LightingService wrote it on the X670E EXTREME (2026-12-24 / 25), shortened: the parts
    /// answer out of order, each in its thread. `board`: the motherboard part's number, None = none given.
    fn scan(minute: &str, board: Option<u32>) -> String {
        let l = |s: &str, thread: u32, x: &str| format!("2026-12-25 {minute}:{s} aurals_3.11.12_4512_{thread} - [AuraController][DeviceScanner::{x}\n");
        let id = |x: &str| format!("CreateHal] Target GUID => {x}");
        [
            l("19,951", 6580, "EnumerateByParameter] Enumerated count of hals ==> 3"),
            l("19,955", 7524, &id(EXTENSION)),
            l("19,959", 7544, &id(MOTHERBOARD)),
            l("20,164", 7524, "EnumerateByParameter] The enumerated device count of the hal ==> 0"),
            l("20,237", 8800, &id(MEMORY)),
            board.map(|n| l("20,680", 7544, &format!("EnumerateByParameter] The enumerated device count of the hal ==> {n}"))).unwrap_or(l("20,680", 7544, "EnumerateByParameter] Rolling back 1 ...")),
            l("21,279", 8800, "EnumerateByParameter] @@@@@ Creating the hal - FAILED !"),
            l("28,109", 6580, "EnumerateByParameter] Total time elapsed for enumerating hal(s)/creating hal(s)/enumerating device(s)/initializing device(s) = 8187.000000"),
        ]
        .concat()
    }

    #[test]
    fn what_each_part_found() {
        let at = |t: &str| chrono::NaiveDateTime::parse_from_str(&format!("2026-12-25 {t}"), "%Y-%m-%d %H:%M:%S").unwrap();
        let found = |board| [(EXTENSION, Some(0)), (MOTHERBOARD, board), (MEMORY, None)].map(|(id, devices)| Found { id: id.into(), devices }).to_vec();
        let (old, new) = (scan("11:38", None), scan("12:40", Some(5)));
        // no number is not 0
        assert_eq!(found_after(&old, at("11:38:00")), Some(found(None)));
        // only what was written after the restart counts, and only once the scan is complete
        assert_eq!(found_after(&old, at("12:40:00")), None);
        assert_eq!(found_after(&(old.clone() + new.rsplit_once("2026").unwrap().0), at("12:40:00")), None);
        assert_eq!(found_after(&(old + &new), at("12:40:00")), Some(found(Some(5))));
        // the tail of a log that starts in the middle of a scan
        assert_eq!(found_after(new.split_once('\n').unwrap().1, at("12:40:00")), None);
        assert_eq!(found_after("", at("12:40:00")), None);
    }

    /// A log over several starts: (day, process, the motherboard's number, the extension card's).
    fn log_of(starts: &[(u32, u32, Option<u32>, Option<u32>)]) -> Vec<Scan> {
        let text: String = starts
            .iter()
            .map(|(day, process, board, ext)| {
                let one = scan("11:38", *board).replace("2026-12-25", &format!("2026-12-{day:02}")).replace("_4512_", &format!("_{process}_"));
                let n = ext.map(|n| format!("The enumerated device count of the hal ==> {n}\n")).unwrap_or("Rolling back 1 ...\n".into());
                one.replacen("The enumerated device count of the hal ==> 0\n", &n, 1)
            })
            .collect();
        Scans::of(&text)
    }

    #[test]
    fn only_many_clear_answers_make_a_part_idle() {
        let day = |d| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let five: Vec<_> = (1..=5).map(|d| (d, 4000 + d, Some(5), Some(0))).collect();
        assert_eq!(never_found(&log_of(&five), EXTENSION), Some((5, day(1))));
        // found something, failed (no number), and a class the log doesn't know
        assert_eq!(never_found(&log_of(&five), MOTHERBOARD), None);
        assert_eq!(never_found(&log_of(&five), MEMORY), None);
        assert_eq!(never_found(&log_of(&five), "{D152D981-D7D7-4794-9602-73CFC80D6478}"), None);
        assert_eq!(never_found(&log_of(&five[1..]), EXTENSION), None, "four starts are too few");
        let with = |x| [five.clone(), vec![x]].concat();
        // one start with a device is enough to keep it
        assert_eq!(never_found(&log_of(&with((6, 4006, Some(5), Some(1)))), EXTENSION), None);
        // no number at the newest start: nothing is known now, as after the registrations were lost
        assert_eq!(never_found(&log_of(&with((6, 4006, None, None))), EXTENSION), None);
        // no number at an earlier start says nothing either way
        let gap = [vec![(1, 4100, Some(5), None)], five.clone()].concat();
        assert_eq!(never_found(&log_of(&gap), EXTENSION), Some((5, day(1))));
        // a scan in which no part found anything doesn't count, and several scans of one start count once
        assert_eq!(never_found(&log_of(&[five[1..].to_vec(), vec![(6, 4006, Some(0), Some(0))]].concat()), EXTENSION), None);
        assert_eq!(never_found(&log_of(&[five[1..].to_vec(), vec![five[4]; 3]].concat()), EXTENSION), None);
    }

    /// Only the program parts are compared, and only for devices they had.
    #[test]
    fn fewer_devices_after_an_uninstall_are_noticed() {
        let part = |id: &str, name: &str| Part { id: id.into(), name: name.into(), version: "1".into(), programs: vec![], library: String::new() };
        let f = |board, keyboard| vec![Found { id: MOTHERBOARD.into(), devices: board }, Found { id: "{AE9DB4C8-4F2A-4756-9B11-2F6D78C61F1A}".into(), devices: keyboard }];
        let parts = [part(MOTHERBOARD, "board"), part(EXTENSION, "card")];
        assert!(worse(&f(Some(5), Some(1)), &f(Some(5), Some(0)), &parts).is_empty());
        assert_eq!(worse(&f(Some(5), Some(1)), &f(None, Some(1)), &parts), ["board"]);
        assert_eq!(worse(&f(Some(5), Some(1)), &f(Some(4), Some(1)), &parts), ["board"]);
        assert!(worse(&f(None, Some(1)), &f(Some(5), Some(1)), &parts).is_empty());
    }

    /// Only the motherboard part's own devices say that it works again.
    #[test]
    fn what_the_service_found_is_said_as_it_is() {
        let board = |devices| [Found { id: EXTENSION.into(), devices: Some(0) }, Found { id: MOTHERBOARD.into(), devices }];
        let good = after(MOTHERBOARD, false, Some(&board(Some(5))));
        for other in [after(MOTHERBOARD, false, Some(&board(Some(0)))), after(MOTHERBOARD, false, Some(&board(None))), after(MOTHERBOARD, false, None), after(MOTHERBOARD, true, None)] {
            assert_ne!(good, other);
        }
        // a part without hardware here has nothing to find, which is no fault
        assert_eq!(after(EXTENSION, false, Some(&board(Some(5)))), after(MOTHERBOARD, false, None));
    }
    /// Read-only: the parts that are programs, their interfaces, and which are registered in each half.
    /// `cargo test --lib live_lighting_parts -- --ignored --nocapture`
    #[test]
    #[ignore = "reads this PC"]
    fn live_lighting_parts() {
        let t = Instant::now();
        let parts = programs();
        println!("{} parts are programs, {:?}", parts.len(), t.elapsed());
        for p in &parts {
            println!("{} {} {} library {} {:?}", p.id, p.name, p.version, p.library, library_file(&p.library));
            for (view, exe) in &p.programs {
                let sig = verify::authenticode(exe);
                let safe = util::admin_only(exe) == Some(true) && exe.parent().is_some_and(|d| crate::leftovers::admin_folder(&d.to_string_lossy()));
                println!("  {view}: {} admin-only {safe}, {:?} {}", exe.display(), sig.state, sig.signer);
            }
            match library_file(&p.library).map(|f| interfaces(&f)) {
                Some(Ok(all)) => all.iter().for_each(|(id, name)| println!("  {id} {name}: 64-bit {}, 32-bit {}", registered(VIEWS[0], id), registered(VIEWS[1], id))),
                other => println!("  interfaces: {other:?}"),
            }
        }
        let t = Instant::now();
        println!("unregistered: {:?}, {:?}", unregistered(), t.elapsed());
        let t = Instant::now();
        let all = history();
        println!("{} scans in the logs, read in {:?}; newest {:?}", all.len(), t.elapsed(), all.last().map(|s| (&s.start, s.complete)));
        for p in all.last().map(|s| s.parts.clone()).unwrap_or_default() {
            println!("  {} now {:?}, never found anything: {:?}", p.id, p.devices, never_found(&all, &p.id));
        }
        // what a clean-up would save first, without saving it
        println!("registrations: {:?}", registrations(&parts).map(|s| s.len()));
    }
}
