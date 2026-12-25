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

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{ITypeLib, TKIND_DISPATCH, TKIND_INTERFACE};
use windows::Win32::System::Ole::{LoadTypeLibEx, REGKIND_NONE, TYPEFLAG_FOLEAUTOMATION};
use windows::core::{BSTR, HSTRING};
use winreg::RegKey;
use winreg::enums::*;

use crate::armoury::{ASUS_SIGNER, AURA_HAL, Lost, Repaired};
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

/// The end of LightingService's log, which it starts anew at 10 MB; one start writes less than 1 MB.
fn service_log() -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let p = PathBuf::from(util::env("ProgramData")).join(r"ASUS\ARMOURY CRATE Diagnosis\LightingService\LightingService.log");
    let mut f = std::fs::File::open(p).ok()?;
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

/// What the parts found in the first complete scan LightingService wrote down after `from`; None before
/// one is complete. The service asks each part in a thread of its own, so the thread's number (the last
/// one in `aurals_<version>_<process>_<thread>`) says which part an answer belongs to. Its lists of device
/// names (GetAuraControllers, GetAllPossibleDeviceId) also name devices the PC doesn't have.
fn found_after(log: &str, from: chrono::NaiveDateTime) -> Option<Vec<Found>> {
    const ASK: &str = "Target GUID => ";
    const COUNT: &str = "The enumerated device count of the hal ==> ";
    let mut scan: Option<(Vec<Found>, std::collections::HashMap<&str, usize>)> = None;
    for line in log.lines().filter(|l| l.contains("[DeviceScanner::")) {
        let time = line.get(..23).and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S,%3f").ok());
        if time.is_none_or(|t| t < from) {
            continue;
        }
        if line.contains("Enumerated count of hals ==>") {
            scan = Some(Default::default());
        }
        // the log's tail may start in the middle of a scan
        let Some((parts, threads)) = scan.as_mut() else { continue };
        let thread = line.split_whitespace().nth(2).unwrap_or("");
        if let Some((_, id)) = line.split_once(ASK) {
            threads.insert(thread, parts.len());
            parts.push(Found { id: id.trim().to_string(), devices: None });
        } else if let Some((_, n)) = line.split_once(COUNT) {
            if let Some(p) = threads.get(thread).and_then(|i| parts.get_mut(*i)) {
                p.devices = n.trim().parse().ok();
            }
        } else if line.contains("Total time elapsed for enumerating hal(s)") {
            return scan.map(|(parts, _)| parts);
        }
    }
    None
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
        let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).unwrap();
        println!("the first scan of today: {:#?}", service_log().and_then(|l| found_after(&l, today)));
    }
}
