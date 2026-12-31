//! 机灵 on a USB stick (设置 → U 盘版): started from there it runs on other people's PCs without being installed.
//!
//! What it writes for itself, settings, logs and reports, goes back onto the stick, one folder for each PC, so
//! that nothing of it stays behind. Two things do stay on the PC: the copies that undo a change (`util::private_dir`),
//! because they belong to that PC and are only worth something there, and what Windows notes about every program
//! that ran. The window's own files (WebView2) lie in the PC's temp folder, which a stick would be too slow for,
//! and go when RigWise is closed.
//!
//! A stick has no permissions: any program on a PC it is plugged into can change what is on it. So the installed
//! RigWise can compare the copy on the stick with itself and write it anew, and says when a program lies beside it
//! that RigWise didn't put there.

use std::fs;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use windows::core::HSTRING;

use crate::settings::Settings;
use crate::util::{self, log};

/// Beside the exe: says to people what this folder is, and to RigWise that it runs from a stick.
const MARK: &str = "RigWise-USB.txt";
const FOLDER: &str = "RigWise";
const EXE: &str = "RigWise.exe";
const DATA: &str = "Data";
const REPORTS: &str = "Reports";
const LICENCE: &str = include_str!("../../../LICENSE");
const TEMP: &str = "RigWise-USB-";

struct Home {
    /// the exe's folder on the stick
    root: PathBuf,
    /// this PC's folder there
    data: PathBuf,
    /// the stick can't be written to: `data` lies on the PC and goes when RigWise is closed
    temp: bool,
}

static HOME: OnceLock<Option<Home>> = OnceLock::new();

fn drive_type(p: &Path) -> u32 {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    let root: String = p.to_string_lossy().trim_start_matches(r"\\?\").chars().take(2).chain(['\\']).collect();
    unsafe { GetDriveTypeW(&HSTRING::from(root)) }
}

/// Which folder is this PC's: its name, for whoever looks at the stick, and a few digits that tell it from another
/// one of the same name.
fn this_pc() -> String {
    // the recovery environment makes up another name at every start
    if crate::rescue::in_recovery() {
        return "Rescue".into();
    }
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let id: String = winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Cryptography", KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.get_value("MachineGuid"))
        .unwrap_or_default();
    let name = util::safe_name(&util::env("COMPUTERNAME"));
    format!("{}-{}", if name.is_empty() { "PC" } else { &name }, &hex::encode(Sha256::digest(id))[..6])
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".write-{}", std::process::id()));
    fs::create_dir_all(dir).is_ok() && fs::write(&probe, b"x").is_ok() && fs::remove_file(&probe).is_ok()
}

fn own_temp() -> PathBuf {
    std::env::temp_dir().join(format!("{TEMP}{}", std::process::id()))
}

fn look() -> Option<Home> {
    const REMOVABLE: u32 = 2;
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?.to_path_buf();
    if !root.join(MARK).is_file() && (drive_type(&exe) != REMOVABLE || crate::updater::installed_here(&root)) {
        return None;
    }
    let data = root.join(DATA).join(this_pc());
    let temp = !writable(&data);
    Some(Home { data: if temp { own_temp().join("data") } else { data }, root, temp })
}

fn home() -> Option<&'static Home> {
    HOME.get_or_init(look).as_ref()
}

/// Does this RigWise run from a stick?
pub fn on() -> bool {
    home().is_some()
}

/// The folder on the stick.
pub fn root() -> Option<PathBuf> {
    home().map(|h| h.root.clone())
}

/// Where this PC's settings and logs go, on a stick.
pub fn data_dir() -> Option<PathBuf> {
    home().map(|h| h.data.clone())
}

