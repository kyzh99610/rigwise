//! Background services, a driver, tasks and files that ASUS's motherboard software left behind long
//! ago: the 卸载残留 card (卸载软件 page) offers to switch them off and, after a restart, to remove them.
//!
//! The maintainer asked for it on 2026-12-25, on the 7950X3D. That PC has a BIOSTAR board and no ASUS
//! program at all, yet AsusCertService ran at every start, the kernel driver Asusgio3 (AsIO3.sys) was
//! loaded, asComSvc and AsusUpdateCheck were set to start by themselves, four disabled tasks pointed at
//! programs that were gone, and `Program Files (x86)\ASUS` held 193 MB. `leftovers.rs` knows only programs
//! uninstalled through RigWise, so it could not see any of it, and the Armoury Crate card named two of the
//! services and pointed to ASUS's own uninstall tool.
//!
//! Everything is told by `judge` from what `facts` read, and it rather lists nothing than something that
//! is still needed:
//! - Never on a laptop (its hotkeys and power modes need ASUS's services) nor on an ASUS board, whose
//!   BIOS may put AsusUpdateCheck back at the next start.
//! - Never while anything else of ASUS's is there (`others`): an uninstall entry, hidden ones too, a
//!   Store app of ASUS's, a lighting part that is a program of its own, another service or program in
//!   ASUS's folders, a link in there, a service that depends on one of these, a running program that
//!   uses files from there or a lighting part's DLL, or one with a name of ASUS's (`asus_process`), which
//!   is seen even when its files can't be. GPU Tweak III brings a DLL for the same driver.
//! - A list that couldn't be read is named (`unread`) and never counts as empty.
//! - A service counts only when its name, its program's path and the ASUS signature of that program all
//!   fit (`KNOWN`), or when Windows says that there is no file at exactly that path (`missing`).
//!
//! Two steps, each after the user's click and a restore point. First 停用: the start type goes to
//! "disabled" and the old one is kept (`Kept`), so 恢复启用 can put it back. Nothing is stopped: a kernel
//! driver in use must not be, and Talos' reports say that the driver and AsusCertService belong together.
//! Then the user restarts the PC when it suits them. Only when all of them are disabled and none runs any
//! more does the card list the items, and `leftovers::clean` removes the ticked ones as it does for every
//! program: looked for again first, services and tasks exported, files and folders to the Recycle Bin.
//!
//! Lighting parts and their drivers (2026-12-27, the maintainer's decision; until then they were only named).
//! The 7950X3D still had three parts, two of ENE's and one of Verbatim's, and two kernel drivers such parts
//! had brought started with Windows: CtiIo64.sys (service CTIIO, from the installed ENE memory part) and
//! MsIo64.sys (MSIO, of 2023, probably from an older version of it: no file on the PC refers to it). A part that is a
//! DLL counts as in use only while a program has it loaded: on the 13900KS LightingService and
//! asus_framework of Armoury Crate had such DLLs loaded (2026-12-25). Without either, nothing can load them.
//! They go in the last step, with their own uninstaller (`remove_light`): not to the Recycle Bin.
//! Neither driver is ASUS's alone (Patriot's and MSI's lighting programs bring MsIo as well), so both count
//! only when lighting parts of Armoury Crate are registered here, or RigWise switched that driver off
//! before, and when no other program on the PC brings the DLL that talks to them or has it loaded
//! (`Facts.shared`). When one does, drivers and parts stay and the parts are only named.
//!
//! Left alone on purpose: the drivers of ASUS devices (graphics card, monitor, USB audio).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::*;

use crate::leftovers::{self, Leftover};
use crate::util::{self, log};
use crate::verify::{self, SigState};

/// The key of its `LeftoverSet`; the others' are hex numbers.
pub(crate) const KEY: &str = "asus-orphans";
const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
/// The Store's id for ASUS as a publisher, at the end of its packages' full names.
const PUBLISHER_ID: &str = "_qmba6cd70vzyy";
const DISABLED: u32 = 4;

/// A service this module knows: where its program has to be, below `Program Files (x86)\ASUS` or, for
/// `system`, below System32.
struct Known {
    name: &'static str,
    what: &'static str,
    system: bool,
    dir: &'static str,
    exe: &'static str,
    /// "" = ASUS's own, signed by ASUS. Else a lighting part's driver: what the maker's name in its version
    /// information starts with, and Microsoft's hardware program has signed it (`DRIVER_SIGNER`).
    maker: &'static str,
}

/// Who signs drivers that went through Microsoft's hardware program.
const DRIVER_SIGNER: &str = "Microsoft Windows Hardware Compatibility Publisher";
const MICSYS: &str = "MICSYS Technology";
const CTI: &str = "Creative Technology Innovation";

const KNOWN: &[Known] = &[
    Known { name: "AsusCertService", what: tk!("华硕证书服务"), system: false, dir: "asuscertservice", exe: "asuscertservice.exe", maker: "" },
    Known { name: "asComSvc", what: tk!("主板通信"), system: false, dir: "axsp", exe: "atkexcomsvc.exe", maker: "" },
    Known { name: "AsusFanControlService", what: tk!("风扇控制"), system: false, dir: "asusfancontrolservice", exe: "asusfancontrolservice.exe", maker: "" },
    Known { name: "AsusUpdateCheck", what: tk!("开机时检查 Armoury Crate"), system: true, dir: "", exe: "asusupdatecheck.exe", maker: "" },
    Known { name: "Asusgio3", what: tk!("直接访问硬件的驱动"), system: true, dir: "drivers", exe: "asio3.sys", maker: "" },
    Known { name: "MSIO", what: tk!("灯光组件访问硬件用的驱动"), system: true, dir: "drivers", exe: "msio64.sys", maker: MICSYS },
    Known { name: "CTIIO", what: tk!("灯光组件访问硬件用的驱动"), system: true, dir: "drivers", exe: "ctiio64.sys", maker: CTI },
];

/// Services of ASUS programs that are in use when they are there, wherever their files are.
const IN_USE: &[&str] = &["ArmouryCrateService", "ArmouryCrateControlInterface", "LightingService", "ROG Live Service", "GameSDK Service", "asus", "asusm"];

/// Files the services above and their setups put into Windows' own folders, with `Known.maker`.
/// IOMap64.sys ("ASUS Kernel Mode Driver for NT") was on the 7950X3D without a service. The ".old" ones are
/// drivers under the name ENE's uninstaller knows them by when they were still loaded.
const FILES: &[(&str, &str)] = &[
    (r"System32\AsusUpdateCheck.exe", ""),
    (r"System32\AsusDownloadAgent.exe", ""),
    (r"System32\AsusDownLoadLicense.exe", ""),
    (r"System32\AsIO3.dll", ""),
    (r"SysWOW64\AsIO3.dll", ""),
    (r"System32\drivers\AsIO3.sys", ""),
    (r"System32\drivers\IOMap64.sys", ""),
    (r"System32\drivers\MsIo64.sys", MICSYS),
    (r"System32\drivers\MsIo64.old", MICSYS),
    (r"System32\drivers\CtiIo64.sys", CTI),
    (r"System32\drivers\CtiIo64.old", CTI),
];

// ------------------------------------------------------------------ what was read

#[derive(Clone, Debug, PartialEq)]
enum Signed {
    /// by its maker: ASUS, or for a lighting part's driver Microsoft, and the maker's name fits
    Own,
    Other,
    /// the file isn't there
    Gone,
    Unread,
}

#[derive(Clone, Debug)]
struct Svc {
    name: String,
    /// its program, normalized as `leftovers::service_file` does; "" when the entry names none
    file: String,
    /// Windows' start type: 0 to 2 start with Windows, 3 when something asks for it, 4 never
    start: u32,
    /// None = Windows didn't say
    running: Option<bool>,
    needs: Vec<String>,
    /// only looked at for the services in `KNOWN`
    signed: Signed,
}

#[derive(Clone, Debug, Default)]
struct Entry {
    name: String,
    publisher: String,
    /// its folder and its uninstall command
    paths: String,
}

#[derive(Clone, Debug)]
struct Folder {
    name: String,
    path: String,
    /// holds an .exe
    programs: bool,
    /// a junction or symlink, or holds one: it may lead anywhere
    link: bool,
}

#[derive(Clone, Debug)]
struct Light {
    /// its class, "{…}"
    id: String,
    name: String,
    /// a program of its own, not a DLL
    program: bool,
    /// its DLLs, lower case
    files: Vec<String>,
}

/// None = that list couldn't be read.
#[derive(Clone, Debug, Default)]
struct Facts {
    laptop: bool,
    /// the makers of the board and the PC, as the BIOS names them
    makers: Option<Vec<String>>,
    entries: Option<Vec<Entry>>,
    /// full names of the Store packages of every account
    packages: Option<Vec<String>>,
    services: Option<Vec<Svc>>,
    /// the registered lighting parts of Armoury Crate
    lighting: Option<Vec<Light>>,
    /// the folders directly in `Program Files\ASUS` and `Program Files (x86)\ASUS`
    folders: Option<Vec<Folder>>,
    /// running programs of ASUS's by name, and those with files from ASUS's folders, its driver's DLL or a
    /// lighting part's DLL loaded; lower case, no ".exe"
    using: Option<Vec<String>>,
    /// other programs that bring a DLL for the lighting parts' drivers, by path, or have one loaded
    shared: Option<Vec<String>>,
    /// services RigWise switched off here
    switched: Vec<String>,
}

// ------------------------------------------------------------------ what follows from it

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Service {
    pub name: String,
    pub what: String,
    pub file: String,
    /// "on" (starts with Windows), "manual", "disabled"
    pub state: &'static str,
    pub running: bool,
    /// its program isn't there any more: only the entry can go
    pub gone: bool,
    #[serde(skip)]
    start: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Orphans {
    /// "others" (something else of ASUS's is there: nothing is offered), "unread" (a list couldn't be read:
    /// nothing either), "disable" (to be switched off first), "restart" (switched off, still running),
    /// "ready" (off: the items can be removed)
    pub phase: &'static str,
    pub services: Vec<Service>,
    /// other ASUS programs, services and folders, by name
    pub others: Vec<String>,
    /// lists that couldn't be read, by name
    pub unread: Vec<String>,
    /// lighting parts nothing loads any more, by name
    pub lights: Vec<String>,
    /// they stay: another program uses the same drivers
    pub lights_stay: bool,
    /// how many of them RigWise switched off and can switch on again
    pub undo: usize,
    /// 不用了 was clicked on the card
    pub hidden: bool,
}

fn starts_asus(s: &str) -> bool {
    s.trim().to_lowercase().starts_with("asus")
}

/// An uninstall entry of an ASUS program, also one another maker's name is on (ASUS's folder in its
/// paths). The font Armoury Crate installs is no program that could use a service.
fn asus_entry(e: &Entry) -> bool {
    const NAMES: [&str; 9] = ["asus", "myasus", "armoury crate", "aura sync", "aura lighting", "gpu tweak", "ai suite", "driverhub", "rog live service"];
    if e.name.trim().eq_ignore_ascii_case("ROGFontInstaller") {
        return false;
    }
    let (name, publisher, paths) = (e.name.to_lowercase(), e.publisher.to_lowercase(), e.paths.to_lowercase());
    // "Pegasus Mail" isn't ASUS's
    let named = |n: &str| name.match_indices(n).any(|(i, _)| !name[..i].ends_with(char::is_alphanumeric));
    publisher.trim().starts_with("asus") || NAMES.iter().any(|n| named(n)) || paths.contains(r"\asus\") || paths.trim_end_matches(['\\', '"']).ends_with(r"\asus")
}

fn known(name: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|k| k.name.eq_ignore_ascii_case(name))
}

/// ASUS's folders, normalized: Program Files (x86), Program Files, ProgramData.
fn asus_dirs() -> [String; 3] {
    ["ProgramFiles(x86)", "ProgramFiles", "ProgramData"].map(|v| format!(r"{}\asus", util::env(v).trim_end_matches('\\').to_lowercase()))
}

fn below(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|r| r.starts_with('\\'))
}

/// The service's program is where that service's program belongs.
fn in_place(k: &Known, file: &str) -> bool {
    let base = if k.system { format!(r"{}\system32", util::windir().to_lowercase()) } else { asus_dirs()[0].clone() };
    let dir = if k.dir.is_empty() { base } else { format!(r"{base}\{}", k.dir) };
    // the services in ASUS's folder have a folder per version in between, those of Windows' folder never
    let Some(rest) = file.strip_prefix(&format!(r"{dir}\")) else { return false };
    let parts: Vec<&str> = rest.split('\\').collect();
    parts.last() == Some(&k.exe) && (parts.len() == 1 || parts.len() == 2 && !k.system)
}

/// A DLL that talks to one of the lighting parts' drivers, or such a driver, by file name in lower case:
/// msio64.dll, MsIo32_ENE.dll, ctiio64.sys. MSI Afterburner's "MSIOCScanner_x64.exe" is none.
fn driver_file(name: &str) -> bool {
    ["msio", "ctiio"].iter().any(|n| name.strip_prefix(n).is_some_and(|r| r.starts_with(['.', '3', '6', '_']))) && [".dll", ".sys"].iter().any(|x| name.ends_with(x))
}

/// The lighting parts' drivers are Armoury Crate's here: lighting parts are registered or RigWise switched
/// that driver off itself, and nothing else brings one. A list that couldn't be read is named by `judge`.
fn light_driver(f: &Facts, name: &str) -> bool {
    let evidence = f.lighting.iter().flatten().any(|l| !l.program) || f.switched.iter().any(|n| n.eq_ignore_ascii_case(name));
    evidence && !f.shared.as_ref().is_some_and(|l| !l.is_empty())
}

/// None = nothing to say on this PC (see the module comment).
fn judge(f: &Facts) -> Option<Orphans> {
    if f.laptop || f.makers.as_ref().is_some_and(|m| m.iter().any(|x| starts_asus(x))) {
        return None;
    }
    let mut unread: Vec<String> = vec![];
    let mut others: Vec<String> = vec![];
    let add = |list: &mut Vec<String>, x: String| {
        if !x.trim().is_empty() && !list.iter().any(|y| y.eq_ignore_ascii_case(&x)) {
            list.push(x);
        }
    };
    let mut services: Vec<Service> = vec![];
    match &f.services {
        None => unread.push(tr!("Windows 的服务")),
        Some(all) => {
            let dirs = asus_dirs();
            for s in all {
                let Some(k) = known(&s.name) else {
                    if IN_USE.iter().any(|n| n.eq_ignore_ascii_case(&s.name)) || dirs.iter().any(|d| below(&s.file, d)) {
                        add(&mut others, s.name.clone());
                    }
                    continue;
                };
                // somebody else's driver of that name is none of ASUS's software either
                if !k.maker.is_empty() && (!light_driver(f, k.name) || !in_place(k, &s.file) || s.signed == Signed::Other) {
                    continue;
                }
                match s.signed {
                    _ if !in_place(k, &s.file) => add(&mut others, s.name.clone()),
                    Signed::Other => add(&mut others, s.name.clone()),
                    Signed::Unread => add(&mut unread, tr!("{name} 的数字签名", name = s.name.clone())),
                    _ if s.running.is_none() => add(&mut unread, tr!("{name} 是否还在运行", name = s.name.clone())),
                    Signed::Own | Signed::Gone => services.push(Service {
                        name: s.name.clone(),
                        what: crate::i18n::t(k.what),
                        file: s.file.clone(),
                        state: match s.start {
                            DISABLED => "disabled",
                            3 => "manual",
                            _ => "on",
                        },
                        running: s.running != Some(false),
                        gone: s.signed == Signed::Gone,
                        start: s.start,
                    }),
                }
            }
            for s in all.iter().filter(|s| known(&s.name).is_none()) {
                if s.needs.iter().any(|n| services.iter().any(|o| o.name.eq_ignore_ascii_case(n))) {
                    add(&mut others, s.name.clone());
                }
            }
        }
    }
    match &f.entries {
        None => unread.push(tr!("已装软件的列表")),
        Some(l) => l.iter().filter(|e| asus_entry(e)).for_each(|e| add(&mut others, if e.name.trim().is_empty() { "ASUS".into() } else { e.name.clone() })),
    }
    match &f.packages {
        None => unread.push(tr!("商店应用的列表")),
        // "B9ECED6F.ArmouryCrate_6.7.6.0_x64__qmba6cd70vzyy"
        Some(l) => l.iter().filter(|p| p.to_lowercase().ends_with(PUBLISHER_ID)).for_each(|p| {
            let name = p.split('_').next().unwrap_or(p);
            add(&mut others, name.rsplit('.').next().unwrap_or(name).to_string())
        }),
    }
    let mut lights = vec![];
    match &f.lighting {
        None => unread.push(tr!("灯光组件的登记")),
        Some(l) => l.iter().for_each(|x| add(if x.program { &mut others } else { &mut lights }, x.name.clone())),
    }
    match &f.folders {
        None => unread.push(tr!("华硕的软件文件夹")),
        Some(l) => l.iter().filter(|d| d.link || d.programs && !own_folder(&d.name)).for_each(|d| add(&mut others, d.path.clone())),
    }
    match &f.using {
        None => unread.push(tr!("正在运行的程序")),
        Some(l) => l.iter().filter(|u| !own_process(u)).for_each(|u| add(&mut others, format!("{u}.exe"))),
    }
    if f.makers.is_none() {
        unread.push(tr!("主板的厂商"));
    }
    if f.shared.is_none() {
        unread.push(tr!("已装软件的文件夹"));
    }
    let phase = if !others.is_empty() {
        "others"
    } else if !unread.is_empty() {
        "unread"
    } else if services.iter().any(|s| s.state != "disabled") {
        "disable"
    } else if services.iter().any(|s| s.running) {
        "restart"
    } else {
        "ready"
    };
    let lights_stay = f.shared.as_ref().is_some_and(|l| !l.is_empty());
    Some(Orphans { phase, services, others, unread, lights, lights_stay, undo: 0, hidden: false })
}

/// The program of a service in `KNOWN`.
fn own_process(name: &str) -> bool {
    KNOWN.iter().any(|k| k.exe.strip_suffix(".exe") == Some(name))
}

/// A process of ASUS's by its name (lower case, no ".exe"): asus_framework, AsusSoftwareManager,
/// ArmouryCrate.Service … Names are readable for every process, loaded files only for those we may open.
fn asus_process(name: &str) -> bool {
    name.starts_with("asus") || name.starts_with("armourycrate") || ["lightingservice", "rogliveservice"].contains(&name)
}

/// A folder in ASUS's program folder that holds nothing but the program of a service in `KNOWN`.
fn own_folder(name: &str) -> bool {
    KNOWN.iter().any(|k| !k.system && k.dir.eq_ignore_ascii_case(name))
}

// ------------------------------------------------------------------ reading

/// Every sub-key's name; None when Windows didn't hand out all of them.
fn names(k: &RegKey) -> Option<Vec<String>> {
    let l = util::sub_keys(k);
    (l.len() as u32 >= k.query_info().ok()?.sub_keys).then_some(l)
}

/// Windows says that there is no such file or key (ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND). Rust's
/// `NotFound` also covers a drive or a network share that isn't there just now.
fn missing(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(2 | 3))
}

/// There is certainly no file at this path, and the drive and the system folder it would be in are there.
fn no_file(p: &Path) -> bool {
    let path = p.to_string_lossy().to_lowercase();
    let tops = [format!(r"{}\system32", util::windir()), util::env("ProgramFiles(x86)")];
    tops.iter().any(|t| below(&path, &t.trim_end_matches('\\').to_lowercase()) && Path::new(t).is_dir()) && fs::symlink_metadata(p).is_err_and(|e| missing(&e))
}

/// A key that may be missing: Some(None) = it isn't there, None = it can't be read.
fn open(root: &RegKey, path: &str) -> Option<Option<RegKey>> {
    match root.open_subkey_with_flags(path, KEY_READ) {
        Ok(k) => Some(Some(k)),
        Err(e) if missing(&e) => Some(None),
        Err(_) => None,
    }
}

fn text(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).unwrap_or_default()
}