/// Where reports go: a folder for each PC. None when the stick can't be written to: the PC's desktop then, a report
/// in the temp folder would be gone with the window.
pub fn reports_dir() -> Option<PathBuf> {
    let d = home().filter(|h| !h.temp)?.root.join(REPORTS).join(this_pc());
    fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// The rescue mode's report, beside the others; without a stick, or on one that can't be written to, it lies beside
/// the program or in the temp folder.
pub fn rescue_report(name: &str, text: &str) -> std::io::Result<PathBuf> {
    let beside = std::env::current_exe()?.parent().map(|p| p.join(REPORTS)).unwrap_or_default();
    let mut last = std::io::Error::other(beside.display().to_string());
    for dir in [root().map(|r| r.join(REPORTS)).unwrap_or(beside), std::env::temp_dir()] {
        match fs::create_dir_all(&dir).and_then(|_| put(&dir, name, text)) {
            Ok(()) => return Ok(dir.join(name)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The window's own files.
pub fn webview_dir() -> Option<PathBuf> {
    on().then(|| own_temp().join("window"))
}

/// Settings for the next PC: how the owner of the stick likes RigWise, without what was hidden on this one.
fn shared(s: &Settings) -> Settings {
    Settings { ignored_apps: vec![], ignored_registry: vec![], ignored_tips: vec![], ..s.clone() }
}

/// On somebody else's PC nothing goes on by itself: no low-level reading, no window that hides, no download.
fn quiet(s: &Settings) -> Settings {
    let language = if s.language.is_empty() { "system".into() } else { s.language.clone() };
    Settings { ring0: false, close_to_tray: false, auto_update: false, shared_memory: false, language, ..shared(s) }
}

/// Once per start, before a setting is read: a PC seen for the first time gets the stick's settings.
pub fn start() {
    sweep();
    let Some(h) = home().filter(|h| !h.data.join("settings.json").exists()) else { return };
    let _ = fs::create_dir_all(&h.data);
    let kept = fs::read(h.root.join(DATA).join("settings.json")).ok().and_then(|t| serde_json::from_slice::<Settings>(&t).ok());
    let _ = crate::settings::save(&kept.unwrap_or_else(|| quiet(&Settings::default())));
}

/// The settings were changed on this PC: the next one gets them too.
pub fn share(s: &Settings) {
    if let Some(h) = home().filter(|h| !h.temp)
        && let Ok(text) = serde_json::to_string_pretty(&shared(s))
    {
        let _ = util::write_atomic(&h.root.join(DATA).join("settings.json"), text);
    }
}

/// Theme, zoom and the like, which the installed RigWise leaves in the window's own files. `new`: keep these.
pub fn looks(new: Option<serde_json::Map<String, serde_json::Value>>) -> serde_json::Map<String, serde_json::Value> {
    let Some(h) = home() else { return Default::default() };
    let file = h.root.join(DATA).join("window.json");
    match new {
        Some(m) => {
            if let (false, Ok(text)) = (h.temp, serde_json::to_string_pretty(&m)) {
                let _ = util::write_atomic(&file, text);
            }
            m
        }
        None => fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default(),
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Info {
    pub on: bool,
    pub folder: String,
    /// the stick can't be written to
    pub read_only: bool,
    /// programs beside this one that RigWise didn't put there
    pub strange: Vec<String>,
}

pub fn info() -> Info {
    home().map(|h| Info { on: true, folder: h.root.display().to_string(), read_only: h.temp, strange: strange(&h.root) }).unwrap_or_default()
}

/// Temp folders of a RigWise that was cut off, by a crash or because somebody pulled out the stick.
fn sweep() {
    let Ok(all) = fs::read_dir(std::env::temp_dir()) else { return };
    for e in all.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(id) = name.strip_prefix(TEMP).and_then(|n| n.parse::<u32>().ok()) else { continue };
        if id != std::process::id() && !crate::ring0::process_alive(id) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// This process hands over to another one: its own temp folder, if it has one, isn't needed any more.
pub fn hand_over() {
    if on() {
        let _ = fs::remove_dir_all(own_temp());
    }
}

/// What RigWise can do without in its admin-only folder: caches, downloads, what it has seen. Not here: the
/// backups, and the lists by which something it changed or uninstalled can be undone or finished.
const PASSING: [&str; 15] = [
    "downloads", "t", "winget", "catalog-cache.json", "intel-catalog.json", "winget-unmatched.json", "unchanged-updates.json", "install-trust.json",
    "release-dates.json", "asus-agesa.json", "agesa-seen.json", "disk-errors.json", "crash-files.json", "defender-scan.json", "logs",
];

fn empty(d: &Path) {
    for n in PASSING {
        let p = d.join(n);
        let _ = if p.is_dir() { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    }
    // stays when anything is left in it
    let _ = fs::remove_dir(d.join("backups"));
    let _ = fs::remove_dir(d);
}

/// After the window is gone: takes away what this run put on the PC. WebView2's processes need a moment to end.
pub fn clean_up() {
    if !on() {
        return;
    }
    // an installed RigWise uses the same folder
    if util::is_admin() && crate::updater::installed_dir().is_none() && let Some(d) = util::private_dir() {
        empty(&d);
    }
    for _ in 0..40 {
        if fs::remove_dir_all(own_temp()).is_ok() || !own_temp().exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The window can't open on a PC without WebView2 (some Windows 10, LTSC and Server): the check itself still
/// can, so its text goes onto the stick. True: there is no window to wait for.
pub fn without_window(report: impl FnOnce() -> Result<String, String>) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_OK, MB_YESNO, MessageBoxW};
    if tauri::webview_version().is_ok() {
        return false;
    }
    log("WebView2 is missing: the window can't open");
    let title = HSTRING::from(tr!("机灵 RigWise"));
    let missing = tr!("这台电脑没有微软的 WebView2 组件，机灵的窗口打不开。");
    let page = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
    if !on() {
        let text = format!("{missing}\n\n{}\n{page}", tr!("请从微软官网下载安装它，再打开机灵："));
        unsafe { MessageBoxW(None, &HSTRING::from(text), &title, MB_OK | MB_ICONINFORMATION) };
        return true;
    }
    let text = format!("{missing}\n\n{}", tr!("可以不装它，只检查硬件：把配置、硬盘健康和建议写成一份文字报告，存到 U 盘上。大约要一分钟。现在生成吗？"));
    if unsafe { MessageBoxW(None, &HSTRING::from(text), &title, MB_YESNO | MB_ICONINFORMATION) } == IDYES {
        let said = match report() {
            Ok(path) => tr!("报告存好了：{path}", path),
            Err(e) => e,
        };
        unsafe { MessageBoxW(None, &HSTRING::from(said), &title, MB_OK | MB_ICONINFORMATION) };
    }
    true
}

// ------------------------------------------------------------------ making one

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Stick {
    pub letter: String,
    pub label: String,
    pub fs: String,
    pub size: u64,
    pub free: u64,
    /// "none", "same", "older", "newer", "changed": the same version, but not the same file
    pub state: &'static str,
    /// of the RigWise that is on it
    pub version: String,
    /// programs beside it that RigWise didn't put there
    pub strange: Vec<String>,
    /// why it can't go there
    pub block: String,
}

const KNOWN: [&str; 2] = [EXE, "RigWise.exe.new"];

/// Programs in RigWise's folder on a stick that aren't RigWise's: Windows would load a library that lies beside a
/// program before its own.
fn strange(dir: &Path) -> Vec<String> {
    const RUNS: [&str; 13] = ["exe", "dll", "com", "scr", "cpl", "ocx", "sys", "bat", "cmd", "ps1", "vbs", "js", "lnk"];
    let Ok(all) = fs::read_dir(dir) else { return vec![] };
    let mut out: Vec<String> = all
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !KNOWN.iter().any(|k| k.eq_ignore_ascii_case(n)))
        .filter(|n| {
            let l = n.to_lowercase();
            l.rsplit_once('.').is_some_and(|x| RUNS.contains(&x.1) || x.1 == "local" || x.1 == "manifest" || x.1 == "config")
        })
        .collect();
    out.sort();
    out
}

fn state(own: &str, here: &str, version: &str, hash: impl FnOnce() -> Option<String>) -> &'static str {
    let parts = |v: &str| v.split('.').map(|x| x.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    match parts(version).cmp(&parts(here)) {
        std::cmp::Ordering::Less => "older",
        std::cmp::Ordering::Greater => "newer",
        std::cmp::Ordering::Equal if hash().is_some_and(|h| h == own) => "same",
        std::cmp::Ordering::Equal => "changed",
    }
}

fn own_hash() -> Option<&'static str> {
    static HASH: OnceLock<Option<String>> = OnceLock::new();
    HASH.get_or_init(|| crate::verify::sha256_file(&std::env::current_exe().ok()?).ok()).as_deref()
}

/// The sticks (and drives in a USB case) that RigWise could go onto. Reads only.
pub fn sticks() -> Vec<Stick> {
    let size = fs::metadata(std::env::current_exe().unwrap_or_default()).map(|m| m.len()).unwrap_or(0);
    crate::undelete::drives()
        .into_iter()
        .filter(|d| !d.letter.is_empty() && !d.system && (d.removable || crate::imaging::on_usb(&d.id)))
        .map(|d| {
            let dir = PathBuf::from(format!("{}\\", d.letter)).join(FOLDER);
            let exe = dir.join(EXE);
            let version = if exe.is_file() { util::version_string(&exe.to_string_lossy(), "ProductVersion") } else { String::new() };
            let state = if exe.is_file() { state(own_hash().unwrap_or_default(), env!("CARGO_PKG_VERSION"), &version, || crate::verify::sha256_file(&exe).ok()) } else { "none" };
            let block = if d.raw {
                tr!("Windows 读不出它的格式")
            } else if !d.block.is_empty() {
                d.block.clone()
            } else if state == "none" && d.free < size + (20 << 20) {
                tr!("剩余空间不够，要留出 {size}", size = util::fmt_size(size + (20 << 20)))
            } else {
                String::new()
            };
            Stick { strange: strange(&dir), letter: d.letter, label: d.label, fs: d.fs, size: d.size, free: d.free, state, version, block }
        })
        .collect()
}

/// A new file in RigWise's folder on the stick, and nowhere else: whoever uses the PC may write to a stick too, and
/// put a link in the place where this process, with its rights, is about to write.
fn new_file(dir: &Path, name: &str) -> std::io::Result<fs::File> {
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let p = dir.join(name);
    let _ = fs::remove_file(&p);
    let f = fs::OpenOptions::new().read(true).write(true).create_new(true).custom_flags(OPEN_REPARSE_POINT).open(&p)?;
    let bare = |s: &str| s.trim_start_matches(r"\\?\").to_lowercase();
    if bare(&util::final_path(&f).unwrap_or_default()) != bare(&p.to_string_lossy()) {
        drop(f);
        return Err(std::io::Error::other(p.display().to_string()));
    }
    Ok(f)
}

fn put(dir: &Path, name: &str, what: &str) -> std::io::Result<()> {
    // Notepad shows a text without this mark in the PC's own character set
    let mut f = new_file(dir, name)?;
    f.write_all("\u{feff}".as_bytes())?;
    f.write_all(what.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes())?;
    f.sync_all()
}

fn about() -> String {
    [
        format!(
            "{}\n{}\nhttps://{}",
            tr!("机灵 RigWise {version}，U 盘版", version = env!("CARGO_PKG_VERSION")),
            tr!("作者：{author}", author = util::AUTHOR),
            util::HOME
        ),
        tr!("双击 RigWise.exe 打开，不用安装。Windows 会问要不要让它更改电脑（写着“未知发布者”，机灵还没有买代码签名证书），点“是”才能用全部功能。"),
        tr!("电脑进不了 Windows 时也能用：插着这个 U 盘进恢复环境（开机连续失败几次会自己出现），选“疑难解答 → 高级选项 → 命令提示符”，输入 D:\\RigWise\\RigWise.exe 再按回车；不对就把 D 换成 E、F、G 再试。用 Windows 安装 U 盘启动的话，按 Shift+F10 打开命令提示符。机灵会检查硬盘和 Windows 留下的记录，还能把文件复制到别的盘。"),
        tr!("设置、日志在 Data 文件夹里，每台电脑一个；报告在 Reports 文件夹里。"),
        tr!("用完先关掉机灵，再从右下角弹出 U 盘。"),
        tr!("U 盘插到有病毒的电脑上，上面的程序可能被改掉。回到装着机灵的电脑，在“设置 → U 盘版”里能检查，也能重新写一份。"),
        tr!("请留着这个文件：机灵靠它认出自己在 U 盘上。"),
        tr!("机灵是免费的开源软件（GPL-3.0），官方安装包只在 {url} 发布。如果你是花钱买到的，那是被人拿去卖了；别的网站上的安装包也可能被人改过。请从官方发布页免费下载。", url = util::HOME),
    ]
    .join("\n\n")
}

/// Puts this RigWise onto the stick `letter`, or a new copy over the one that is there. `clean`: takes away the
/// programs beside it that RigWise didn't put there; without it they are a reason not to go on.
pub fn make(letter: &str, clean: bool) -> Result<Stick, String> {
    let find = || sticks().into_iter().find(|s| s.letter.eq_ignore_ascii_case(letter)).ok_or_else(|| tr!("找不到这个 U 盘了，请重新插好再试。"));
    if on() {
        return Err(tr!("现在用的就是 U 盘版。请在装着机灵的电脑上做这一步。"));
    }
    let s = find()?;
    if !s.block.is_empty() {
        return Err(s.block);
    }
    if !s.strange.is_empty() && !clean {
        return Err(tr!("U 盘的 RigWise 文件夹里有不是机灵放的程序：{list}", list = s.strange.join(tr!("、").as_str())));
    }
    let dir = PathBuf::from(format!("{}\\", s.letter)).join(FOLDER);
    write(&dir, &s.letter, &s.strange, &quiet(&crate::settings::load()))?;
    log(&tr!("U 盘版写到了 {folder}", folder = dir.display()));
    find()
}

/// The files of a RigWise on a stick, into `dir`, after `away` was taken out of it.
fn write(dir: &Path, letter: &str, away: &[String], first: &Settings) -> Result<(), String> {
    let said = |e: std::io::Error| tr!("没能写到 {letter}：{e}", letter, e);
    if util::is_link(dir) {
        return Err(said(std::io::Error::other(dir.display().to_string())));
    }
    fs::create_dir_all(dir).map_err(said)?;
    for n in away {
        fs::remove_file(dir.join(n)).map_err(said)?;
    }
    let own = std::env::current_exe().map_err(said)?;
    // the copy is read back and compared before it takes the old one's place
    let mut from = fs::File::open(&own).map_err(said)?;
    let mut to = new_file(dir, KNOWN[1]).map_err(said)?;
    let (mut sum, mut b) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        let n = from.read(&mut b).map_err(said)?;
        if n == 0 {
            break;
        }
        sum.update(&b[..n]);
        to.write_all(&b[..n]).map_err(said)?;
    }
    to.sync_all().map_err(said)?;
    drop(to);
    if crate::verify::sha256_file(&dir.join(KNOWN[1])).ok() != Some(hex::encode(sum.finalize())) {
        let _ = fs::remove_file(dir.join(KNOWN[1]));
        return Err(tr!("写到 {letter} 的文件读出来不一样，这个 U 盘可能坏了，换一个再试。", letter));
    }
    fs::rename(dir.join(KNOWN[1]), dir.join(EXE)).map_err(|e| {
        let _ = fs::remove_file(dir.join(KNOWN[1]));
        tr!("换不掉 {letter} 上原来的机灵：{e}。如果它正开着，请先关掉。", letter, e)
    })?;
    put(dir, MARK, &about()).map_err(said)?;
    put(dir, "LICENSE.txt", LICENCE).map_err(said)?;
    // the licences of what is built into the exe lie beside the installed one
    let beside = own.parent().unwrap_or(Path::new(""));
    for (name, to) in [(r"pawnio\COPYING", "LICENSE-pawnio-modules.txt"), (r"pawnio\SOURCE.md", "SOURCE-pawnio-modules.txt"), (r"licenses\nvidia-asic-quality.txt", "LICENSE-nvidia-asic-quality.txt")] {
        if let Ok(text) = fs::read_to_string(beside.join(name)) {
            put(dir, to, &text).map_err(said)?;
        }
    }
    let data = dir.join(DATA);
    if !util::is_link(&data) && !data.join("settings.json").exists() {
        fs::create_dir_all(&data).map_err(said)?;
        let text = serde_json::to_string_pretty(first).map_err(|e| e.to_string())?;
        new_file(&data, "settings.json").and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all())).map_err(said)?;
    }
    Ok(())
}

/// Opens RigWise's folder on a stick.
pub fn show(letter: &str) -> Result<String, String> {
    let s = sticks().into_iter().find(|s| s.letter.eq_ignore_ascii_case(letter)).ok_or_else(|| tr!("找不到这个 U 盘了，请重新插好再试。"))?;
    crate::space::show_in_explorer(&format!("{}\\{FOLDER}", s.letter))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rigwise-usb-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // %TEMP% may be written with short names
        fs::canonicalize(d).unwrap()
    }

    #[test]
    fn which_copy_is_on_the_stick() {
        let same = || Some("a".to_string());
        assert_eq!(state("a", "0.11.0", "0.11.0", same), "same");
        assert_eq!(state("b", "0.11.0", "0.11.0", same), "changed");
        assert_eq!(state("a", "0.11.0", "0.11.0", || None), "changed", "can't be read");
        assert_eq!(state("a", "0.11.0", "0.9.12", same), "older");
        assert_eq!(state("a", "0.11.0", "0.11.1", same), "newer");
        assert_eq!(state("a", "0.11.0", "", same), "older", "no version at all");
    }

    /// the maintainer, 2026-12-31: the stick names its author too
    #[test]
    fn the_stick_names_its_author() {
        let text = about();
        assert!(text.contains("kyzh99610") && text.contains("https://github.com/kyzh99610/rigwise"), "{text}");
    }

    #[test]
    fn programs_beside_it_are_named() {
        let d = folder("beside");
        for n in ["RigWise.exe", "rigwise.exe.new", "version.dll", "RigWise.exe.manifest", "RigWise-USB.txt", "notes.docx", "Photo.JPG.LNK"] {
            fs::write(d.join(n), b"x").unwrap();
        }
        fs::create_dir(d.join("Data")).unwrap();
        assert_eq!(strange(&d), ["Photo.JPG.LNK", "RigWise.exe.manifest", "version.dll"]);
        assert!(strange(&d.join("nothing")).is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_next_pc_does_not_inherit_what_was_hidden() {
        let s = Settings { ignored_apps: vec!["a".into()], ignored_tips: vec!["b".into()], ignored_registry: vec!["c".into()], language: "de".into(), ring0: false, ..Default::default() };
        let n = shared(&s);
        assert!(n.ignored_apps.is_empty() && n.ignored_tips.is_empty() && n.ignored_registry.is_empty());
        assert!(n.language == "de" && !n.ring0 && n.auto_update);
        let n = quiet(&Settings::default());
        assert!(!n.ring0 && !n.auto_update && !n.close_to_tray && !n.shared_memory && n.language == "system");
        assert_eq!(quiet(&s).language, "de");
    }

    #[test]
    fn files_go_where_they_belong() {
        let d = folder("files");
        put(&d, "a.txt", "one\ntwo").unwrap();
        assert_eq!(fs::read(d.join("a.txt")).unwrap(), "\u{feff}one\r\ntwo".as_bytes());
        // over an old one
        put(&d, "a.txt", "three").unwrap();
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "\u{feff}three");
        let elsewhere = folder("elsewhere");
        let link = d.join("link");
        if std::process::Command::new("cmd").args(["/c", "mklink", "/j"]).arg(&link).arg(&elsewhere).output().is_ok_and(|o| o.status.success()) {
            assert!(util::is_link(&link));
            assert!(new_file(&link, "b.txt").is_err());
            fs::remove_dir(&link).unwrap();
        }
        for x in [d, elsewhere] {
            fs::remove_dir_all(x).unwrap();
        }
    }

    #[test]
    fn a_new_copy_takes_the_old_ones_place() {
        let d = folder("make");
        let dir = d.join(FOLDER);
        fs::create_dir_all(dir.join(DATA)).unwrap();
        for (n, t) in [(EXE, "old"), ("version.dll", "strange"), ("RigWise.exe.new", "cut off"), ("holiday.jpg", "the owner's")] {
            fs::write(dir.join(n), t).unwrap();
        }
        fs::write(dir.join(DATA).join("window.json"), "{}").unwrap();
        let first = quiet(&Settings { language: "de".into(), ..Default::default() });
        write(&dir, "X:", &strange(&dir), &first).unwrap();
        assert_eq!(crate::verify::sha256_file(&dir.join(EXE)).ok().as_deref(), own_hash());
        assert!(strange(&dir).is_empty() && !dir.join("RigWise.exe.new").exists());
        assert!(fs::read_to_string(dir.join(MARK)).unwrap().contains(util::AUTHOR));
        assert!(fs::read_to_string(dir.join("LICENSE.txt")).unwrap().contains("GNU GENERAL PUBLIC LICENSE"));
        // what was on the stick stays, and so do settings that are there already
        assert_eq!(fs::read_to_string(dir.join("holiday.jpg")).unwrap(), "the owner's");
        assert_eq!(fs::read_to_string(dir.join(DATA).join("window.json")).unwrap(), "{}");
        let language = || serde_json::from_slice::<Settings>(&fs::read(dir.join(DATA).join("settings.json")).unwrap()).unwrap().language;
        assert_eq!(language(), "de");
        write(&dir, "X:", &[], &quiet(&Settings { language: "fr".into(), ..Default::default() })).unwrap();
        assert_eq!(language(), "de");
        // one that is open isn't replaced, and says so
        use std::os::windows::fs::OpenOptionsExt;
        let open = fs::OpenOptions::new().read(true).share_mode(1).open(dir.join(EXE)).unwrap();
        assert!(write(&dir, "X:", &[], &first).is_err());
        drop(open);
        assert!(!dir.join("RigWise.exe.new").exists() && dir.join(EXE).exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn what_undoes_a_change_stays() {
        let d = folder("private");
        for n in ["downloads", "backups", "t"] {
            fs::create_dir(d.join(n)).unwrap();
        }
        fs::write(d.join("downloads").join("setup.exe"), b"x").unwrap();
        fs::write(d.join("catalog-cache.json"), b"x").unwrap();
        fs::write(d.join("uninstalled.json"), b"x").unwrap();
        fs::create_dir(d.join("backups").join("registry")).unwrap();
        empty(&d);
        let mut left: Vec<String> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        left.sort();
        assert_eq!(left, ["backups", "uninstalled.json"]);
        fs::remove_file(d.join("uninstalled.json")).unwrap();
        fs::remove_dir(d.join("backups").join("registry")).unwrap();
        empty(&d);
        assert!(!d.exists());
    }

    /// Reads only: the sticks of this PC. RIGWISE_USB_TO=<letter> puts this test program onto one as if it were RigWise.
    #[test]
    #[ignore]
    fn live_portable() {
        println!("this PC: a name of {} characters, on a stick: {}", this_pc().len(), on());
        sticks().iter().for_each(|s| println!("{s:?}"));
        if let Ok(l) = std::env::var("RIGWISE_USB_TO") {
            println!("{:?}", make(&l, false));
        }
    }
}