fn makers() -> Option<Vec<String>> {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"HARDWARE\DESCRIPTION\System\BIOS", KEY_READ).ok()?;
    let v: Vec<String> = ["BaseBoardManufacturer", "SystemManufacturer"].iter().map(|n| text(&k, n)).filter(|s| !s.trim().is_empty()).collect();
    (!v.is_empty()).then_some(v)
}

/// The uninstall entries of the PC and of every account whose settings are loaded, hidden ones too.
fn entries() -> Option<Vec<Entry>> {
    const UNINSTALL: [&str; 2] = [r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"];
    let mut out = vec![];
    let mut read = |root: &RegKey| -> Option<usize> {
        let mut n = 0;
        for path in UNINSTALL {
            let Some(list) = open(root, path)? else { continue };
            for name in names(&list)? {
                let Some(k) = open(&list, &name)? else { continue };
                n += 1;
                out.push(Entry { name: text(&k, "DisplayName"), publisher: text(&k, "Publisher"), paths: [text(&k, "InstallLocation"), text(&k, "UninstallString")].join("|") });
            }
        }
        Some(n)
    };
    // no PC has none for all users
    if read(&RegKey::predef(HKEY_LOCAL_MACHINE))? == 0 {
        return None;
    }
    read(&RegKey::predef(HKEY_CURRENT_USER))?;
    // other accounts' settings can be read with administrator rights only, and they are before anything changes
    let users = RegKey::predef(HKEY_USERS);
    for sid in util::sub_keys(&users).into_iter().filter(|s| s.starts_with("S-1-5-21-") && !s.ends_with("_Classes")) {
        if let Ok(k) = users.open_subkey_with_flags(&sid, KEY_READ) {
            let r = read(&k);
            if util::is_admin() {
                r?;
            }
        }
    }
    Some(out)
}

/// The Store packages of every account, by full name, and this account's own list.
fn packages() -> Option<Vec<String>> {
    let store = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore", KEY_READ).ok()?;
    let mut out = vec![];
    for sid in names(&store)?.into_iter().filter(|s| s.starts_with("S-1-5-") || s == "Applications") {
        out.extend(names(&open(&store, &sid)??)?);
    }
    if let Some(own) = open(&RegKey::predef(HKEY_CURRENT_USER), r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")? {
        out.extend(names(&own)?);
    }
    // every Windows has some
    (!out.is_empty()).then_some(out)
}

fn services() -> Option<Vec<Svc>> {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(SERVICES, KEY_READ).ok()?;
    let mut out: Vec<Svc> = vec![];
    for name in names(&root)? {
        // a few of Windows' own can't be opened with normal rights; one of ASUS's must be
        let k = match root.open_subkey_with_flags(&name, KEY_READ) {
            Ok(k) => k,
            Err(_) if known(&name).is_none() && !IN_USE.iter().any(|n| n.eq_ignore_ascii_case(&name)) => continue,
            Err(_) => return None,
        };
        // a service marked for deletion is gone after the next restart
        let (Ok(start), false) = (k.get_value::<u32, _>("Start"), k.get_value::<u32, _>("DeleteFlag").is_ok_and(|d| d == 1)) else { continue };
        let ours = known(&name).is_some();
        out.push(Svc {
            file: leftovers::service_file(&text(&k, "ImagePath")).unwrap_or_default(),
            start,
            running: if ours { crate::startup::service_runs(&name) } else { Some(false) },
            needs: k.get_value::<Vec<String>, _>("DependOnService").unwrap_or_default(),
            signed: Signed::Unread,
            name,
        });
    }
    let ours: Vec<usize> = (0..out.len()).filter(|i| known(&out[*i].name).is_some()).collect();
    let files: Vec<(PathBuf, &str)> = ours.iter().map(|i| (PathBuf::from(&out[*i].file), known(&out[*i].name).map_or("", |k| k.maker))).collect();
    for (i, s) in ours.into_iter().zip(signed(&files)) {
        out[i].signed = s;
    }
    Some(out)
}

/// How each file is signed, given its `Known.maker`.
fn signed(files: &[(PathBuf, &str)]) -> Vec<Signed> {
    let there: Vec<PathBuf> = files.iter().map(|f| &f.0).filter(|f| f.is_file()).cloned().collect();
    let found = verify::authenticode_many(&there);
    files
        .iter()
        .map(|(f, maker)| match there.iter().position(|t| t == f) {
            None if f.as_os_str().is_empty() => Signed::Other,
            None if no_file(f) => Signed::Gone,
            None => Signed::Unread,
            Some(i) => match found.get(i) {
                Some(s) if s.state == SigState::Valid && maker.is_empty() && s.signer.eq_ignore_ascii_case(crate::armoury::ASUS_SIGNER) => Signed::Own,
                Some(s) if s.state == SigState::Valid && !maker.is_empty() && s.signer.eq_ignore_ascii_case(DRIVER_SIGNER) && made_by(f, maker) => Signed::Own,
                Some(s) if s.state != SigState::Unknown => Signed::Other,
                _ => Signed::Unread,
            },
        })
        .collect()
}

fn made_by(file: &Path, maker: &str) -> bool {
    util::version_string(&file.to_string_lossy(), "CompanyName").to_lowercase().starts_with(&maker.to_lowercase())
}

/// The lighting parts, which register below their device class (`CLSID\{class}\Instance\{AURA_HAL}\Instance\{part}`).
fn lighting() -> Option<Vec<Light>> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut out: Vec<Light> = vec![];
    for view in [r"SOFTWARE\Classes\CLSID", r"SOFTWARE\Classes\WOW6432Node\CLSID"] {
        let Some(classes) = open(&hklm, view)? else { continue };
        for class in names(&classes)? {
            let Ok(parts) = classes.open_subkey_with_flags(format!(r"{class}\Instance\{}\Instance", crate::armoury::AURA_HAL), KEY_READ) else { continue };
            for id in names(&parts)? {
                let name = parts.open_subkey_with_flags(&id, KEY_READ).map(|k| text(&k, "Name")).ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.clone());
                let dll = open(&classes, &format!(r"{id}\InprocServer32"))?.and_then(|k| leftovers::service_file(&text(&k, "")));
                // anything but a DLL for certain counts as a program
                let program = open(&classes, &format!(r"{id}\LocalServer32"))?.is_some() || dll.is_none();
                match out.iter_mut().find(|x| x.id.eq_ignore_ascii_case(&id)) {
                    Some(x) => {
                        x.program |= program;
                        x.files.extend(dll);
                    }
                    None => out.push(Light { id, name, program, files: dll.into_iter().collect() }),
                }
            }
        }
    }
    Some(out)
}

/// The real spelling of ASUS's folder below Program Files (x86), Program Files, ProgramData.
fn asus_paths() -> [PathBuf; 3] {
    ["ProgramFiles(x86)", "ProgramFiles", "ProgramData"].map(|v| Path::new(&util::env(v)).join("ASUS"))
}

fn folders() -> Option<Vec<Folder>> {
    let mut out = vec![];
    for root in &asus_paths()[..2] {
        let list = match fs::read_dir(root) {
            Ok(l) => l,
            Err(e) if missing(&e) => continue,
            Err(_) => return None,
        };
        if util::is_link(root) {
            out.push(Folder { name: "ASUS".into(), path: root.to_string_lossy().to_string(), programs: false, link: true });
        }
        for e in list {
            let e = e.ok()?;
            let path = e.path();
            if path.is_dir() || util::is_link(&path) {
                let (programs, link) = if util::is_link(&path) { (false, true) } else { holds(&path)? };
                out.push(Folder { name: e.file_name().to_string_lossy().to_string(), path: path.to_string_lossy().to_string(), programs, link });
            }
        }
    }
    Some(out)
}

/// Whether an .exe and whether a link is anywhere below it; links aren't followed.
fn holds(dir: &Path) -> Option<(bool, bool)> {
    let (mut programs, mut link) = (false, false);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).ok()? {
            let p = e.ok()?.path();
            if util::is_link(&p) {
                link = true;
            } else if p.is_dir() {
                stack.push(p);
            } else {
                programs |= p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe"));
            }
        }
    }
    Some((programs, link))
}

/// Files of other programs for the lighting parts' drivers, and running programs with such a DLL loaded.
/// Looked for only where parts or drivers are left, because it goes through every program's folder: 1.6 s for
/// 319,000 entries on the 7950X3D. A folder below that Windows keeps shut is skipped, its running programs
/// are seen all the same.
fn shared(f: &Facts) -> Option<Vec<String>> {
    let own: Vec<String> = f.lighting.iter().flatten().flat_map(|l| &l.files).filter_map(|p| part_folder(p)).collect();
    let mine = |p: &str| own.iter().any(|d| below(p, d));
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"].iter().map(|v| PathBuf::from(util::env(v))).collect();
    roots.push(Path::new(&util::env("LOCALAPPDATA")).join("Programs"));
    let others = elsewhere(f.entries.as_deref().unwrap_or_default(), &roots);
    let look = |r: &PathBuf, depth: usize| if no_folder(r) { Some(vec![]) } else { driver_files(r, depth) };
    let out = std::thread::scope(|s| {
        let mut found: Vec<_> = roots.iter().map(|r| s.spawn(move || look(r, usize::MAX))).collect();
        found.push(s.spawn(|| Some(others.iter().map(|r| look(r, ELSEWHERE_DEPTH)).collect::<Option<Vec<_>>>()?.concat())));
        let running = s.spawn(|| crate::procs::loading(|p| driver_file(p.rsplit('\\').next().unwrap_or(p)) && !mine(p)));
        let mut out: Vec<String> = vec![];
        for l in found {
            out.extend(l.join().ok()??.into_iter().filter(|p| !mine(p)));
        }
        out.extend(running.join().ok()?);
        Some(out)
    });
    if let Some(l) = out.as_ref().filter(|l| !l.is_empty()) {
        log(&format!("lighting parts' drivers are used by others too: {}", l.join(", ")));
    }
    out
}

fn no_folder(p: &Path) -> bool {
    fs::symlink_metadata(p).is_err_and(|e| missing(&e))
}

/// A lighting part's own folder: "c:\program files\ene" for "…\ene\aac_ene_dram_rgb_aio\x64\x.dll".
fn part_folder(dll: &str) -> Option<String> {
    ["ProgramFiles(x86)", "ProgramFiles"].iter().find_map(|v| {
        let base = util::env(v).trim_end_matches('\\').to_lowercase();
        let rest = dll.strip_prefix(&format!(r"{base}\"))?;
        let (dir, _) = rest.split_once('\\')?;
        Some(format!(r"{base}\{dir}"))
    })
}

/// How many levels of a program's own folder outside the usual places are looked at.
const ELSEWHERE_DEPTH: usize = 4;

/// Folders of installed programs outside `roots`, lower case: "d:\viper rgb" as its uninstall entry names it,
/// or where its uninstaller lies. Not whole drives, not the network, and not Steam's games, which bring no
/// lighting driver and would take minutes on a hard disk.
fn elsewhere(entries: &[Entry], roots: &[PathBuf]) -> Vec<PathBuf> {
    let usual: Vec<String> = roots.iter().map(|r| r.to_string_lossy().to_lowercase()).chain([util::windir().to_lowercase()]).collect();
    let mut out: Vec<String> = vec![];
    for low in entries.iter().map(|e| e.paths.to_lowercase()).filter(|p| !p.contains("steam://")) {
        let (dir, cmd) = low.split_once('|').unwrap_or((&low, ""));
        let exe = crate::startup::program_file(cmd).and_then(|f| f.rsplit_once('\\').map(|(d, _)| d.to_string()));
        for d in [Some(dir.to_string()), exe].into_iter().flatten() {
            // again in lower case: Windows' variables in a command are filled in as Windows writes them
            let d = d.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase();
            // "d:" alone isn't absolute
            if Path::new(&d).is_absolute() && !d.starts_with(r"\\") && !usual.iter().chain(&out).any(|u| d == *u || below(&d, u)) {
                out.retain(|o| !below(o, &d));
                out.push(d);
            }
        }
    }
    out.into_iter().map(PathBuf::from).collect()
}

/// Every `driver_file` in a folder and up to `depth` levels below it, lower case; links aren't followed.
/// None = the folder can't be listed.
fn driver_files(root: &Path, depth: usize) -> Option<Vec<String>> {
    let mut out = vec![];
    let mut stack = vec![(fs::read_dir(root).ok()?, 0)];
    while let Some((l, at)) = stack.pop() {
        for e in l.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() && at < depth => stack.extend(fs::read_dir(e.path()).ok().map(|r| (r, at + 1))),
                Ok(t) if t.is_file() && driver_file(&e.file_name().to_string_lossy().to_lowercase()) => out.push(e.path().to_string_lossy().to_lowercase()),
                _ => {}
            }
        }
    }
    Some(out)
}

fn facts() -> Facts {
    let mut f = Facts { laptop: crate::hw::is_laptop(), makers: makers(), switched: load().start.into_keys().collect(), ..Default::default() };
    if f.laptop || f.makers.as_ref().is_some_and(|m| m.iter().any(|x| starts_asus(x))) {
        return f;
    }
    let dirs = asus_dirs();
    // each of them waits for Windows on its own: side by side
    std::thread::scope(|s| {
        // which programs have a lighting part's DLL loaded: its path has to be known first
        let lights = s.spawn(|| {
            let l = lighting();
            let dlls: Vec<&String> = l.iter().flatten().flat_map(|x| &x.files).collect();
            let mut using = crate::procs::loading(|p| dirs.iter().any(|d| below(p, d)) || p.ends_with(r"\asio3.dll") || dlls.iter().any(|d| *d == p));
            let running = crate::procs::exe_names();
            using.iter_mut().for_each(|u| *u = u.to_lowercase());
            using.extend(running.iter().filter(|n| asus_process(n) && !using.contains(n)).cloned().collect::<Vec<_>>());
            (l, (!running.is_empty()).then_some(using))
        });
        let packs = s.spawn(packages);
        f.services = services();
        f.entries = entries();
        f.folders = folders();
        f.packages = packs.join().unwrap_or_default();
        (f.lighting, f.using) = lights.join().unwrap_or_default();
    });
    let parts = f.lighting.iter().flatten().any(|l| !l.program);
    let drivers = f.services.iter().flatten().any(|s| known(&s.name).is_some_and(|k| !k.maker.is_empty()));
    f.shared = Some(vec![]);
    // nothing is offered beside other software of ASUS's, whoever uses the drivers
    if (parts || drivers && !f.switched.is_empty()) && judge(&f).is_some_and(|o| o.phase != "others") {
        f.shared = shared(&f);
    }
    f
}

/// What is there, and in the phase "ready" what can be removed.
pub(crate) struct Look {
    pub state: Orphans,
    pub items: Vec<Leftover>,
}

/// None on a PC with nothing of it (or a laptop, or an ASUS board).
pub(crate) fn look() -> Option<Look> {
    let f = facts();
    let mut state = judge(&f)?;
    let kept = load();
    state.hidden = kept.hidden;
    state.undo = kept.start.keys().filter(|n| state.services.iter().any(|s| s.name == **n && s.state == "disabled")).count();
    let items = if state.phase == "ready" { items(&f, &state) } else { vec![] };
    // folders and settings alone are no reason for a card
    (!state.services.is_empty() || items.iter().any(|i| i.default_on)).then_some(Look { state, items })
}

fn items(f: &Facts, state: &Orphans) -> Vec<Leftover> {
    let mut out: Vec<Leftover> = state.services.iter().map(|s| leftovers::item("service", &s.name, &s.file, true)).collect();
    out.extend(leftovers::tasks_in(&asus_paths()[..2]));
    for d in f.folders.iter().flatten() {
        // what isn't the folder of one of these services may hold settings the user made (GPU Tweak's fan curves)
        out.push(leftovers::folder_item(Path::new(&d.path), own_folder(&d.name)));
    }
    let data = &asus_paths()[2];
    if data.is_dir() && !util::is_link(data) {
        out.push(leftovers::folder_item(data, false));
    }
    let drivers = light_driver(f, "MSIO") || light_driver(f, "CTIIO");
    let files: Vec<(PathBuf, &str)> = FILES.iter().filter(|(_, m)| m.is_empty() || drivers).map(|(x, m)| (Path::new(&util::windir()).join(x), *m)).filter(|(p, _)| p.is_file()).collect();
    for ((p, _), s) in files.iter().zip(signed(&files)) {
        let path = p.to_string_lossy().to_string();
        // not one that a service this module doesn't list runs
        let used = f.services.iter().flatten().any(|s| s.file == path.to_lowercase() && !state.services.iter().any(|o| o.name == s.name));
        if s == Signed::Own && !used {
            out.push(Leftover { size: fs::metadata(p).map_or(0, |m| m.len()), ..leftovers::item("file", &path, "", true) });
        }
    }
    if !state.lights_stay {
        // one whose setup is no longer in Windows' cache can't be uninstalled: it is only named
        let parts = f.lighting.iter().flatten().filter(|l| !l.program && crate::armoury::hal_bundle(&l.id).is_some());
        out.extend(parts.map(|l| leftovers::item("light", &l.id, &l.name, true)));
    }
    out
}

/// Uninstall a lighting part with its own setup, which has to be validly signed and out of other programs'
/// reach (`armoury::run_setup`). (Windows has to restart, how it went.) Only `leftovers::clean` calls it, for
/// one that `items` listed right before.
pub(crate) fn remove_light(id: &str) -> (bool, Result<(), String>) {
    let Some((bundle, name, version)) = crate::armoury::hal_bundle(id) else {
        return (false, Err(tr!("它的安装程序不在 Windows 的安装缓存里，没法卸载")));
    };
    log(&format!("lighting part {name} {version}: uninstalling {bundle}"));
    match crate::armoury::run_setup(&bundle, "/uninstall") {
        Err(e) => (false, Err(e)),
        Ok(false) if crate::armoury::hal_bundle(id).is_some() => (false, Err(tr!("它的卸载程序说卸好了，但它还在"))),
        Ok(reboot) => (reboot, Ok(())),
    }
}

/// A service that is still there runs this file, or one in this folder: it was left ticked off, or
/// couldn't be deleted.
pub(crate) fn serves(path: &str) -> bool {
    let p = path.trim_end_matches('\\').to_lowercase();
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    KNOWN.iter().any(|k| {
        let Ok(key) = root.open_subkey_with_flags(format!(r"{SERVICES}\{}", k.name), KEY_READ) else { return false };
        let file = leftovers::service_file(&text(&key, "ImagePath")).unwrap_or_default();
        !key.get_value::<u32, _>("DeleteFlag").is_ok_and(|d| d == 1) && (file == p || below(&file, &p))
    })
}

/// ASUS's program folders once nothing is in them any more.
pub(crate) fn drop_empty_folders() {
    for d in &asus_paths()[..2] {
        // refuses a folder with anything in it
        if !util::is_link(d) && fs::remove_dir(d).is_ok() {
            log(&tr!("卸载残留：删掉了空文件夹 {dir}", dir = d.display()));
        }
    }
}

// ------------------------------------------------------------------ switching off and on again

/// What RigWise did to them, in `util::private_dir()`: the elevated app only trusts its admin-only copy.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Kept {
    /// service → the start type it had before 停用
    #[serde(default)]
    start: BTreeMap<String, u32>,
    #[serde(default)]
    hidden: bool,
    /// items removed so far, and when last ("2026-12-25 14:05")
    #[serde(default)]
    cleaned: usize,
    #[serde(default)]
    when: String,
}

fn file() -> Option<PathBuf> {
    util::private_dir().map(|d| d.join("asus-orphans.json"))
}

fn load() -> Kept {
    file().and_then(|f| fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Every change goes through here: 不用了 can be clicked while something else is being written down.
fn change(f: impl FnOnce(&mut Kept)) -> Result<(), String> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = load();
    let mut k = before.clone();
    f(&mut k);
    if k == before { Ok(()) } else { save(&k) }
}

fn save(k: &Kept) -> Result<(), String> {
    let f = file().ok_or_else(|| tr!("内部错误"))?;
    util::write_atomic(&f, serde_json::to_string_pretty(k).unwrap_or_default()).map_err(|e| e.to_string())
}

/// 不用了, or shown again from the Armoury Crate card.
pub(crate) fn hide(hidden: bool) {
    let _ = change(|k| k.hidden = hidden);
}

pub(crate) fn note_cleaned(n: usize) {
    let _ = change(|k| {
        k.cleaned += n;
        k.when = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        // a deleted service needs no start type to go back to
        k.start.retain(|n, _| RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(format!(r"{SERVICES}\{n}"), KEY_READ).is_ok());
    });
}

/// How many items the card removed within the last day: it says so even when nothing is left to list.
pub(crate) fn cleaned_lately() -> usize {
    let k = load();
    let day_ago = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d %H:%M").to_string();
    if k.when >= day_ago { k.cleaned } else { 0 }
}

fn set_start(name: &str, start: u32) -> Result<(), String> {
    use windows::Win32::System::Services::*;
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| e.message())?;
        let r = OpenServiceW(scm, &HSTRING::from(name), SERVICE_CHANGE_CONFIG).and_then(|h| {
            let keep = PCWSTR::null();
            let r = ChangeServiceConfigW(h, ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE), SERVICE_START_TYPE(start), SERVICE_ERROR(SERVICE_NO_CHANGE), keep, keep, None, keep, keep, keep, keep);
            let _ = CloseServiceHandle(h);
            r
        });
        let _ = CloseServiceHandle(scm);
        r.map_err(|e| e.message())
    }
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Switched {
    pub done: usize,
    pub failed: usize,
    pub messages: Vec<String>,
}

/// 停用: none of them starts with Windows any more. Looked for again first; nothing is stopped.
/// `restore_point` answers false to stop before anything changes (None).
pub fn disable(confirmed: bool, restore_point: &mut dyn FnMut() -> bool) -> Result<Option<Switched>, String> {
    if !confirmed {
        return Err(tr!("内部错误"));
    }
    if !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    let state = look().map(|l| l.state).filter(|s| s.phase == "disable").ok_or_else(|| tr!("扫描之后情况变了，没有改动，请重新扫描"))?;
    if !restore_point() {
        return Ok(None);
    }
    let mut res = Switched::default();
    for s in state.services.iter().filter(|s| s.state != "disabled") {
        // the start type to go back to is written down first: when that fails, nothing changes
        let r = change(|k| {
            k.start.insert(s.name.clone(), s.start);
        })
        .map_err(|e| tr!("没法记下这个服务原来的启动方式（{e}），没有改动", e)).and_then(|_| set_start(&s.name, DISABLED));
        match r {
            Ok(()) => {
                res.done += 1;
                log(&tr!("华硕残留：停用了服务 {name}（原来的启动类型 {start}）", name = s.name.clone(), start = s.start));
            }
            Err(e) => {
                let _ = change(|k| {
                    k.start.remove(&s.name);
                });
                res.failed += 1;
                log(&tr!("华硕残留：没能停用服务 {name}：{e}", name = s.name.clone(), e = e.clone()));
                res.messages.push(tr!("{what}：{msg}", what = s.name.clone(), msg = e));
            }
        }
    }
    Ok(Some(res))
}

/// 恢复启用: the services RigWise switched off start again as they did before, from the next start of
/// Windows on. One that somebody has changed since then stays as it is.
pub fn enable() -> Result<Switched, String> {
    if !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    let mut res = Switched::default();
    for (name, start) in load().start {
        let now = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(format!(r"{SERVICES}\{name}"), KEY_READ).and_then(|k| k.get_value::<u32, _>("Start")).ok();
        let r = if known(&name).is_none() || start >= DISABLED || now != Some(DISABLED) { None } else { Some(set_start(&name, start)) };
        match r {
            Some(Err(e)) => {
                res.failed += 1;
                log(&tr!("华硕残留：没能恢复服务 {name}：{e}", name = name.clone(), e = e.clone()));
                res.messages.push(tr!("{what}：{msg}", what = name, msg = e));
                continue;
            }
            Some(Ok(())) => {
                res.done += 1;
                log(&tr!("华硕残留：恢复了服务 {name}（启动类型 {start}）", name = name.clone(), start));
            }
            None => {}
        }
        let _ = change(|k| {
            k.start.remove(&name);
        });
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svc(name: &str, file: &str, start: u32, running: bool) -> Svc {
        let file = file.replace("PF86", &util::env("ProgramFiles(x86)")).replace("WIN", &util::windir()).to_lowercase();
        Svc { name: name.into(), file, start, running: Some(running), needs: vec![], signed: Signed::Own }
    }

    fn entry(name: &str, publisher: &str, paths: &str) -> Entry {
        Entry { name: name.into(), publisher: publisher.into(), paths: paths.into() }
    }

    fn folder(name: &str, programs: bool) -> Folder {
        Folder { name: name.into(), path: format!(r"C:\Program Files (x86)\ASUS\{name}"), programs, link: false }
    }

    fn light(name: &str, program: bool) -> Light {
        Light { id: format!("{{{name}}}"), name: name.into(), program, files: vec![] }
    }

    /// The 7950X3D with its BIOSTAR board as it was found (2026-12-25).
    fn found() -> Facts {
        Facts {
            laptop: false,
            makers: Some(vec!["BIOSTAR Group".into(), "BIOSTAR Group".into()]),
            entries: Some(vec![entry("ROGFontInstaller", "ASUS", "|MsiExec.exe /I{605108C1-153E-43D8-8A67-7CE326B00ECA}"), entry("HWiNFO64", "Martin Malik, REALiX s.r.o.", r"C:\Program Files\HWiNFO64\")]),
            packages: Some(vec!["Microsoft.WindowsStore_22510.1401.5.0_x64__8wekyb3d8bbwe".into()]),
            services: Some(vec![
                svc("AsusCertService", r"PF86\ASUS\AsusCertService\1.2.40\AsusCertService.exe", 2, true),
                svc("asComSvc", r"PF86\ASUS\AXSP\4.03.12\atkexComSvc.exe", 2, false),
                svc("AsusUpdateCheck", r"WIN\System32\AsusUpdateCheck.exe", 2, false),
                svc("Asusgio3", r"WIN\system32\drivers\AsIO3.sys", 1, true),
                svc("RpcSs", r"WIN\system32\svchost.exe", 2, true),
            ]),
            lighting: Some(vec![light("ENE_DRAM_RGB_AIO", false), light("ENE_EHD_M2_HAL", false), light("Verbatim_SureFireGaming_Product", false)]),
            folders: Some(vec![folder("AsusCertService", true), folder("AsusFanControlService", true), folder("AXSP", true), folder("GPUTweakIII", false)]),
            using: Some(vec!["asuscertservice".into()]),
            shared: Some(vec![]),
            switched: vec![],
        }
    }

    /// The same PC on 2026-12-27, with ASUS's services gone.
    fn parts_left() -> Facts {
        let mut f = found();
        f.services = Some(vec![
            svc("MSIO", r"WIN\system32\drivers\MsIo64.sys", 1, true),
            svc("CTIIO", r"WIN\system32\drivers\CtiIo64.sys", 1, true),
            svc("RpcSs", r"WIN\system32\svchost.exe", 2, true),
        ]);
        (f.folders, f.using) = (Some(vec![]), Some(vec![]));
        f
    }

    fn phase(f: &Facts) -> Option<&'static str> {
        judge(f).map(|o| o.phase)
    }

    fn change(f: &mut Facts, name: &str, to: impl Fn(&mut Svc)) {
        f.services.as_mut().unwrap().iter_mut().filter(|s| s.name == name).for_each(to);
    }

    #[test]
    fn the_steps_on_the_pc_it_was_found_on() {
        let mut f = found();
        let o = judge(&f).unwrap();
        assert_eq!((o.phase, o.services.len(), o.others.len(), o.unread.len()), ("disable", 4, 0, 0));
        assert_eq!(o.services.iter().map(|s| (s.state, s.running)).collect::<Vec<_>>(), [("on", true), ("on", false), ("on", false), ("on", true)]);
        // switched off, the driver is loaded until the restart
        f.services.as_mut().unwrap().iter_mut().filter(|s| s.name != "RpcSs").for_each(|s| (s.start, s.running) = (4, Some(s.name == "Asusgio3")));
        assert_eq!(phase(&f), Some("restart"));
        change(&mut f, "Asusgio3", |s| s.running = None);
        assert_eq!((phase(&f), judge(&f).unwrap().unread.len()), (Some("unread"), 1));
        change(&mut f, "Asusgio3", |s| s.running = Some(false));
        assert_eq!(phase(&f), Some("ready"));
        // somebody switched one on again
        change(&mut f, "asComSvc", |s| s.start = 3);
        assert_eq!(phase(&f), Some("disable"));
    }

    #[test]
    fn nothing_while_something_else_of_asus_is_there() {
        let blocked = |change: &dyn Fn(&mut Facts), by: &str| {
            let mut f = found();
            change(&mut f);
            let o = judge(&f).unwrap();
            assert_eq!(o.phase, "others", "{by}");
            assert_eq!(o.others, [by]);
        };
        let add = |e: Entry| move |f: &mut Facts| f.entries.as_mut().unwrap().push(e.clone());
        blocked(&add(entry("GPU TweakIII", "ASUSTek COMPUTER INC.", r"C:\Program Files (x86)\ASUS\GPUTweakIII\")), "GPU TweakIII");
        blocked(&add(entry("AI Suite 3", "ASUSTeK Computer Inc.", "")), "AI Suite 3");
        blocked(&add(entry("Some Tool", "Somebody", r#"|"C:\Program Files (x86)\ASUS\Tool\unins000.exe""#)), "Some Tool");
        blocked(&|f| f.packages.as_mut().unwrap().push("B9ECED6F.ArmouryCrate_6.7.6.0_x64__qmba6cd70vzyy".into()), "ArmouryCrate");
        blocked(&|f| f.packages.as_mut().unwrap().push("B9ECED6F.ASUSPCAssistant_4.0.0.0_x64__qmba6cd70vzyy".into()), "ASUSPCAssistant");
        blocked(&|f| f.services.as_mut().unwrap().push(svc("LightingService", r"PF86\LightingService\LightingService.exe", 2, true)), "LightingService");
        blocked(&|f| f.services.as_mut().unwrap().push(svc("NewAsusThing", r"PF86\ASUS\New\New.exe", 3, false)), "NewAsusThing");
        blocked(&|f| f.services.as_mut().unwrap().push(Svc { needs: vec!["ascomsvc".into()], ..svc("Dependent", r"WIN\x.exe", 3, false) }), "Dependent");
        blocked(&|f| f.folders.as_mut().unwrap().push(folder("DriverHub", true)), r"C:\Program Files (x86)\ASUS\DriverHub");
        blocked(&|f| f.folders.as_mut().unwrap()[2].link = true, r"C:\Program Files (x86)\ASUS\AXSP");
        blocked(&|f| f.using.as_mut().unwrap().push("sometool".into()), "sometool.exe");
        // Armoury Crate's framework loads the lighting parts' DLLs as well: running, or only its file there
        blocked(&|f| f.using.as_mut().unwrap().push("asus_framework".into()), "asus_framework.exe");
        blocked(&|f| f.folders.as_mut().unwrap().push(folder("ArmouryDevice", true)), r"C:\Program Files (x86)\ASUS\ArmouryDevice");
        for (name, asus) in [("asus_framework", true), ("armourycrate.service", true), ("lightingservice", true), ("rogliveservice", true), ("razer synapse 3", false), ("atieclxx", false)] {
            assert_eq!(asus_process(name), asus, "{name}");
        }
        assert!(own_process("asuscertservice") && own_process("atkexcomsvc") && !own_process("asus_framework"));
        blocked(&|f| f.lighting.as_mut().unwrap().push(light("Aac3572MbHal", true)), "Aac3572MbHal");
        let mut f = found();
        f.entries.as_mut().unwrap().push(entry("Pegasus Mail", "Somebody", r"C:\PMAIL"));
        assert_eq!(phase(&f), Some("disable"), "a name that only holds the letters");
        assert!(asus_entry(&entry("MyASUS", "", "")) && asus_entry(&entry("My ASUS Tool", "", "")) && asus_entry(&entry("GPU TweakIII", "", "")));
        // DLLs no program has loaded are named, no more
        assert_eq!(judge(&found()).unwrap().lights.len(), 3);
    }

    #[test]
    fn the_lighting_parts_drivers() {
        let names = |f: &Facts| judge(f).unwrap().services.into_iter().map(|s| s.name).collect::<Vec<_>>();
        let mut f = parts_left();
        assert_eq!((phase(&f), names(&f)), (Some("disable"), vec!["MSIO".to_string(), "CTIIO".into()]));
        f.services.as_mut().unwrap().iter_mut().filter(|s| s.name != "RpcSs").for_each(|s| s.start = 4);
        assert_eq!(phase(&f), Some("restart"));
        f.services.as_mut().unwrap().iter_mut().for_each(|s| s.running = Some(false));
        assert_eq!((phase(&f), judge(&f).unwrap().lights.len(), judge(&f).unwrap().lights_stay), (Some("ready"), 3, false));
        // the parts are gone, a driver RigWise switched off is still there: it can still go or come back
        f.lighting = Some(vec![]);
        assert!(names(&f).is_empty());
        f.switched = vec!["MSIO".into()];
        assert_eq!(names(&f), ["MSIO"]);
        // another program brings one: neither drivers nor parts go, and ASUS's own services still may
        let mut f = found();
        f.services.as_mut().unwrap().extend(parts_left().services.unwrap());
        assert_eq!(names(&f).len(), 6);
        f.shared = Some(vec![r"c:\program files\viper rgb\msio64.dll".into()]);
        let o = judge(&f).unwrap();
        assert_eq!((o.phase, o.services.len(), o.lights_stay, o.others.len()), ("disable", 4, true, 0));
        // another maker's file, another place: not ours, and no reason to stop
        for wrong in [(|s| s.signed = Signed::Other) as fn(&mut Svc), |s| s.file = r"c:\tools\msio64.sys".into()] {
            let mut f = parts_left();
            change(&mut f, "MSIO", wrong);
            assert_eq!((phase(&f), names(&f)), (Some("disable"), vec!["CTIIO".to_string()]));
        }
        let mut f = parts_left();
        change(&mut f, "MSIO", |s| s.signed = Signed::Unread);
        assert_eq!(phase(&f), Some("unread"));
        // without a lighting part they are somebody else's
        let mut f = parts_left();
        f.lighting = Some(vec![]);
        assert!(names(&f).is_empty());
    }

    #[test]
    fn a_drivers_companion_files() {
        for n in ["msio64.dll", "msio32_ene.dll", "msio64.sys", "ctiio64.sys", "ctiio64.dll", "msio.dll"] {
            assert!(driver_file(n), "{n}");
        }
        for n in ["msiocscanner_x64.exe", "msiocscanner.dll", "msiobject.dll", "msio64.txt", "amsio64.dll", "msi.dll"] {
            assert!(!driver_file(n), "{n}");
        }
        let pf = util::env("ProgramFiles").to_lowercase();
        assert_eq!(part_folder(&format!(r"{pf}\ene\aac_ene_dram_rgb_aio\x64\aachal.dll")), Some(format!(r"{pf}\ene")));
        assert_eq!((part_folder(&format!(r"{pf}\x.dll")), part_folder(r"c:\windows\system32\x.dll")), (None, None));
        let base = std::env::temp_dir().join(format!("rigwise-driverfiles-{}", std::process::id()));
        fs::create_dir_all(base.join("a").join("b")).unwrap();
        fs::write(base.join("a").join("b").join("MsIo64.DLL"), "x").unwrap();
        fs::write(base.join("a").join("MSIOCScanner_x64.exe"), "x").unwrap();
        assert_eq!(driver_files(&base, usize::MAX).map(|l| l.len()), Some(1));
        assert_eq!((driver_files(&base, 2).map(|l| l.len()), driver_files(&base, 1).map(|l| l.len())), (Some(1), Some(0)));
        assert_eq!(driver_files(&base.join("none"), 1), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn programs_outside_the_usual_folders() {
        let roots = [PathBuf::from(r"C:\Program Files"), PathBuf::from(r"C:\ProgramData")];
        let e = |paths: &str| entry("X", "Y", paths);
        let found = elsewhere(
            &[
                e(r#""D:\Viper RGB\"|"D:\Viper RGB\unins000.exe" /SILENT"#),
                e(r"|D:\Tools\Light\uninstall.exe"),
                e(r"D:\Tools\|"),
                e(r"C:\Program Files\Some|C:\Program Files\Some\u.exe"),
                e(&format!(r"|{}\System32\msiexec.exe /X{{1}}", util::windir())),
                e(r"|%SystemRoot%\System32\msiexec.exe /X{1}"),
                e(r"D:/Viper RGB/|%SystemRoot%\System32\rundll32.exe x.dll,Uninstall"),
                e(r"D:\Steam\steamapps\common\Game|C:\Steam\steam.exe steam://uninstall/1"),
                e(r"E:\|MsiExec.exe /X{2}"),
                e(r"\\server\share\App|"),
                e("|"),
            ],
            &roots,
        );
        assert_eq!(found, [PathBuf::from(r"d:\viper rgb"), PathBuf::from(r"d:\tools")]);
    }

    /// Read-only, on any PC: which folders outside the usual ones are looked at, and how long that takes.
    #[test]
    #[ignore = "reads this PC"]
    fn live_elsewhere() {
        let t = std::time::Instant::now();
        let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"].iter().map(|v| PathBuf::from(util::env(v))).chain([Path::new(&util::env("LOCALAPPDATA")).join("Programs")]).collect();
        let l = elsewhere(&entries().unwrap(), &roots);
        let n: Vec<_> = l.iter().map(|r| (r, no_folder(r), driver_files(r, ELSEWHERE_DEPTH))).collect();
        println!("{} folders in {:?}: {n:#?}", l.len(), t.elapsed());
    }

    #[test]
    fn a_name_alone_is_not_enough() {
        // another program under a known name, or a file ASUS didn't sign
        let wrong: [fn(&mut Svc); 3] = [|s| s.signed = Signed::Other, |s| s.file = r"c:\tools\asuscertservice.exe".into(), |s| s.file = String::new()];
        for f in wrong {
            let mut x = found();
            change(&mut x, "AsusCertService", f);
            let o = judge(&x).unwrap();
            assert_eq!((o.phase, o.others.as_slice()), ("others", &["AsusCertService".to_string()][..]));
        }
        // a signature Windows couldn't tell is not a good one
        let mut x = found();
        change(&mut x, "AsusCertService", |s| s.signed = Signed::Unread);
        assert_eq!(phase(&x), Some("unread"));
        // the program is gone from its place: nothing can start it any more
        change(&mut x, "AsusCertService", |s| s.signed = Signed::Gone);
        let o = judge(&x).unwrap();
        assert_eq!((o.phase, o.services.iter().filter(|s| s.gone).count()), ("disable", 1));
        // but not one that was never in its place
        change(&mut x, "AsusCertService", |s| s.file = r"c:\asus\asuscertservice.exe".into());
        assert_eq!(phase(&x), Some("others"));
        let place = |name: &str, file: &str| in_place(known(name).unwrap(), &svc(name, file, 2, false).file);
        assert!(place("Asusgio3", r"WIN\System32\drivers\AsIO3.sys") && !place("Asusgio3", r"WIN\System32\AsIO3.sys") && !place("Asusgio3", r"WIN\System32\drivers\x\AsIO3.sys"));
        assert!(!place("asComSvc", r"PF86\ASUS\AXSP\a\b\atkexComSvc.exe") && !place("asComSvc", r"PF86\ASUS\AXSP\1.0\xatkexComSvc.exe"));
    }

    /// Only Windows' plain "no such file" counts, for a path whose system folder is there.
    #[test]
    fn a_file_that_cannot_be_reached_is_not_gone() {
        let win = util::windir();
        assert!(no_file(&Path::new(&win).join(r"System32\RigWiseNoSuchFile.exe")) && no_file(&Path::new(&win).join(r"System32\RigWiseNoSuchFolder\x.exe")));
        assert!(!no_file(&Path::new(&win).join(r"System32\ntdll.dll")) && !no_file(&Path::new(&win).join("System32")));
        for p in [r"C:\RigWiseNoSuchFile.exe", r"\\rigwise.invalid\share\x.exe", ""] {
            assert!(!no_file(Path::new(p)), "{p}");
        }
        // access denied, not ready, no such drive, bad network path
        for code in [5, 21, 15, 53, 67, 32] {
            assert!(!missing(&std::io::Error::from_raw_os_error(code)), "{code}");
        }
        assert!([2, 3].iter().all(|c| missing(&std::io::Error::from_raw_os_error(*c))));
        assert_eq!(signed(&[(Path::new(&win).join(r"System32\RigWiseNoSuchFile.exe"), ""), (Path::new(&win).join("System32"), ""), (PathBuf::new(), "")]), [Signed::Gone, Signed::Unread, Signed::Other]);
    }

    /// The ways a service entry can name its program, down to the real path.
    #[test]
    fn a_driver_path_is_resolved_first() {
        let at = |name: &str, raw: &str| leftovers::service_file(raw).is_some_and(|f| in_place(known(name).unwrap(), &f));
        let win = util::windir();
        for raw in [r"\SystemRoot\System32\drivers\AsIO3.sys", r"System32\drivers\AsIO3.sys", r"system32\DRIVERS\asio3.sys", &format!(r"\??\{win}\System32\drivers\AsIO3.sys"), &format!(r"{win}\System32\drivers\AsIO3.sys"), r"%SystemRoot%\System32\drivers\AsIO3.sys"] {
            assert!(at("Asusgio3", raw), "{raw}");
        }
        for raw in [r"\SystemRoot\SysWOW64\drivers\AsIO3.sys", r"SysWOW64\drivers\AsIO3.sys", r"\SystemRoot\System32\..\SysWOW64\drivers\AsIO3.sys", r"\??\C:\asus\System32\drivers\AsIO3.sys", r"C:\Tools\ASUS\drivers\AsIO3.sys", ""] {
            assert!(!at("Asusgio3", raw), "{raw}");
        }
        let pf = util::env("ProgramFiles(x86)");
        assert!(at("asComSvc", &format!(r#""{pf}\ASUS\AXSP\4.03.12\atkexComSvc.exe""#)) && at("asComSvc", &format!(r"{pf}\ASUS\AXSP\4.03.12\atkexComSvc.exe -x")));
        assert!(!at("asComSvc", &format!(r"{}\ASUS\AXSP\4.03.12\atkexComSvc.exe", util::env("ProgramFiles"))) && !at("AsusUpdateCheck", r"C:\Windows\SysWOW64\AsusUpdateCheck.exe"));
    }

    #[test]
    fn a_list_that_was_not_read_is_not_empty() {
        let misses: [fn(&mut Facts); 7] = [|f| f.shared = None, |f| f.using = None, |f| f.entries = None, |f| f.packages = None, |f| f.lighting = None, |f| f.folders = None, |f| f.makers = None];
        for (i, miss) in misses.iter().enumerate() {
            let mut f = found();
            miss(&mut f);
            let o = judge(&f).unwrap();
            assert_eq!((o.phase, o.unread.len()), ("unread", 1), "{i}");
        }
        let mut f = found();
        f.services = None;
        assert_eq!(judge(&f).map(|o| (o.phase, o.services.len())), Some(("unread", 0)));
    }

    #[test]
    fn never_on_a_laptop_or_an_asus_board() {
        let mut f = found();
        f.laptop = true;
        assert_eq!(phase(&f), None);
        for maker in ["ASUSTeK COMPUTER INC.", "ASUS"] {
            let mut f = found();
            f.makers = Some(vec![maker.into(), "System manufacturer".into()]);
            assert_eq!(phase(&f), None);
        }
    }

    #[test]
    fn links_are_seen_and_not_followed() {
        let base = std::env::temp_dir().join(format!("rigwise-orphans-{}", std::process::id()));
        let (dir, away) = (base.join("in"), base.join("away"));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::create_dir_all(&away).unwrap();
        fs::write(away.join("x.exe"), "x").unwrap();
        assert_eq!(holds(&dir), Some((false, false)));
        let j = dir.join("sub").join("j");
        assert!(util::run("cmd.exe", &["/c", "mklink", "/J", &j.to_string_lossy(), &away.to_string_lossy()], std::time::Duration::from_secs(20)).is_ok_and(|o| o.ok()));
        assert_eq!(holds(&dir), Some((false, true)));
        fs::write(dir.join("y.EXE"), "y").unwrap();
        assert_eq!(holds(&dir), Some((true, true)));
        assert_eq!(holds(&base.join("missing")), None);
        fs::remove_dir(&j).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    /// Elevated: makes a service of its own that never runs, switches it off and on again, and deletes it.
    #[test]
    #[ignore]
    fn live_start_type() {
        const NAME: &str = "RigWiseTestOrphan";
        let start = || RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"{SERVICES}\{NAME}")).and_then(|k| k.get_value::<u32, _>("Start")).ok();
        let sc = |args: &[&str]| util::run("sc.exe", args, std::time::Duration::from_secs(20)).is_ok_and(|o| o.ok());
        assert!(start().is_none() && sc(&["create", NAME, "binPath=", r"C:\Windows\System32\RigWiseNoSuchFile.exe", "start=", "demand"]));
        let r = (set_start(NAME, DISABLED), start(), set_start(NAME, 2), start(), set_start(NAME, 3), start());
        assert!(sc(&["delete", NAME]));
        assert_eq!(r, (Ok(()), Some(4), Ok(()), Some(2), Ok(()), Some(3)));
        assert_eq!(start(), None);
        assert!(set_start(NAME, DISABLED).is_err());
    }

    /// Read-only: `cargo test --lib live_orphans -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_orphans() {
        let t = std::time::Instant::now();
        let f = facts();
        let n = |x: Option<usize>| x.map(|n| n.to_string()).unwrap_or("UNREAD".into());
        println!("laptop {}, makers {:?}, lighting parts {:?}, using {:?}, shared {:?}, switched {:?}", f.laptop, f.makers, f.lighting, f.using, f.shared, f.switched);
        println!("read: {} entries, {} packages, {} services, {} folders", n(f.entries.as_ref().map(Vec::len)), n(f.packages.as_ref().map(Vec::len)), n(f.services.as_ref().map(Vec::len)), n(f.folders.as_ref().map(Vec::len)));
        println!("judged: {:#?}", judge(&f));
        println!("{} ms", t.elapsed().as_millis());
        match look() {
            None => println!("nothing listed"),
            Some(l) => {
                println!("phase {}, {} to switch on again, hidden {}", l.state.phase, l.state.undo, l.state.hidden);
                // what the phase "ready" will list
                let all = items(&f, &l.state);
                if let Ok(f) = std::env::var("RIGWISE_ORPHANS_JSON") {
                    fs::write(f, serde_json::json!({ "state": l.state, "items": all }).to_string()).unwrap();
                }
                for x in all {
                    println!("  [{}] {} {} -> {} {} {} files {}{}", if x.default_on { "x" } else { " " }, x.kind, x.path, x.target, util::fmt_size(x.size), x.files, x.why, if serves(&x.path) { ", its service is there" } else { "" });
                }
            }
        }
    }
}
