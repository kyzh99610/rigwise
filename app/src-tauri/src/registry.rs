//! Registry scan + fix, CCleaner style but conservative:
//! an entry is reported only when it points to a file/folder on a local fixed drive that
//! definitely no longer exists. Every fix is exported to a .reg backup first and can be undone.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use winreg::enums::*;
use winreg::{RegKey, RegValue};

use crate::progress::Reporter;
use crate::settings::Settings;
use crate::util::{self, log, sub_dir};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RegIssue {
    pub id: String,
    pub category: String,
    pub category_name: String,
    /// Full key path, e.g. HKEY_CURRENT_USER\Software\...
    pub key: String,
    /// Value to delete; None = delete the whole key.
    pub value: Option<String>,
    pub detail: String,
    pub missing: String,
    /// In a backup's index.json: the file in that backup that holds this item (a .reg, or a task's
    /// XML), so a restore can tell an item whose file is gone from one that came back. Empty in
    /// scan results and in indexes written before 0.8.19.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// In scan results: the user doesn't want to see it. It still holds, so the overview says that some are ignored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct RegFixResult {
    pub fixed: usize,
    pub failed: usize,
    pub backup: String,
    pub messages: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Backup {
    pub name: String,
    pub created: String,
    pub count: usize,
    pub path: String,
}

/// SharedDLLs reference counts and Installer\Folders are deliberately not scanned any more:
/// deleting them can break a later MSI repair or uninstall. Old backups that contain such entries
/// still restore normally (restore imports every .reg file in the folder, whatever its category).
/// (id, name); the name is translated with `i18n::t` where it is shown (`cat_name`).
pub const CATEGORIES: &[(&str, &str)] = &[
    ("uninstall", tk!("已卸载软件的残留记录")),
    ("startup", tk!("失效的开机启动项")),
    ("app_paths", tk!("失效的程序路径")),
    ("applications", tk!("失效的“打开方式”程序")),
    ("mui_cache", tk!("过期的程序名称缓存（MUI 缓存）")),
    ("fonts", tk!("缺失的字体")),
    ("help", tk!("缺失的帮助文件")),
];

fn cat_name(c: &str) -> String {
    CATEGORIES.iter().find(|(k, _)| *k == c).map(|(_, v)| crate::i18n::t(v)).unwrap_or_else(|| c.to_string())
}

// ------------------------------------------------------------------ path checks

pub(crate) enum PathState {
    Exists,
    Missing(String),
    Unknown,
}

fn is_fixed_drive(path: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;
    let b = path.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return false;
    }
    let root = format!("{}:\\", b[0] as char);
    unsafe { GetDriveTypeW(&HSTRING::from(root)) == DRIVE_FIXED }
}

/// Replace the first ASCII-case-insensitive match of `from` (which must be ASCII).
fn replace_ci(s: &str, from: &str, to: &str) -> Option<String> {
    let (sb, fb) = (s.as_bytes(), from.as_bytes());
    if fb.is_empty() || fb.len() > sb.len() {
        return None;
    }
    (0..=sb.len() - fb.len())
        .find(|&i| sb[i..i + fb.len()].eq_ignore_ascii_case(fb))
        .map(|i| format!("{}{}{}", &s[..i], to, &s[i + fb.len()..]))
}

/// Check one absolute path. "Missing" only if it is on a local fixed disk and every
/// plausible variant (32/64-bit folders) is reported as not found. A path may be written with
/// forward slashes (Riot's games register "C:/Riot Games/…"): Windows reads both alike.
pub(crate) fn check_path(raw: &str, wow: bool) -> PathState {
    let s = util::expand_env(raw.trim().trim_matches('"').trim()).replace('/', "\\");
    let s = s.trim_end_matches('\\').to_string();
    if s.is_empty() || s.contains('%') || s.contains('*') || s.contains('?') || s.starts_with("\\\\") {
        return PathState::Unknown;
    }
    if !is_fixed_drive(&format!("{s}\\")) {
        return PathState::Unknown;
    }
    let mut cands = vec![s.clone()];
    // 32-bit programs see System32 as SysWOW64 and %ProgramFiles% as "Program Files (x86)"
    for (a, b) in [
        ("\\system32\\", "\\SysWOW64\\"),
        ("\\SysWOW64\\", "\\system32\\"),
        ("\\Program Files\\", "\\Program Files (x86)\\"),
        ("\\Program Files (x86)\\", "\\Program Files\\"),
    ] {
        if wow || a.contains("x86") || a.contains("WOW") {
            if let Some(x) = replace_ci(&s, a, b) {
                cands.push(x);
            }
        }
    }
    for c in &cands {
        match fs::metadata(c) {
            Ok(_) => return PathState::Exists,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return PathState::Unknown, // access denied etc. -> do not touch
        }
    }
    PathState::Missing(s)
}

const EXTS: &[&str] = &[".exe", ".dll", ".com", ".bat", ".cmd", ".scr", ".cpl", ".msc", ".vbs", ".js", ".ps1", ".lnk", ".ocx", ".sys"];

/// The program a command line runs, e.g. `"C:\App\a.exe" -min` -> `C:\App\a.exe`.
/// Returns None when the command cannot be understood safely.
pub(crate) fn program_of(cmd: &str) -> Option<String> {
    let mut c = programs_of(cmd);
    let there = if c.len() > 1 { c.iter().position(|p| Path::new(p).is_file()) } else { None };
    (!c.is_empty()).then(|| c.swap_remove(there.unwrap_or(0)))
}

/// The programs Windows tries before the one `program_of` names, when the path has no quotes.
pub(crate) fn tried_before(cmd: &str) -> Vec<String> {
    let mut c = programs_of(cmd);
    let there = c.iter().position(|p| Path::new(p).is_file()).unwrap_or(0);
    c.truncate(there);
    c
}

/// Where the program's name may end in a command line. Without quotes that isn't certain:
/// `C:\Program Files\Node.js Tools\tray.exe -min` may run `C:\Program Files\Node.js` or the
/// `tray.exe`, and Windows tries one after the other. Shortest first, none past a character no
/// path has (a second `C:\…` is an argument).
fn program_ends(c: &str) -> Vec<usize> {
    let lower = c.to_ascii_lowercase();
    let stop = lower.char_indices().skip(2).find(|(_, x)| matches!(x, ':' | '"' | '<' | '>' | '|' | '*' | '?')).map_or(lower.len(), |(i, _)| i);
    let mut ends = Vec::new();
    for ext in EXTS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(ext) {
            let end = from + pos + ext.len();
            if matches!(lower[end..].chars().next(), None | Some(' ' | ',')) {
                ends.push(end);
            }
            from = end;
        }
    }
    ends.sort_unstable();
    ends.dedup();
    // past `stop` only when nothing before it fits; more than a few is no real command, and each one
    // becomes a copy of the text (a 1 MB value of "a.exe " repeated would have needed 21 GB)
    let within = ends.iter().filter(|e| **e <= stop).count();
    ends.truncate(within.clamp(1, 8));
    ends
}

/// Every program a command line may mean, the likeliest first.
fn programs_of(cmd: &str) -> Vec<String> {
    let c = util::expand_env(cmd.trim());
    let mut list: Vec<String> = if let Some(rest) = c.strip_prefix('"') {
        rest.split('"').next().map(str::to_string).into_iter().collect()
    } else {
        let ends = program_ends(&c);
        if ends.is_empty() && !c.contains(' ') { vec![c.clone()] } else { ends.into_iter().map(|e| c[..e].to_string()).collect() }
    };
    let Some(first) = list.first().cloned() else { return vec![] };
    if let Some(p) = hosted_program(&c, &first) {
        return p.into_iter().collect();
    }
    // Windows adds .exe to a program named without an extension
    let bare: Vec<String> = list.iter().filter(|p| Path::new(p).extension().is_none() && !p.ends_with('\\')).map(|p| format!("{p}.exe")).collect();
    list.extend(bare);
    list.retain(|p| p.contains(":\\"));
    list
}

/// Some(what a host program is told to run, None when that can't be told) when `first` is one.
fn hosted_program(c: &str, first: &str) -> Option<Option<String>> {
    let rundll = || -> Option<String> {
        let after = c.get(c.to_ascii_lowercase().find("rundll32")? + 8..)?;
        let after = if after.len() >= 4 && after.as_bytes()[..4].eq_ignore_ascii_case(b".exe") { &after[4..] } else { after };
        let after = after.trim_start_matches('"').trim();
        let target = if let Some(r) = after.strip_prefix('"') { r.split('"').next()? } else { after.split(',').next()?.trim() };
        let target = target.split(',').next()?.trim();
        target.contains(":\\").then(|| target.to_string())
    };
    let Some(name) = Path::new(first).file_name() else { return Some(None) };
    match name.to_string_lossy().to_lowercase().as_str() {
        "rundll32.exe" | "rundll32" => Some(rundll()),
        "msiexec.exe" | "msiexec" => Some(None),
        _ => None,
    }
}

/// A command line with its paths' forward slashes turned round. One after a space or a quote
/// begins a switch ("/S") and stays.
fn backslashes(cmd: &str) -> String {
    let mut before = ' ';
    cmd.chars()
        .map(|c| {
            let c = if c == '/' && !before.is_whitespace() && before != '"' { '\\' } else { c };
            before = c;
            c
        })
        .collect()
}

/// "Missing" only if none of the programs the command may mean is there.
pub(crate) fn check_command(cmd: &str, wow: bool) -> PathState {
    let mut gone = None;
    for p in programs_of(&backslashes(cmd)) {
        match check_path(&p, wow) {
            PathState::Missing(m) => gone = gone.or(Some(m)),
            s => return s,
        }
    }
    gone.map_or(PathState::Unknown, PathState::Missing)
}

// ------------------------------------------------------------------ scanning

fn hive_name(h: winreg::HKEY) -> &'static str {
    if h == HKEY_LOCAL_MACHINE {
        "HKEY_LOCAL_MACHINE"
    } else if h == HKEY_CURRENT_USER {
        "HKEY_CURRENT_USER"
    } else if h == HKEY_CLASSES_ROOT {
        "HKEY_CLASSES_ROOT"
    } else {
        "HKEY_USERS"
    }
}

fn make_id(cat: &str, key: &str, value: Option<&str>) -> String {
    let mut h = Sha256::new();
    h.update(format!("{cat}|{}|{}", key.to_lowercase(), value.unwrap_or("").to_lowercase()));
    hex::encode(&h.finalize()[..8])
}

fn issue(cat: &str, key: String, value: Option<String>, detail: String, missing: String) -> RegIssue {
    RegIssue {
        id: make_id(cat, &key, value.as_deref()),
        category: cat.into(),
        category_name: cat_name(cat),
        key,
        value,
        detail,
        missing,
        file: String::new(),
        ignored: false,
    }
}

fn open(h: winreg::HKEY, path: &str) -> Option<RegKey> {
    RegKey::predef(h).open_subkey_with_flags(path, KEY_READ).ok()
}

fn sval(k: &RegKey, name: &str) -> String {
    k.get_value::<String, _>(name).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn scan_uninstall(out: &mut Vec<RegIssue>) {
    for (h, path, wow) in [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", true),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", false),
    ] {
        let Some(root) = open(h, path) else { continue };
        for name in util::sub_keys(&root) {
            let Ok(k) = root.open_subkey_with_flags(&name, KEY_READ) else { continue };
            let dn = sval(&k, "DisplayName");
            if dn.is_empty() || k.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            if k.get_value::<u32, _>("WindowsInstaller").unwrap_or(0) == 1 || !sval(&k, "ParentKeyName").is_empty() {
                continue; // MSI products are managed by Windows Installer; leave them alone
            }
            let loc = sval(&k, "InstallLocation");
            let un = sval(&k, "UninstallString");
            if un.to_lowercase().contains("msiexec") {
                continue;
            }
            // Only entries whose InstallLocation is gone (CLAUDE.md rule). An entry without an
            // InstallLocation is never removed, even when its uninstaller is missing.
            if loc.is_empty() {
                continue;
            }
            let loc_state = check_path(&loc, wow);
            let un_state = if un.is_empty() { None } else { Some(check_command(&un, wow)) };
            let missing = match (loc_state, un_state) {
                (PathState::Missing(l), Some(PathState::Missing(_)) | None) => Some(l),
                _ => None,
            };
            if let Some(m) = missing {
                out.push(issue("uninstall", format!("{}\\{}\\{}", hive_name(h), path, name), None, dn, m));
            }
        }
    }
}

fn scan_startup(out: &mut Vec<RegIssue>) {
    for (h, path, wow) in [
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", false),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\RunOnce", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce", false),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", true),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce", true),
    ] {
        let Some(k) = open(h, path) else { continue };
        for (name, val) in util::key_values(&k) {
            if val.vtype != REG_SZ && val.vtype != REG_EXPAND_SZ {
                continue;
            }
            let cmd = val.to_string();
            if let PathState::Missing(m) = check_command(&cmd, wow) {
                out.push(issue("startup", format!("{}\\{}", hive_name(h), path), Some(name.clone()), name, m));
            }
        }
    }
}

/// HKLM's App Paths is one key for 64-bit and 32-bit programs (Windows shares it between the two
/// registry views), so it is read once and `WOW6432Node` left out: read twice, every entry was
/// listed twice, and after the first was fixed the second "failed" (7700X, 2026-12-22). A 32-bit
/// program may have written the entry, so its idea of the path counts too (`wow`).
fn scan_app_paths(out: &mut Vec<RegIssue>) {
    for (h, path, wow) in [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", true),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\App Paths", false),
    ] {
        let Some(root) = open(h, path) else { continue };
        for name in util::sub_keys(&root) {
            let Ok(k) = root.open_subkey_with_flags(&name, KEY_READ) else { continue };
            let exe = sval(&k, "");
            if exe.is_empty() {
                continue;
            }
            if let PathState::Missing(m) = check_command(&exe, wow) {
                if h == HKEY_LOCAL_MACHINE && windows_own(&m, &util::windir()) {
                    continue;
                }
                out.push(issue("app_paths", format!("{}\\{}\\{}", hive_name(h), path, name), None, name, m));
            }
        }
    }
}

/// A machine-wide entry for a program inside the Windows folder (not its Temp) is Windows' own:
/// 26H2 registers `ShellMcpServers.Packaging.exe` under App Paths in `SystemApps\MicrosoftWindows.
/// Client.Core_…`, where the exe isn't (it is only in WinSxS; 9800X3D, 2026-12-21). Servicing owns
/// such entries and may bring the file later, so they are left alone even when the file is missing.
fn windows_own(missing: &str, windir: &str) -> bool {
    let p = missing.trim().trim_matches('"').to_ascii_lowercase().replace('/', "\\");
    let w = windir.trim_end_matches('\\').to_ascii_lowercase();
    let inside = |d: &str| p.len() > d.len() && p.starts_with(d) && p.as_bytes()[d.len()] == b'\\';
    inside(&w) && !inside(&format!("{w}\\temp"))
}

fn scan_applications(out: &mut Vec<RegIssue>) {
    let path = r"Software\Classes\Applications";
    let Some(root) = open(HKEY_CURRENT_USER, path) else { return };
    for name in util::sub_keys(&root) {
        let Ok(shell) = root.open_subkey_with_flags(format!("{name}\\shell"), KEY_READ) else { continue };
        let mut missing = None;
        let mut all_missing = true;
        let mut any = false;
        for verb in util::sub_keys(&shell) {
            let Ok(c) = shell.open_subkey_with_flags(format!("{verb}\\command"), KEY_READ) else { continue };
            let cmd = sval(&c, "");
            if cmd.is_empty() {
                continue;
            }
            any = true;
            match check_command(&cmd, false) {
                PathState::Missing(m) => missing = Some(m),
                _ => all_missing = false,
            }
        }
        if any && all_missing {
            if let Some(m) = missing {
                out.push(issue("applications", format!("HKEY_CURRENT_USER\\{path}\\{name}"), None, name, m));
            }
        }
    }
}

fn scan_mui(out: &mut Vec<RegIssue>) {
    let path = r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
    let Some(k) = open(HKEY_CURRENT_USER, path) else { return };
    for (name, _) in util::key_values(&k) {
        if name.starts_with('@') || name.eq_ignore_ascii_case("LangID") {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let Some(pos) = EXTS.iter().filter_map(|e| lower.find(&format!("{e}.")).map(|p| p + e.len())).min() else { continue };
        let file = &name[..pos];
        if let PathState::Missing(m) = check_path(file, false) {
            let short = Path::new(file).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| file.to_string());
            out.push(issue("mui_cache", format!("HKEY_CURRENT_USER\\{path}"), Some(name.clone()), short, m));
        }
    }
}

fn scan_fonts(out: &mut Vec<RegIssue>) {
    let fonts_dir = format!("{}\\Fonts", util::windir());
    for (h, path) in [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts"),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows NT\CurrentVersion\Fonts"),
    ] {
        let Some(k) = open(h, path) else { continue };
        for (name, val) in util::key_values(&k) {
            let f = if matches!(val.vtype, REG_SZ | REG_EXPAND_SZ) { val.to_string() } else { continue };
            if f.trim().is_empty() {
                continue;
            }
            let full = if f.contains(":\\") || f.contains(":/") { f.clone() } else { format!("{fonts_dir}\\{f}") };
            if let PathState::Missing(m) = check_path(&full, false) {
                out.push(issue("fonts", format!("{}\\{}", hive_name(h), path), Some(name.clone()), name, m));
            }
        }
    }
}

fn scan_help(out: &mut Vec<RegIssue>) {
    for path in [r"SOFTWARE\Microsoft\Windows\Help", r"SOFTWARE\Microsoft\Windows\HTML Help"] {
        let Some(k) = open(HKEY_LOCAL_MACHINE, path) else { continue };
        for (name, val) in util::key_values(&k) {
            let dir = if matches!(val.vtype, REG_SZ | REG_EXPAND_SZ) { val.to_string() } else { continue };
            if dir.trim().is_empty() || name.is_empty() {
                continue;
            }
            let full = format!("{}\\{}", dir.trim().trim_end_matches('\\'), name);
            if let PathState::Missing(m) = check_path(&full, false) {
                out.push(issue("help", format!("HKEY_LOCAL_MACHINE\\{path}"), Some(name.clone()), name, m));
            }
        }
    }
}

/// Every issue of every category, as found right now.
fn find_all() -> Vec<RegIssue> {
    let mut out = Vec::new();
    scan_uninstall(&mut out);
    scan_startup(&mut out);
    scan_app_paths(&mut out);
    scan_applications(&mut out);
    scan_mui(&mut out);
    scan_fonts(&mut out);
    scan_help(&mut out);
    out
}

/// Everything that was found, the ignored ones marked.
pub fn scan(s: &Settings) -> Vec<RegIssue> {
    let out = marked(find_all(), s);
    log(&tr!("注册表扫描：发现 {n} 个问题", n = out.iter().filter(|i| !i.ignored).count()));
    out
}

fn marked(mut out: Vec<RegIssue>, s: &Settings) -> Vec<RegIssue> {
    out.iter_mut().for_each(|i| i.ignored = s.ignored_registry.contains(&i.id));
    out.sort_by(|a, b| a.category.cmp(&b.category).then(a.detail.to_lowercase().cmp(&b.detail.to_lowercase())));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

// ------------------------------------------------------------------ backup + fix + restore

pub(crate) fn split_key(full: &str) -> Option<(winreg::HKEY, String)> {
    let (h, rest) = full.split_once('\\')?;
    let hive = match h {
        "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        "HKEY_USERS" => HKEY_USERS,
        _ => return None,
    };
    Some((hive, rest.to_string()))
}

fn reg_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// One registry value in .reg file syntax.
fn reg_line(name: &str, v: &RegValue) -> String {
    reg_text(name, v.vtype.clone() as u32, &v.bytes)
}

fn reg_name(name: &str) -> String {
    if name.is_empty() { "@".to_string() } else { format!("\"{}\"", reg_escape(name)) }
}

/// A REG_SZ that survives `reg import` between quotes: whole UTF-16 with its one closing NUL and no
/// control character but a tab.
fn plain_string(ty: u32, bytes: &[u8]) -> Option<String> {
    if ty != REG_SZ as u32 || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let (0, text) = units.split_last()? else { return None };
    String::from_utf16(text).ok().filter(|s| !s.chars().any(|c| c < ' ' && c != '\t'))
}

fn reg_text(name: &str, t: u32, bytes: &[u8]) -> String {
    const SZ: u32 = REG_SZ as u32;
    const DWORD: u32 = REG_DWORD as u32;
    const BINARY: u32 = REG_BINARY as u32;
    let lhs = reg_name(name);
    let rhs = match t {
        // REG_SZ as raw UTF-16LE bytes: a quoted string cannot carry CR/LF, NUL or lone
        // surrogates, and `reg import` would choke on them
        SZ => {
            let mut b = bytes.to_vec();
            if b.len() % 2 == 0 && !b.ends_with(&[0, 0]) {
                b.extend_from_slice(&[0, 0]); // terminating NUL
            }
            format!("hex(1):{}", hex_bytes(&b))
        }
        DWORD if bytes.len() == 4 => format!("dword:{:08x}", u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        BINARY => format!("hex:{}", hex_bytes(bytes)),
        _ => format!("hex({t:x}):{}", hex_bytes(bytes)),
    };
    format!("{lhs}={rhs}")
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(",")
}

fn write_reg_file(path: &Path, body: &str) -> Result<(), String> {
    // .reg files are UTF-16 LE with a BOM
    write_reg_text(path, &format!("Windows Registry Editor Version 5.00\r\n\r\n{body}\r\n"))
}

/// Deleted again when it goes out of scope.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_reg_text(path: &Path, text: &str) -> Result<(), String> {
    let mut bytes = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    util::write_atomic(path, bytes).map_err(|e| tr!("写备份失败：{e}", e))
}

/// Where new backups go: the admin-only `%ProgramData%\RigWise` when elevated, because restoring
/// runs `reg import` with the app's rights and a .reg file planted in a folder a normal-rights
/// program can write would then change HKLM; the user's data folder otherwise. None = the
/// admin-only folder couldn't be secured: nothing is deleted.
fn backup_root() -> Option<PathBuf> {
    util::private_dir().map(|d| d.join("backups").join("registry"))
}

/// The user's data folder: backups of a normal-rights copy, and of versions before 0.8.4 also when
/// elevated. The elevated app restores these only with the desktop user's normal rights.
fn user_backup_root() -> PathBuf {
    sub_dir("backups").join("registry")
}

/// The backup folders to list: (root, restored with the app's own rights).
fn backup_roots() -> Vec<(PathBuf, bool)> {
    let user = user_backup_root();
    match backup_root() {
        Some(p) if p != user => vec![(p, true), (user, false)],
        Some(p) => vec![(p, true)],
        None => vec![(user, !util::is_admin())],
    }
}

/// A new, empty backup folder named after the time (with milliseconds). `create_dir` fails if
/// the folder already exists, so two runs can never write into the same folder.
pub(crate) fn new_backup_dir() -> Result<PathBuf, String> {
    let root = backup_root().ok_or_else(|| tr!("机灵自己的数据文件夹权限没设置好，为了安全没有改注册表"))?;
    fs::create_dir_all(&root).map_err(|e| tr!("建不了备份文件夹：{e}", e))?;
    let base = util::stamp_ms();
    for n in 0..1000 {
        let name = if n == 0 { base.clone() } else { format!("{base}_{n}") };
        let d = root.join(name);
        match fs::create_dir(&d) {
            Ok(()) => return Ok(d),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(tr!("建不了备份文件夹：{e}", e)),
        }
    }
    Err(tr!("建不了备份文件夹：同名文件夹太多"))
}

/// One row of the window: issues that share a category, a key and a missing file (MuiCache keeps
/// .FriendlyAppName and .ApplicationCompany for every program), as `regGroups` in main.ts.
fn row_key(i: &RegIssue) -> (String, String, String) {
    (i.category.clone(), i.key.to_lowercase(), i.missing.to_lowercase())
}

fn row_count<'a>(issues: impl IntoIterator<Item = &'a RegIssue>) -> usize {
    issues.into_iter().map(row_key).collect::<HashSet<_>>().len()
}

/// Rows of a backup's index whose file is missing. An index from before 0.8.19 names no files: then
/// its registry rows count as lost only when the backup holds no .reg file at all. Tasks are
/// `leftovers::restore_tasks`' to count.
fn lost_rows(dir: &Path, regs: &[PathBuf]) -> usize {
    let Some(index) = fs::read_to_string(dir.join("index.json")).ok().and_then(|t| serde_json::from_str::<Vec<RegIssue>>(&t).ok()) else { return 0 };
    let rows: Vec<&RegIssue> = index.iter().filter(|r| r.category != "leftover_task").collect();
    if rows.iter().all(|r| r.file.is_empty()) {
        return if regs.is_empty() { row_count(rows) } else { 0 };
    }
    row_count(rows.into_iter().filter(|r| !r.file.is_empty() && (r.file.contains(['\\', '/']) || r.file.contains("..") || !dir.join(&r.file).is_file())))
}

/// Rows a backup holds, from the fixed items its index.json lists (None for an old or empty index).
fn backup_rows(dir: &Path) -> Option<usize> {
    let v: Vec<RegIssue> = serde_json::from_str(&fs::read_to_string(dir.join("index.json")).ok()?).ok()?;
    (!v.is_empty()).then(|| row_count(&v))
}

/// Back up a whole key (every value type and sub-key) and make sure the file is on disk before
/// anything is deleted, also if the PC freezes right after. Not with `reg export`: it writes a line
/// break inside a string as it is, and `reg import` then drops that value and still ends with 0
/// (CCleaner's HKLM\SOFTWARE\Piriform BN / BK, 7700X, 2026-12-23), and it cuts a string at a NUL.
pub(crate) fn export_key(key: &str, file: &Path) -> Result<(), String> {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS};
    let failed = || tr!("备份失败，为安全起见没有删除");
    let (h, sub) = key.split_once('\\').ok_or_else(failed)?;
    let root = match h {
        "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        "HKEY_USERS" => HKEY_USERS,
        _ => return Err(failed()),
    };
    let mut body = String::new();
    KeyOnItself::open(root, sub).and_then(|k| k.dump(key, &mut body)).ok_or_else(failed)?;
    write_reg_file(file, &body)
}

/// A backup an older version made with `reg export`, with the strings `reg import` would drop (a
/// line break inside the quotes) written as hex(1); None when there is none. `reg export` puts a CR
/// before every LF of the string.
fn mend_strings(text: &str) -> Option<String> {
    // the end of the quoted string that starts right after `from`
    let close = |from: usize| -> Option<usize> {
        let mut esc = false;
        text[from..].char_indices().find(|&(_, c)| {
            let end = c == '"' && !esc;
            esc = c == '\\' && !esc;
            end
        }).map(|(i, _)| from + i)
    };
    let mut out = String::with_capacity(text.len() + 256);
    let (mut at, mut mended) = (0, false);
    while at < text.len() {
        let value = if text[at..].starts_with("@=\"") {
            Some(at + 2)
        } else if text[at..].starts_with('"') {
            close(at + 1).filter(|e| text[*e..].starts_with("\"=\"")).map(|e| e + 2)
        } else {
            None
        };
        if let Some((open, end)) = value.and_then(|v| Some((v, close(v + 1)?))) {
            let raw = &text[open + 1..end];
            if raw.contains(['\r', '\n']) {
                let mut s = String::new();
                let mut chars = raw.chars();
                while let Some(c) = chars.next() {
                    s.extend(if c == '\\' { chars.next() } else { Some(c) });
                }
                let bytes: Vec<u8> = s.replace("\r\n", "\n").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                out.push_str(&text[at..open]);
                out.push_str(&format!("hex(1):{}", hex_bytes(&bytes)));
                at = end + 1;
                mended = true;
            }
        }
        // the rest of this line
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
        out.push_str(&text[at..end]);
        at = end;
    }
    mended.then_some(out)
}

/// A key opened on itself (REG_OPTION_OPEN_LINK: a registry link is opened, not followed).
struct KeyOnItself(windows::Win32::System::Registry::HKEY);

impl Drop for KeyOnItself {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Registry::RegCloseKey(self.0);
        }
    }
}

impl KeyOnItself {
    fn open(parent: windows::Win32::System::Registry::HKEY, sub: &str) -> Option<KeyOnItself> {
        use windows::Win32::System::Registry::{HKEY, KEY_READ, REG_OPTION_OPEN_LINK, RegOpenKeyExW};
        let mut h = HKEY::default();
        let r = unsafe { RegOpenKeyExW(parent, &windows::core::HSTRING::from(sub), Some(REG_OPTION_OPEN_LINK.0), KEY_READ, &mut h) };
        r.is_ok().then_some(KeyOnItself(h))
    }

    /// A registry link holds its target in the value SymbolicLinkValue, of type REG_LINK.
    fn is_link(&self) -> bool {
        use windows::Win32::System::Registry::{REG_LINK, REG_VALUE_TYPE, RegQueryValueExW};
        let mut ty = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let r = unsafe { RegQueryValueExW(self.0, windows::core::w!("SymbolicLinkValue"), None, Some(&mut ty), None, Some(&mut size)) };
        r.is_ok() && ty == REG_LINK
    }

    /// Where a registry link points (a native path such as \REGISTRY\USER\S-1-5-21-…_Classes); None
    /// for an ordinary key.
    fn link_target(&self) -> Option<String> {
        use windows::Win32::System::Registry::{REG_LINK, REG_VALUE_TYPE, RegQueryValueExW};
        let mut ty = REG_VALUE_TYPE(0);
        let mut buf = vec![0u8; 1024];
        let mut size = buf.len() as u32;
        let r = unsafe { RegQueryValueExW(self.0, windows::core::w!("SymbolicLinkValue"), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut size)) };
        if r.is_err() || ty != REG_LINK {
            return None;
        }
        let units: Vec<u16> = buf[..(size as usize).min(buf.len())].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    }

    /// This key and everything below it as .reg text. None when it can't all be read or written
    /// down (a line break in a name, a registry link): then nothing may be deleted.
    fn dump(&self, path: &str, out: &mut String) -> Option<()> {
        use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS};
        use windows::Win32::System::Registry::{RegEnumKeyExW, RegEnumValueW};
        use windows::core::PWSTR;
        if self.is_link() {
            return None;
        }
        let name_of = |buf: &[u16]| String::from_utf16(buf).ok().filter(|n| !n.contains(['\r', '\n', '\0']));
        out.push_str(&format!("[{path}]\r\n"));
        let mut name = vec![0u16; 16_384]; // the longest value name Windows allows
        let mut data = vec![0u8; 4096];
        let mut i = 0u32;
        loop {
            let (mut n, mut size, mut ty) = (name.len() as u32, data.len() as u32, 0u32);
            let r = unsafe { RegEnumValueW(self.0, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut size)) };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r == ERROR_MORE_DATA && size as usize > data.len() {
                data.resize(size as usize, 0);
                continue;
            }
            if r.is_err() {
                return None;
            }
            let (value, bytes) = (name_of(&name[..n as usize])?, &data[..size as usize]);
            let line = match plain_string(ty, bytes) {
                Some(s) => format!("{}=\"{}\"", reg_name(&value), reg_escape(&s)),
                None => reg_text(&value, ty, bytes),
            };
            out.push_str(&line);
            out.push_str("\r\n");
            i += 1;
        }
        out.push_str("\r\n");
        let mut i = 0u32;
        loop {
            let mut n = name.len() as u32;
            let r = unsafe { RegEnumKeyExW(self.0, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) };
            if r == ERROR_NO_MORE_ITEMS {
                return Some(());
            }
            if r.is_err() {
                return None;
            }
            let child = name_of(&name[..n as usize])?;
            KeyOnItself::open(self.0, &child)?.dump(&format!("{path}\\{child}"), out)?;
            i += 1;
        }
    }

    /// Only SYSTEM, Administrators and TrustedInstaller can change it (`util::admin_only_key_sddl`).
    fn admin_only(&self) -> bool {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1};
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        use windows::Win32::System::Registry::RegGetKeySecurity;
        use windows::core::PWSTR;
        let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut len = 0u32;
        let _ = unsafe { RegGetKeySecurity(self.0, info, None, &mut len) };
        if len == 0 || len > 1 << 20 {
            return false;
        }
        let mut buf = vec![0u8; len as usize];
        let sd = PSECURITY_DESCRIPTOR(buf.as_mut_ptr() as *mut _);
        if unsafe { RegGetKeySecurity(self.0, info, Some(sd), &mut len) }.is_err() {
            return false;
        }
        let mut text = PWSTR::null();
        if unsafe { ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, info, &mut text, None) }.is_err() {
            return false;
        }
        let s = unsafe { text.to_string() }.unwrap_or_default();
        unsafe { LocalFree(Some(HLOCAL(text.0 as *mut core::ffi::c_void))) };
        util::admin_only_key_sddl(&s)
    }

    /// Every key below this one is no link and, with `machine`, admin-only; at most `left` keys.
    fn tree_ok(&self, machine: bool, left: &mut usize) -> bool {
        use windows::Win32::System::Registry::RegEnumKeyExW;
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut n = name.len() as u32;
            let r = unsafe { RegEnumKeyExW(self.0, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) };
            if r == windows::Win32::Foundation::ERROR_NO_MORE_ITEMS {
                return true;
            }
            if r.is_err() || *left == 0 {
                return false;
            }
            *left -= 1;
            let child = String::from_utf16_lossy(&name[..n as usize]);
            let Some(k) = KeyOnItself::open(self.0, &child) else { return false };
            if k.is_link() || (machine && !k.admin_only()) || !k.tree_ok(machine, left) {
                return false;
            }
            i += 1;
        }
    }
}

/// The elevated app deletes with its own rights, and RegDeleteTreeW, like every open of a key path,
/// follows a registry link. In a key a normal-rights program may change (old programs give Users
/// full control of their HKLM key), that program could add a link to HKLM\SYSTEM\…\Services, and
/// deleting the key would empty that instead; the .reg backup wouldn't bring it back (review of the
/// leftovers cleaning, 2026-12-19). So before an elevated delete every key on the way, opened on
/// itself, and for a whole key every key below it, must be no link, and under HKEY_LOCAL_MACHINE
/// changeable by SYSTEM, Administrators and TrustedInstaller only: then nobody else can put a link
/// there between this check and the delete. Other hives are checked for links only.
pub(crate) fn safe_to_delete(full: &str, tree: bool) -> Result<(), String> {
    if !util::is_admin() {
        return Ok(());
    }
    check_keys(full, tree)
}

/// Windows links HKEY_CURRENT_USER\Software\Classes (HKEY_USERS\<SID>\Software\Classes) to the
/// user's second hive, HKEY_USERS\<SID>_Classes (UsrClass.dat), when the user signs in, so the link
/// check refused everything under it in the elevated app: MuiCache values, "Open with" entries and
/// a per-user program's ProgIDs, COM classes and protocols (AERO 15, 2026-12-19, 0.8.14: the
/// registry page couldn't remove CCleaner's icarus_ui.exe MuiCache values, "…\MuiCache 普通程序也能改，
/// 或者里面有注册表链接"). The link key gives the user full control, so it isn't followed either: when
/// it points where Windows points it, the item is backed up, checked and deleted in that hive
/// itself. Any other key comes back unchanged.
pub(crate) fn real_key(full: &str) -> String {
    let target_of = |user: &str| {
        use windows::Win32::System::Registry::HKEY_USERS;
        KeyOnItself::open(HKEY_USERS, &format!(r"{user}\Software\Classes")).and_then(|k| k.link_target())
    };
    real_key_with(full, &crate::startup::current_sid(), target_of).unwrap_or_else(|| full.to_string())
}

/// `real_key` with the SID behind HKEY_CURRENT_USER and the reader of
/// HKEY_USERS\<user>\Software\Classes's link target given.
fn real_key_with(full: &str, sid: &str, target_of: impl Fn(&str) -> Option<String>) -> Option<String> {
    let (hive, rest) = full.split_once('\\')?;
    let (user, rest) = match hive {
        "HKEY_CURRENT_USER" if !sid.is_empty() => (sid, rest),
        "HKEY_USERS" => rest.split_once('\\')?,
        _ => return None,
    };
    let classes = r"Software\Classes";
    let tail = match rest.get(..classes.len()) {
        Some(p) if p.eq_ignore_ascii_case(classes) => &rest[classes.len()..],
        _ => return None,
    };
    if user.is_empty() || !(tail.is_empty() || tail.starts_with('\\')) {
        return None;
    }
    let target = target_of(user)?;
    target.eq_ignore_ascii_case(&format!(r"\REGISTRY\USER\{user}_Classes")).then(|| format!(r"HKEY_USERS\{user}_Classes{tail}"))
}

/// Why a key wasn't opened by `open_unlinked`.
pub(crate) fn linked() -> std::io::Error {
    std::io::Error::other(tr!("注册表里这个位置被换成了链接，为安全起见没有改动"))
}

/// A key for the elevated app to write in although the user's own programs can change it: every key on
/// the way is opened on itself, and a registry link is refused, so no planted link turns the write to
/// somewhere those programs can't reach. The link Windows makes is resolved first (`real_key`).
pub(crate) fn open_unlinked(full: &str, access: u32) -> std::io::Result<RegKey> {
    let (hive, sub) = split_key(&real_key(full)).ok_or(std::io::ErrorKind::InvalidInput)?;
    let parts: Vec<&str> = sub.split('\\').filter(|p| !p.is_empty()).collect();
    let mut k = RegKey::predef(hive);
    for (i, part) in parts.iter().enumerate() {
        k = unlinked_child(&k, part, if i + 1 == parts.len() { access } else { KEY_READ })?;
    }
    Ok(k)
}

/// One key below `k`, by its own name, for `open_unlinked`.
pub(crate) fn unlinked_child(k: &RegKey, name: &str, access: u32) -> std::io::Result<RegKey> {
    no_link(k.open_subkey_with_options_flags(name, REG_OPTION_OPEN_LINK, access)?)
}

/// The same, made when it isn't there yet (then true). Opening a link on itself holds for making a key
/// too: nothing appears at the place a planted link points to.
pub(crate) fn unlinked_or_new(k: &RegKey, name: &str, access: u32) -> std::io::Result<(RegKey, bool)> {
    let (c, how) = k.create_subkey_with_options_flags(name, REG_OPTION_OPEN_LINK, access)?;
    Ok((no_link(c)?, how == REG_CREATED_NEW_KEY))
}

fn no_link(k: RegKey) -> std::io::Result<RegKey> {
    if k.get_raw_value("SymbolicLinkValue").is_ok_and(|v| v.vtype == REG_LINK) { Err(linked()) } else { Ok(k) }
}

fn check_keys(full: &str, tree: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS};
    let (h, rest) = full.split_once('\\').ok_or_else(|| tr!("键路径不对"))?;
    let (root, machine) = match h {
        "HKEY_LOCAL_MACHINE" => (HKEY_LOCAL_MACHINE, true),
        "HKEY_CURRENT_USER" => (HKEY_CURRENT_USER, false),
        "HKEY_CLASSES_ROOT" => (HKEY_CLASSES_ROOT, false),
        "HKEY_USERS" => (HKEY_USERS, false),
        _ => return Err(tr!("键路径不对")),
    };
    let refuse = || tr!("{key} 普通程序也能改，或者里面有注册表链接：机灵不以管理员身份删它", key = full);
    let mut path = String::new();
    let mut last = None;
    for part in rest.split('\\').filter(|p| !p.is_empty()) {
        if !path.is_empty() {
            path.push('\\');
        }
        path.push_str(part);
        let k = KeyOnItself::open(root, &path).ok_or_else(refuse)?;
        if k.is_link() || (machine && !k.admin_only()) {
            return Err(refuse());
        }
        last = Some(k);
    }
    let k = last.ok_or_else(|| tr!("键路径不对"))?;
    if tree && !k.tree_ok(machine, &mut 100_000) {
        return Err(refuse());
    }
    Ok(())
}

/// Back up one item into `file` (a whole key with `export_key`, a value as a .reg line), flush the backup
/// to disk, then delete it. Err((message, None)) = nothing was deleted; Err((message, Some(note))) = a
/// delete was attempted, so the backup must stay (the note is marked with `tk!`, translated when shown).
pub(crate) fn backup_and_delete(i: &RegIssue, hive: winreg::HKEY, sub: &str, file: &Path) -> Result<(), (String, Option<&'static str>)> {
    // under HKEY_CURRENT_USER\Software\Classes: the hive that link points to (`real_key`); the backup
    // names that hive too, so a restore doesn't go through the link either
    let key = real_key(&i.key);
    let (hive, sub) = if key == i.key { (hive, sub.to_string()) } else { split_key(&key).ok_or_else(|| (tr!("键路径不对"), None))? };
    let sub = sub.as_str();
    safe_to_delete(&key, i.value.is_none()).map_err(|e| (e, None))?;
    match &i.value {
        None => {
            export_key(&key, file).map_err(|e| (e, None))?;
            let (parent, leaf) = sub.rsplit_once('\\').ok_or_else(|| (tr!("键路径不对"), None))?;
            let p = RegKey::predef(hive)
                .open_subkey_with_flags(parent, KEY_ALL_ACCESS)
                .map_err(|e| (tr!("打不开上级键：{e}", e), None))?;
            // RegDeleteTreeW is not atomic: a failure can leave the key half deleted
            p.delete_subkey_all(leaf).map_err(|e| (tr!("删除失败：{e}", e), Some(tk!("可能删了一部分，备份已保留，可以还原"))))
        }
        Some(vname) => {
            if vname.contains(['\r', '\n', '\0']) {
                return Err((tr!("值的名字里有换行符，备份不了，为安全起见没有删除"), None));
            }
            let k = RegKey::predef(hive)
                .open_subkey_with_flags(sub, KEY_ALL_ACCESS)
                .map_err(|e| (tr!("打不开键：{e}", e), None))?;
            let v = k.get_raw_value(vname).map_err(|e| (tr!("读不到值：{e}", e), None))?;
            write_reg_file(file, &format!("[{}]\r\n{}\r\n", key, reg_line(vname, &v))).map_err(|e| (e, None))?;
            k.delete_value(vname).map_err(|e| (tr!("删除失败：{e}", e), Some(tk!("备份已保留，可以还原"))))
        }
    }
}

/// A failed delete in plain words, from the OS error text inside `e` (Chinese or English Windows).
/// An app that already runs as administrator must not ask for administrator rights: started from
/// inside a packaged app, the elevated RigWise may not write `HKLM\SOFTWARE` and said just that
/// (Voicemod's key, 9800X3D, 2026-12-23).
pub(crate) fn plain_error(e: &str, admin: bool) -> String {
    let denied = e.contains("拒绝访问") || e.contains("denied") || e.contains("(os error 5)"); // i18n-ignore
    match (denied, admin) {
        (true, false) => tr!("需要管理员权限"),
        (true, true) => tr!("已经是管理员身份了，但 Windows 还是不让改：{e}", e),
        _ => e.to_string(),
    }
}

pub fn fix(issues: &[RegIssue], rep: &Reporter) -> RegFixResult {
    let mut res = RegFixResult { fixed: 0, failed: 0, backup: String::new(), messages: vec![] };
    let dir = match new_backup_dir() {
        Ok(d) => d,
        Err(e) => {
            // no backup folder = no deletes at all
            for i in issues {
                rep.send(&i.id, "error", &e);
            }
            res.failed = row_count(issues);
            res.messages.push(e.clone());
            log(&tr!("注册表修复：{e}，什么都没删", e));
            return res;
        }
    };
    res.backup = dir.to_string_lossy().to_string();
    // checked again right before anything goes: a program reinstalled since the scan has its files
    // back, and its entries are no longer about something gone
    let still: HashSet<String> = find_all().into_iter().map(|i| i.id).collect();
    let mut done: Vec<RegIssue> = Vec::new();
    // rows (as the window shows them) with at least one value that could not be fixed
    let mut failed_rows = HashSet::new();
    // .reg files that must stay: every item whose delete was attempted (done or failed)
    let mut kept = 0usize;
    for (n, i) in issues.iter().enumerate() {
        if !still.contains(&i.id) {
            let msg = tr!("扫描之后情况变了（文件又出现了，或这一项已经不在了），没有改动");
            res.messages.push(tr!("{detail}：{msg}", detail = i.detail, msg));
            rep.send(&i.id, "error", &msg);
            failed_rows.insert(row_key(i));
            continue;
        }
        rep.send(&i.id, "clean", &tr!("正在备份并修复…"));
        let what = match i.value.as_deref() {
            None => tr!("键 {key}", key = i.key),
            Some("") => tr!("键 {key} 的默认值", key = i.key),
            Some(v) => tr!("键 {key} 的值 {v}", key = i.key, v),
        };
        let Some((hive, sub)) = split_key(&i.key) else {
            failed_rows.insert(row_key(i));
            res.messages.push(tr!("{detail}：键路径不对", detail = i.detail));
            log(&tr!("注册表修复失败：{what}：键路径不对", what));
            continue;
        };
        let fname = format!("{:04}_{}.reg", n + 1, i.category);
        let file = dir.join(&fname);
        let outcome = backup_and_delete(i, hive, &sub, &file);
        match outcome {
            Ok(()) => {
                kept += 1;
                done.push(RegIssue { file: fname.clone(), ..i.clone() });
                rep.send(&i.id, "done", &tr!("已修复（已备份）"));
                log(&tr!("注册表修复：已删除 {what}，备份 {fname}", what, fname));
            }
            Err((e, note)) => {
                failed_rows.insert(row_key(i));
                let mut msg = plain_error(&e, util::is_admin());
                if let Some(n) = note {
                    msg = tr!("{msg}。{note}", msg, note = crate::i18n::t(n));
                }
                res.messages.push(tr!("{detail}：{msg}", detail = i.detail, msg));
                rep.send(&i.id, "error", &msg);
                if note.is_some() {
                    // never delete the backup of something we tried to delete
                    kept += 1;
                    log(&tr!("注册表修复失败：{what}：{e}（备份 {fname} 已保留）", what, e, fname));
                } else {
                    let _ = fs::remove_file(&file);
                    log(&tr!("注册表修复失败：{what}：{e}（没有删除）", what, e));
                }
            }
        }
    }
    // counted per row, like the button that started it: MuiCache's two values of one program are one item
    res.failed = failed_rows.len();
    res.fixed = row_count(issues) - res.failed;
    let _ = util::write_atomic(&dir.join("index.json"), serde_json::to_string_pretty(&done).unwrap_or_default());
    if kept == 0 {
        // nothing was deleted, so there is nothing to restore
        let _ = fs::remove_dir_all(&dir);
        res.backup.clear();
    }
    log(&tr!("注册表修复：成功 {ok}，失败 {bad}，备份在 {path}", ok = res.fixed, bad = res.failed, path = res.backup));
    res
}

pub fn backups() -> Vec<Backup> {
    let mut v: Vec<Backup> = Vec::new();
    for (root, _) in backup_roots() {
        let Ok(rd) = fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let count = backup_rows(&p).unwrap_or_else(|| {
                fs::read_dir(&p)
                    .map(|r| r.flatten().filter(|f| f.path().extension().map(|x| x == "reg").unwrap_or(false)).count())
                    .unwrap_or(0)
            });
            // 20261212_101530 (older backups) or 20261212_101530_123[_n]
            let created = name
                .get(..15)
                .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y%m%d_%H%M%S").ok())
                .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| name.clone());
            // the same name in both folders: the first (admin-only) one is the one restored
            if v.iter().any(|b| b.name == name) {
                continue;
            }
            v.push(Backup { name, created, count, path: p.to_string_lossy().to_string() });
        }
    }
    v.sort_by(|a, b| b.name.cmp(&a.name));
    v
}

pub fn restore(name: &str) -> Result<String, String> {
    if name.contains("..") || name.contains('\\') || name.contains('/') {
        return Err(tr!("备份名不对"));
    }
    let (dir, own_rights) = backup_roots()
        .into_iter()
        .map(|(root, own)| (root.join(name), own))
        .find(|(d, _)| d.is_dir())
        .ok_or_else(|| tr!("找不到这个备份"))?;
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|_| tr!("找不到这个备份"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "reg").unwrap_or(false))
        .collect();
    files.sort();
    let (mut ok, mut bad) = (0, 0);
    let mut services = false;
    let mut notes: Vec<String> = Vec::new();
    // rows whose backup file is gone (deleted or lost since): they can't come back, which counts as
    // failed, not as restored (0.8.18 review: a one-row backup without its .reg said "已还原 1 项")
    let lost = lost_rows(&dir, &files);
    if lost > 0 {
        bad += lost;
        notes.push(tr!("{n} 项的备份文件不见了，没法还原", n = lost));
    }
    let elevated = own_rights && util::is_admin();
    // a key held back because of its program's folder
    let mut held = false;
    // what Windows said to the first import that failed
    let mut why = String::new();
    for original in &files {
        // a backup of an older version may hold strings `reg import` drops without a word: a mended
        // copy beside it is imported instead. Not in a folder a normal-rights program can write
        // (elevated, `own_rights` false): the rest is imported and the row counts as failed
        let mut copy = None;
        // the strings stay out: why no copy could be made (empty: not in that folder)
        let mut short: Option<String> = None;
        if let Some(t) = crate::leftovers::read_task_xml(original).and_then(|t| mend_strings(&t)) {
            let p = original.with_extension("mended");
            match own_rights.then(|| write_reg_text(&p, &t)) {
                Some(Ok(())) => copy = Some(TempFile(p)),
                Some(Err(e)) => short = Some(e),
                None => short = Some(String::new()),
            }
        }
        let f: &Path = copy.as_ref().map_or(original, |c| &c.0);
        let fs_ = f.to_string_lossy().to_string();
        // a service the elevated app imports runs its ImagePath as SYSTEM, and HKLM's COM servers,
        // type libraries and App Paths are what elevated programs load and start: only when that
        // program's folder is there and only administrators can change it (leftovers.rs
        // `admin_folder`); the folder may be in the Recycle Bin, where it could be put back with
        // other files in it
        if elevated {
            let risky: Vec<crate::leftovers::RegProgram> = crate::leftovers::programs_in_reg(f).into_iter().filter(|p| !crate::leftovers::reg_program_safe(p)).collect();
            if !risky.is_empty() {
                bad += 1;
                // one note per key: App Paths names its program and its Path folders
                let mut seen = std::collections::HashSet::new();
                for p in risky {
                    if !seen.insert(p.name.to_lowercase()) {
                        continue;
                    }
                    let (name, image) = (p.name, p.program);
                    notes.push(if p.kind == "service" {
                        tr!("服务 {name} 没有还原：它的程序 {image} 所在的文件夹已经不在了，或者普通程序也能改，用管理员权限把它建回去会让放到那里的任何程序以系统权限运行", name, image)
                    } else {
                        tr!("注册表项 {key} 没有还原：它指向的 {program} 所在的文件夹已经不在了，或者普通程序也能改，用管理员权限把它建回去会让有管理员权限的程序加载或启动放到那里的任何程序", key = name, program = image)
                    });
                }
                held = true;
                continue;
            }
        }
        let o = if own_rights {
            util::run("reg.exe", &["import", &fs_], Duration::from_secs(60))
        } else {
            // a backup in the user's own folder, which any normal-rights program can change: it is
            // imported with that user's normal rights, never elevated (HKLM keys can't come back then)
            crate::elevation::run_as_user("reg.exe", &["import".to_string(), fs_.clone()], Duration::from_secs(60))
        };
        match o {
            Ok(o) if o.ok() && short.is_none() => {
                ok += 1;
                services |= crate::leftovers::programs_in_reg(f).iter().any(|p| p.kind == "service");
            }
            o => {
                bad += 1;
                let said = match (o, short) {
                    // Windows says all is well, but the broken strings are missing
                    (Ok(o), Some(e)) if o.ok() => e,
                    (o, _) => o.map_or_else(|e| e, |o| format!("{} {}", o.stdout.trim(), o.stderr.trim()).trim().to_string()),
                };
                log(&format!("reg import {fs_}: {}", if said.is_empty() { "strings with a line break left out" } else { &said }));
                if why.is_empty() {
                    why = said;
                }
            }
        }
    }
    // scheduled tasks the 卸载残留 cleanup exported before deleting them (leftovers.rs)
    let (tok, tbad, tnotes) = crate::leftovers::restore_tasks(&dir, own_rights);
    ok += tok;
    bad += tbad;
    held |= !tnotes.is_empty();
    notes.extend(tnotes);
    if held {
        notes.push(tr!("如果那个文件夹在回收站里，先把它还原回去，再在这里还原一次。"));
    }
    log(&tr!("注册表还原 {name}：成功 {ok}，失败 {bad}", name, ok, bad));
    for n in &notes {
        log(n);
    }
    // Windows' service manager reads the Services key only when Windows starts
    let restart = tr!("还原的服务要重启电脑后才会出现，重启前没法启动它。");
    let with_restart = |text: String| if services { tr!("{done}。{note}", done = text, note = restart) } else { text };
    if bad == 0 {
        Ok(with_restart(tr!("已还原 {n} 项", n = backup_rows(&dir).unwrap_or(ok))))
    } else if !notes.is_empty() {
        // the reasons first, then what holds for the services that did come back
        if services {
            notes.push(restart.clone());
        }
        Err(tr!("还原了 {ok} 项，{bad} 项没有还原。{notes}", ok, bad, notes = notes.join(" ")))
    } else if !own_rights {
        Err(with_restart(tr!("还原了 {ok} 项，{bad} 项失败：这个备份放在普通程序也能改的文件夹里（旧版本或普通权限时做的），为了安全只用普通权限还原，HKLM 的项还原不了", ok, bad)))
    } else if !elevated {
        Err(with_restart(tr!("还原了 {ok} 项，{bad} 项失败（HKLM 的项需要管理员权限）", ok, bad)))
    } else {
        let done = tr!("还原了 {ok} 项，{bad} 项失败", ok, bad);
        let why = why.trim_end_matches(['.', '。']); // i18n-ignore
        Err(with_restart(if why.is_empty() { done } else { tr!("{name}：{e}", name = done, e = why) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_entries_are_marked() {
        let one = |key: &str| issue("mui_cache", key.into(), None, key.into(), String::new());
        let s = Settings { ignored_registry: vec![one("b").id, "gone since then".into()], ..Settings::default() };
        let got: Vec<_> = marked(vec![one("c"), one("b"), one("a"), one("a")], &s).into_iter().map(|i| (i.key, i.ignored)).collect();
        assert_eq!(got, [("a".to_string(), false), ("b".into(), true), ("c".into(), false)]);
        // a backup's list doesn't mention it
        assert!(!serde_json::to_string(&one("a")).unwrap().contains("ignored"));
    }

    #[test]
    fn an_administrator_is_not_asked_for_admin_rights() {
        for e in ["打不开上级键：Access is denied. (os error 5)", "打不开上级键：拒绝访问。 (os error 5)"] {
            assert_eq!(plain_error(e, false), tr!("需要管理员权限"));
            let m = plain_error(e, true);
            assert!(m.contains(e) && m != tr!("需要管理员权限"), "{m}");
        }
        assert_eq!(plain_error("读不到值", true), "读不到值");
        assert_eq!(plain_error("读不到值", false), "读不到值");
    }

    /// Read-only: which HKLM keys of the kinds the registry and uninstall pages delete the check
    /// before an elevated delete would refuse (others may change them, or a link is in them).
    /// cargo test --lib live_safe_to_delete -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_safe_to_delete() {
        let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
        for parent in [
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
            r"SOFTWARE",
            r"SOFTWARE\WOW6432Node",
            r"SOFTWARE\Classes\CLSID",
        ] {
            let Ok(k) = hk.open_subkey(parent) else { continue };
            let names = util::sub_keys(&k);
            let refused: Vec<&String> = names.iter().filter(|n| super::check_keys(&format!(r"HKEY_LOCAL_MACHINE\{parent}\{n}"), true).is_err()).collect();
            println!("{parent}: {} keys, {} refused", names.len(), refused.len());
            for n in refused.iter().take(15) {
                println!("   {n}");
            }
        }
        // HKEY_CURRENT_USER\Software\Classes is a link to HKEY_USERS\<SID>_Classes: the keys the
        // registry page and the uninstall leftovers delete there are checked in that hive
        for key in [
            r"HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache",
            r"HKEY_CURRENT_USER\Software\Classes\Applications",
            r"HKEY_CURRENT_USER\Software\Classes\CLSID",
        ] {
            let real = super::real_key(key);
            println!("{key}\n   -> {real}: {:?} (through the link: {:?})", super::check_keys(&real, false), super::check_keys(key, false));
        }
    }

    /// An import Windows refuses: with administrator rights the message gives Windows' words, not
    /// "needs administrator rights".
    #[test]
    fn a_refused_import_says_why() {
        let dir = new_backup_dir().unwrap();
        fs::write(dir.join("0001_x.reg"), "not a registry script").unwrap();
        let e = restore(&dir.file_name().unwrap().to_string_lossy()).unwrap_err();
        let _ = fs::remove_dir_all(&dir);
        assert!(e.starts_with("还原了 0 项，1 项失败"), "{e}");
        assert_eq!(e.contains("HKLM"), !util::is_admin(), "{e}");
        println!("{e}");
    }

    /// The check before an elevated delete: real HKLM keys pass, a link in a tree (made volatile in
    /// HKCU and deleted again) is refused.
    #[test]
    fn keys_with_links_are_not_deleted() {
        use windows::Win32::System::Registry::*;
        use windows::core::{HSTRING, w};
        assert!(super::check_keys(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Run", false).is_ok());
        assert!(super::check_keys(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", false).is_ok());
        let top = format!(r"Software\RigWiseLinkTest{}", std::process::id());
        let create = |parent: HKEY, name: &str, opts: REG_OPEN_CREATE_OPTIONS| {
            let mut h = HKEY::default();
            let r = unsafe { RegCreateKeyExW(parent, &HSTRING::from(name), None, None, opts | REG_OPTION_VOLATILE, KEY_ALL_ACCESS | KEY_CREATE_LINK, None, &mut h, None) };
            assert!(r.is_ok(), "create {name}: {r:?}");
            h
        };
        let t = create(HKEY_CURRENT_USER, &top, REG_OPTION_NON_VOLATILE);
        let real = create(t, "Real", REG_OPTION_NON_VOLATILE);
        let a = create(t, "A", REG_OPTION_NON_VOLATILE);
        let link = create(a, "Link", REG_OPTION_CREATE_LINK);
        let nowhere = create(a, "Nowhere", REG_OPTION_CREATE_LINK);
        let point = |link: HKEY, to: &str| {
            let target: Vec<u8> = format!(r"\REGISTRY\USER\{}\{top}\{to}", crate::startup::current_sid()).encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            unsafe { RegSetValueExW(link, w!("SymbolicLinkValue"), None, REG_LINK, Some(&target)) }
        };
        let set = point(link, "Real").ok().and(point(nowhere, "Made").ok());
        let full = |p: &str| format!(r"HKEY_CURRENT_USER\{top}\{p}");
        let with_link = super::check_keys(&full("A"), true);
        let real_ok = super::check_keys(&full("Real"), true);
        let through = super::check_keys(&full(r"A\Link"), false);
        let opened = |p: &str| super::open_unlinked(&full(p), KEY_READ.0).map(|_| ()).map_err(|e| e.to_string());
        let (plain, planted, missing) = (opened("Real"), opened(r"A\Link"), opened(r"A\Nothing"));
        // a key to write in, made where there is none: never through a link, wherever it points
        let made = |name: &str| super::open_unlinked(&full("A"), (KEY_READ | KEY_CREATE_SUB_KEY).0).and_then(|a| super::unlinked_or_new(&a, name, (KEY_READ | KEY_SET_VALUE).0)).map(|(_, new)| new).map_err(|e| e.to_string());
        let made = [made("Link"), made("Nowhere")];
        let appeared = opened("Made").is_ok();
        // the link itself goes (NtDeleteKey on the link's own handle), then the rest
        #[link(name = "ntdll", kind = "raw-dylib")]
        unsafe extern "system" {
            fn NtDeleteKey(key: HKEY) -> i32;
        }
        let gone = unsafe { (NtDeleteKey(link), NtDeleteKey(nowhere)) };
        unsafe {
            let _ = RegCloseKey(link);
            let _ = RegCloseKey(nowhere);
            let _ = RegCloseKey(a);
            let _ = RegCloseKey(real);
            let _ = RegCloseKey(t);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(top.as_str()));
        }
        assert!(set.is_ok(), "{set:?}");
        assert_eq!(gone, (0, 0));
        assert!(with_link.is_err(), "{with_link:?}");
        assert!(through.is_err(), "{through:?}");
        assert!(real_ok.is_ok(), "{real_ok:?}");
        assert_eq!((plain, planted), (Ok(()), Err(super::linked().to_string())));
        assert!(missing.is_err_and(|e| e != super::linked().to_string()));
        assert_eq!(made, [Err(super::linked().to_string()), Err(super::linked().to_string())]);
        assert!(!appeared, "the link's target was made");
    }

    #[test]
    fn classes_link_is_resolved_to_its_hive() {
        let sid = "S-1-5-21-1-2-3-1001";
        let windows = |u: &str| Some(format!(r"\Registry\User\{u}_Classes"));
        let mui = r"HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
        assert_eq!(
            real_key_with(mui, sid, windows).as_deref(),
            Some(r"HKEY_USERS\S-1-5-21-1-2-3-1001_Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache")
        );
        assert_eq!(real_key_with(r"HKEY_CURRENT_USER\SOFTWARE\CLASSES\.mp3", sid, windows).as_deref(), Some(r"HKEY_USERS\S-1-5-21-1-2-3-1001_Classes\.mp3"));
        assert_eq!(real_key_with(r"HKEY_USERS\S-1-5-21-9\Software\Classes\quark", sid, windows).as_deref(), Some(r"HKEY_USERS\S-1-5-21-9_Classes\quark"));
        // not under the link
        assert_eq!(real_key_with(r"HKEY_CURRENT_USER\Software\ClassesX\a", sid, windows), None);
        assert_eq!(real_key_with(r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run", sid, windows), None);
        assert_eq!(real_key_with(r"HKEY_LOCAL_MACHINE\SOFTWARE\Classes\.mp3", sid, windows), None);
        assert_eq!(real_key_with(r"HKEY_USERS\S-1-5-21-9_Classes\quark", sid, windows), None);
        // a link pointing anywhere else, no link, no SID: left alone (and refused by the link check)
        assert_eq!(real_key_with(mui, sid, |_| Some(r"\REGISTRY\MACHINE\SYSTEM\CurrentControlSet\Services".into())), None);
        assert_eq!(real_key_with(mui, sid, |_| None), None);
        assert_eq!(real_key_with(mui, "", windows), None);
    }

    /// A value and a whole key under HKEY_CURRENT_USER\Software\Classes are deleted, in the elevated
    /// app too, and the backups bring them back.
    #[test]
    fn deletes_under_the_classes_link() {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let sub = format!(r"Software\Classes\RigWiseClassesTest{}", std::process::id());
        let (k, _) = hkcu.create_subkey(format!(r"{sub}\Child")).unwrap();
        k.set_value("Path", &r"C:\nowhere\x.exe").unwrap();
        let (top, _) = hkcu.create_subkey(&sub).unwrap();
        top.set_value(r"C:\nowhere\x.exe.FriendlyAppName", &"x").unwrap();
        let dir = std::env::temp_dir().join(format!("rigwise-classes-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let key = format!(r"HKEY_CURRENT_USER\{sub}");
        let resolved = real_key(&key);
        // Windows makes the link when it loads the user's classes hive at sign-in; a machine whose
        // test user has none (a build server's service account) keeps the key as it is
        let linked = KeyOnItself::open(windows::Win32::System::Registry::HKEY_CURRENT_USER, r"Software\Classes").is_some_and(|k| k.is_link());
        let value = issue("mui_cache", key.clone(), Some(r"C:\nowhere\x.exe.FriendlyAppName".into()), String::new(), String::new());
        let (vfile, kfile) = (dir.join("0001_value.reg"), dir.join("0002_key.reg"));
        let by_value = backup_and_delete(&value, HKEY_CURRENT_USER, &sub, &vfile);
        let value_gone = top.get_raw_value(r"C:\nowhere\x.exe.FriendlyAppName").is_err();
        drop(top);
        let whole = issue("applications", key.clone(), None, String::new(), String::new());
        let by_key = backup_and_delete(&whole, HKEY_CURRENT_USER, &sub, &kfile);
        let key_gone = hkcu.open_subkey(&sub).is_err();
        let header = fs::read(&vfile).map(|b| String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())).unwrap_or_default();
        let imported = [&kfile, &vfile].iter().all(|f| util::run("reg.exe", &["import", &f.to_string_lossy()], Duration::from_secs(60)).map(|o| o.ok()).unwrap_or(false));
        let back_value: Result<String, _> = hkcu.open_subkey(&sub).and_then(|k| k.get_value(r"C:\nowhere\x.exe.FriendlyAppName"));
        let back_child: Result<String, _> = hkcu.open_subkey(format!(r"{sub}\Child")).and_then(|k| k.get_value("Path"));
        let _ = hkcu.delete_subkey_all(&sub);
        let _ = fs::remove_dir_all(&dir);
        eprintln!("resolved {resolved}");
        assert!(by_value.is_ok(), "{by_value:?}");
        assert!(by_key.is_ok(), "{by_key:?}");
        assert!(value_gone && key_gone);
        if linked {
            assert!(resolved.starts_with(r"HKEY_USERS\S-1-5-") && resolved.contains(r"_Classes\RigWiseClassesTest"), "{resolved}");
        } else {
            assert_eq!(resolved, key);
        }
        assert!(header.contains(&format!("[{resolved}]")), "{header}");
        assert!(imported);
        assert_eq!(back_value.unwrap(), "x");
        assert_eq!(back_child.unwrap(), r"C:\nowhere\x.exe");
    }

    /// Everything a key can hold comes back from its backup byte for byte: `reg export` lost strings
    /// with a line break and cut those with a NUL, and `reg import` said all was well.
    #[test]
    fn whole_key_backup_brings_every_value_back() {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER as HKCU, REG_VALUE_TYPE, RegSetValueExW};
        let u = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let values: Vec<(&str, u32, Vec<u8>)> = vec![
            ("BN", 1, u("\n\0")),
            ("BK", 1, u("SE5E=\n\0")),
            ("crlf", 1, u("a\r\nb\0")),
            ("cr", 1, u("a\rb\0")),
            ("nul inside", 1, u("a\0b\0")),
            ("two nul", 1, u("ab\0\0")),
            ("surrogate", 1, vec![0x3D, 0xD8, b'x', 0, 0, 0]),
            ("", 1, u("the default\0")),
            ("@", 1, u("a value named @\0")),
            ("quo\"te\\", 1, u("C:\\a \"b\"\\\0")),
            ("tab 中文", 1, u("a\t中文😀; [x]\0")),
            ("empty", 1, u("\0")),
            ("expand", 2, u("%TEMP%\r\nq\0")),
            ("multi", 7, u("x\ny\0z\0\0")),
            ("dword", 4, vec![1, 2, 3, 4]),
            ("short dword", 4, vec![1, 2]),
            ("qword", 11, vec![9; 8]),
            ("none", 0, vec![1]),
            ("no bytes", 3, vec![]),
            ("big", 3, (0..150_000u32).map(|i| i as u8).collect()),
            ("big text", 1, u(&("line\n".repeat(20_000) + "\0"))),
            ("odd type", 0x0700_0001, vec![7, 7]),
        ];
        let sub = format!(r"Software\RigWiseWholeKeyTest{}", std::process::id());
        let key = format!(r"HKEY_CURRENT_USER\{sub}");
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for p in [sub.clone(), format!(r"{sub}\Child [1]\Deep")] {
            let (k, _) = hkcu.create_subkey(p).unwrap();
            for (name, ty, bytes) in &values {
                let h = windows::Win32::System::Registry::HKEY(k.raw_handle() as *mut _);
                unsafe { RegSetValueExW(h, &windows::core::HSTRING::from(*name), None, REG_VALUE_TYPE(*ty), Some(bytes)) }.ok().unwrap();
            }
        }
        let dump = || {
            let mut s = String::new();
            KeyOnItself::open(HKCU, &sub).and_then(|k| k.dump(&key, &mut s)).map(|_| s)
        };
        let before = dump().unwrap();
        let file = std::env::temp_dir().join(format!("rigwise-backup-{}.reg", std::process::id()));
        let saved = export_key(&key, &file);
        hkcu.delete_subkey_all(&sub).unwrap();
        let imported = util::run("reg.exe", &["import", &file.to_string_lossy()], Duration::from_secs(60)).unwrap().ok();
        let after = dump();
        // a name that can't be written down: no backup, so nothing gets deleted
        let (k, _) = hkcu.create_subkey(&sub).unwrap();
        k.set_value("two\nlines", &"x").unwrap();
        let refused = export_key(&key, &file);
        let _ = hkcu.delete_subkey_all(&sub);
        let _ = fs::remove_file(&file);
        assert!(saved.is_ok() && imported);
        let (before, after) = (before.lines().map(str::to_string).collect::<Vec<_>>(), after.unwrap_or_default().lines().map(str::to_string).collect::<Vec<_>>());
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b.get(..200.min(b.len())), a.get(..200.min(a.len())));
        }
        assert!(before == after, "{} / {} lines", before.len(), after.len());
        assert!(refused.is_err());
    }

    /// An old backup with a broken string goes the whole way: `restore` brings the string back and
    /// leaves no copy behind; when the copy can't be written the row counts as failed, for that reason.
    #[test]
    fn an_older_backup_is_restored_whole() {
        let sub = format!(r"Software\RigWiseMendTest{}", std::process::id());
        let dir = new_backup_dir().unwrap();
        let text = format!("Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\{}]\r\n\"BK\"=\"SE=\r\n\"\r\n\"x\"=\"y\"\r\n\r\n", sub);
        write_reg_text(&dir.join("0001_x.reg"), &text).unwrap();
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let read = |v: &str| hkcu.open_subkey(&sub).and_then(|k| k.get_value::<String, _>(v)).ok();
        // a folder where the copy belongs
        fs::create_dir(dir.join("0001_x.mended")).unwrap();
        let failed = restore(&name);
        let without = (read("BK"), read("x"));
        fs::remove_dir(dir.join("0001_x.mended")).unwrap();
        let done = restore(&name);
        let with = (read("BK"), read("x"));
        let left = fs::read_dir(&dir).unwrap().count();
        let _ = hkcu.delete_subkey_all(&sub);
        let _ = fs::remove_dir_all(&dir);
        let e = failed.unwrap_err();
        assert!(e.starts_with("还原了 0 项，1 项失败"), "{e}");
        println!("{e}");
        assert_eq!(without, (None, Some("y".into())));
        assert_eq!(done, Ok("已还原 1 项".into()));
        assert_eq!(with, (Some("SE=\n".into()), Some("y".into())));
        assert_eq!(left, 1, "the mended copy is gone again");
    }

    /// The backup 0.8.27 made of CCleaner's key with `reg export` (7700X, 2026-12-22, key shortened).
    #[test]
    fn strings_an_older_backup_broke_are_mended() {
        let old = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Piriform]\r\n\"BN\"=\"\r\n\"\r\n\"BK\"=\"SE=\r\n\"\r\n@=\"a\r\r\nb \\\"q\\\" \\\\\"\r\n\"plain\"=\"C:\\\\x\"\r\n\"n\"=dword:00000001\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Piriform\\Products]\r\n\r\n";
        let hex = |s: &str| hex_bytes(&s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
        let want = format!(
            "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Piriform]\r\n\"BN\"=hex(1):{}\r\n\"BK\"=hex(1):{}\r\n@=hex(1):{}\r\n\"plain\"=\"C:\\\\x\"\r\n\"n\"=dword:00000001\r\n\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Piriform\\Products]\r\n\r\n",
            hex("\n"),
            hex("SE=\n"),
            hex("a\r\nb \"q\" \\")
        );
        assert_eq!(mend_strings(old).as_deref(), Some(want.as_str()));
        // nothing broken, or a file cut short: left as it is
        assert_eq!(mend_strings(&want), None);
        assert_eq!(mend_strings("[HKEY_CURRENT_USER\\x]\r\n\"a\"=\"never closed\r\n"), None);
    }

    #[test]
    fn rows_like_the_window() {
        let mui = r"HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache";
        let a = |v: &str, missing: &str| issue("muicache", mui.into(), Some(v.into()), String::new(), missing.into());
        let list = vec![
            a(r"C:\Old\a.exe.FriendlyAppName", r"C:\Old\a.exe"),
            a(r"C:\Old\a.exe.ApplicationCompany", r"c:\old\A.exe"),
            a(r"C:\Old\b.exe.FriendlyAppName", r"C:\Old\b.exe"),
        ];
        // the two values of a.exe are one row, as in the window and on the button
        assert_eq!(row_count(&list), 2);
        let dir = std::env::temp_dir().join(format!("rigwise-rows-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(backup_rows(&dir), None);
        fs::write(dir.join("index.json"), serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(backup_rows(&dir), Some(2));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A row whose backup file is gone counts as lost (not restored); an old index without file
    /// names counts as lost only when the backup holds no .reg at all; tasks are left to their own
    /// count; a file name with a path in it is no file of this backup.
    #[test]
    fn missing_backup_files_count_as_lost() {
        let dir = std::env::temp_dir().join(format!("rigwise-lost-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let row = |key: &str, file: &str, cat: &str| RegIssue { file: file.into(), ..issue(cat, key.into(), None, String::new(), String::new()) };
        let write = |rows: &[RegIssue]| fs::write(dir.join("index.json"), serde_json::to_string(rows).unwrap()).unwrap();
        // no index: nothing to compare
        assert_eq!(lost_rows(&dir, &[]), 0);
        // new index: one file there, one gone, one task, one with a path
        fs::write(dir.join("0001_a.reg"), b"x").unwrap();
        write(&[row(r"HKEY_CURRENT_USER\A", "0001_a.reg", "applications"), row(r"HKEY_CURRENT_USER\B", "0002_a.reg", "applications"), row("\\T", "0003_task.xml", "leftover_task"), row(r"HKEY_CURRENT_USER\C", r"..\0001_a.reg", "applications")]);
        assert_eq!(lost_rows(&dir, &[dir.join("0001_a.reg")]), 2);
        // old index without names: lost only when no .reg is left
        write(&[row(r"HKEY_CURRENT_USER\A", "", "applications"), row(r"HKEY_CURRENT_USER\B", "", "applications")]);
        assert_eq!(lost_rows(&dir, &[dir.join("0001_a.reg")]), 0);
        assert_eq!(lost_rows(&dir, &[]), 2);
        // the old index format (no "file") still reads
        fs::write(dir.join("index.json"), r#"[{"id":"1","category":"applications","category_name":"","key":"HKEY_CURRENT_USER\\A","value":null,"detail":"","missing":""}]"#).unwrap();
        assert_eq!(lost_rows(&dir, &[]), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn program_parsing() {
        assert_eq!(program_of(r#""C:\Program Files\App\a.exe" -min"#).as_deref(), Some(r"C:\Program Files\App\a.exe"));
        assert_eq!(program_of(r"C:\Program Files\App\a.exe -min").as_deref(), Some(r"C:\Program Files\App\a.exe"));
        assert_eq!(program_of(r"C:\Windows\system32\rundll32.exe C:\Foo\bar.dll,Entry").as_deref(), Some(r"C:\Foo\bar.dll"));
        assert_eq!(program_of(r#"rundll32.exe "C:\Foo Bar\x.dll",Run"#).as_deref(), Some(r"C:\Foo Bar\x.dll"));
        assert_eq!(program_of("MsiExec.exe /X{1234}"), None);
        assert_eq!(program_of("ctfmon.exe"), None);
        assert_eq!(program_of("some thing without extension"), None);
        // without quotes the program's name may go on after a folder that ends like a file
        let ends = |c: &str| program_ends(c).into_iter().map(|e| c[..e].to_string()).collect::<Vec<_>>();
        assert_eq!(ends(r"C:\Program Files\Node.js Tools\tray.exe -min"), [r"C:\Program Files\Node.js", r"C:\Program Files\Node.js Tools\tray.exe"]);
        assert_eq!(ends(r"C:\App\a.exe C:\other\b.exe"), [r"C:\App\a.exe"]);
        assert_eq!(ends(r#"C:\App\a.exe "D:\x.dll""#), [r"C:\App\a.exe"]);
        assert_eq!(programs_of(r#""C:\Program Files\Foo\foo" -min"#), [r"C:\Program Files\Foo\foo", r"C:\Program Files\Foo\foo.exe"]);
    }

    /// Windows starts all three, so none of them is a dead entry.
    #[test]
    fn a_startup_entry_that_runs_is_not_gone() {
        let dir = std::env::temp_dir().join(format!("rigwise-cmd-{}", std::process::id()));
        let app = dir.join("Node.js Tools");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("tray.exe"), b"x").unwrap();
        let d = dir.to_string_lossy().to_string();
        for cmd in [format!(r"{d}\Node.js Tools\tray.exe -min"), format!(r#""{d}\Node.js Tools\tray" -min"#), format!(r"{d}\Node.js Tools\tray.exe C:\gone\y.exe")] {
            assert!(matches!(check_command(&cmd, false), PathState::Exists), "{cmd}");
            assert_eq!(program_of(&cmd), Some(format!(r"{d}\Node.js Tools\tray.exe")));
        }
        for cmd in [format!(r"{d}\Node.js Tools\gone.exe -min"), format!(r#""{d}\Node.js Tools\gone" -min"#), format!(r"{d}\gone.exe {d}\Node.js Tools\tray.exe")] {
            assert!(matches!(check_command(&cmd, false), PathState::Missing(_)), "{cmd}");
        }
        // the same with forward slashes; a switch stays a switch
        let d = d.replace('\\', "/");
        for cmd in [format!("{d}/Node.js Tools/tray.exe /min"), format!(r#""{d}/Node.js Tools/tray.exe" /min /D=C:/gone"#), format!(r"{d}/Node.js Tools\tray.exe"), format!("rundll32.exe {d}/Node.js Tools/tray.exe,Run")] {
            assert!(matches!(check_command(&cmd, false), PathState::Exists), "{cmd}");
        }
        for cmd in [format!("{d}/Node.js Tools/gone.exe /min"), format!(r#""{d}/Node.js Tools/gone.exe" /min"#), format!("rundll32.exe {d}/gone.dll,Run")] {
            assert!(matches!(check_command(&cmd, false), PathState::Missing(m) if !m.contains('/')), "{cmd}");
        }
        for cmd in ["steam://uninstall/570", "https://example.com/a.exe", "//server/share/a.exe /S", "/S", "a/b.exe", "cmd.exe /c C:/gone/a.exe"] {
            assert!(matches!(check_command(cmd, false), PathState::Unknown), "{cmd}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_own_app_paths_stay() {
        let w = r"C:\WINDOWS";
        assert!(windows_own(r"C:\WINDOWS\SystemApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\ShellMcpServers.Packaging.exe", w));
        assert!(windows_own(r"c:\windows\system32\foo.exe", w));
        assert!(!windows_own(r"C:\Windows\Temp\setup\x.exe", w));
        assert!(!windows_own(r"C:\WindowsApps\x.exe", w));
        assert!(!windows_own(r"C:\Program Files\App\a.exe", w));
    }

    /// Why `scan_app_paths` reads HKLM once: both names lead to the same entries.
    #[test]
    fn app_paths_is_one_key_for_both_views() {
        let names = |p: &str| {
            let mut v: Vec<String> = open(HKEY_LOCAL_MACHINE, p).map(|k| util::sub_keys(&k)).unwrap_or_default();
            v.sort();
            v
        };
        let main = names(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");
        assert!(!main.is_empty());
        assert_eq!(main, names(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths"));
    }

    #[test]
    fn existing_and_missing_paths() {
        assert!(matches!(check_path(r"%WINDIR%\explorer.exe", false), PathState::Exists));
        assert!(matches!(check_path(r"C:\Definitely\Not\Here\x.exe", false), PathState::Missing(_)));
        assert!(matches!(check_path(r"\\server\share\x.exe", false), PathState::Unknown));
        assert!(matches!(check_path(r"%NOPE_VAR%\x.exe", false), PathState::Unknown));
        assert!(matches!(check_path("C:/Windows/explorer.exe", false), PathState::Exists));
        assert!(matches!(check_path("C:/Windows/", false), PathState::Exists));
        assert!(matches!(check_path("C:/Definitely/Not/Here/", false), PathState::Missing(m) if m == r"C:\Definitely\Not\Here"));
        assert!(matches!(check_path("//server/share/x.exe", false), PathState::Unknown));
        assert!(matches!(check_path("C:/Windows/system32/ntdll.dll", true), PathState::Exists));
        // 32-bit view: system32 maps to SysWOW64
        assert!(matches!(check_path(r"C:\Windows\system32\ntdll.dll", true), PathState::Exists));
    }

    #[test]
    fn reg_value_lines() {
        let v = RegValue { bytes: vec![1u8, 0, 0, 0].into(), vtype: REG_DWORD };
        assert_eq!(reg_line("Count", &v), "\"Count\"=dword:00000001");
        let s = RegValue { bytes: "a\\b\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>().into(), vtype: REG_SZ };
        assert_eq!(reg_line("", &s), "@=hex(1):61,00,5c,00,62,00,00,00");
    }

    /// Read a `"name"=...` line back into (type, bytes), the way `reg import` reads it.
    fn parse_value_line(line: &str) -> (u32, Vec<u8>) {
        let (_, rhs) = line.split_once('=').unwrap();
        if let Some(d) = rhs.strip_prefix("dword:") {
            return (4, u32::from_str_radix(d, 16).unwrap().to_le_bytes().to_vec());
        }
        let (t, hex) = match rhs.strip_prefix("hex:") {
            Some(h) => (3, h),
            None => {
                let (t, h) = rhs.strip_prefix("hex(").unwrap().split_once("):").unwrap();
                (u32::from_str_radix(t, 16).unwrap(), h)
            }
        };
        let bytes = if hex.is_empty() { vec![] } else { hex.split(',').map(|x| u8::from_str_radix(x, 16).unwrap()).collect() };
        (t, bytes)
    }

    #[test]
    fn reg_sz_with_newline_round_trips() {
        let text = "line one\r\nline two\n\"quoted\" \\ back";
        let raw: Vec<u8> = text.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
        let line = reg_line("Multi\"Line", &RegValue { bytes: raw.clone().into(), vtype: REG_SZ });
        assert!(!line.contains('\r') && !line.contains('\n') && !line.contains('\0'));
        // write the backup file exactly the way fix() does, read it back, decode the value
        let path = std::env::temp_dir().join(format!("ku_regtest_{}.reg", std::process::id()));
        write_reg_file(&path, &format!("[HKEY_CURRENT_USER\\Software\\RigWiseTest]\r\n{line}\r\n")).unwrap();
        let bytes = fs::read(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(&bytes[..2], &[0xFF, 0xFE]);
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let content = String::from_utf16(&units).unwrap();
        let lines: Vec<&str> = content.split("\r\n").collect();
        assert_eq!(lines[0], "Windows Registry Editor Version 5.00");
        assert_eq!(lines[2], "[HKEY_CURRENT_USER\\Software\\RigWiseTest]");
        assert!(lines[3].starts_with("\"Multi\\\"Line\"=hex(1):"));
        assert_eq!(parse_value_line(lines[3]), (1, raw.clone()));
        let back: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16(&back[..back.len() - 1]).unwrap(), text);

        // a lone surrogate survives byte for byte
        let lone = vec![0x41u8, 0x00, 0x00, 0xD8, 0x00, 0x00];
        assert_eq!(parse_value_line(&reg_line("x", &RegValue { bytes: lone.clone().into(), vtype: REG_SZ })).1, lone);
        // a value stored without its terminating NUL gets one
        let unterminated = raw[..raw.len() - 2].to_vec();
        let (_, b) = parse_value_line(&reg_line("x", &RegValue { bytes: unterminated.clone().into(), vtype: REG_SZ }));
        assert_eq!(b, raw);
    }

    /// Read-only: what the 注册表清理 page would list on this PC, per category, with the missing
    /// path that makes each entry dead (cargo test --lib live_registry_scan -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_registry_scan() {
        let t = std::time::Instant::now();
        let issues = scan(&Settings::default());
        println!("{} issues in {} ms", issues.len(), t.elapsed().as_millis());
        for (cat, _) in CATEGORIES {
            let mine: Vec<&RegIssue> = issues.iter().filter(|i| i.category == *cat).collect();
            if mine.is_empty() {
                continue;
            }
            println!("== {cat}: {}", mine.len());
            for i in mine {
                println!("  {} | {} | {} | missing {}", i.key, i.value.as_deref().unwrap_or("(key)"), i.detail, i.missing);
            }
        }
    }

    /// Real round trip through `reg import`, the way 还原 works: a throwaway key under HKCU only.
    #[test]
    #[ignore]
    fn live_reg_import_hex1() {
        let path = r"Software\RigWiseTest";
        let hkcu = RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let (k, _) = hkcu.create_subkey(path).unwrap();
        let text = "line one\r\nline two \"quoted\" \\ 中文";
        k.set_value("Multi\"Line", &text).unwrap();
        let orig = k.get_raw_value("Multi\"Line").unwrap();
        let line = reg_line("Multi\"Line", &orig);
        let file = std::env::temp_dir().join(format!("rigwise_import_{}.reg", std::process::id()));
        write_reg_file(&file, &format!("[HKEY_CURRENT_USER\\{path}]\r\n{line}\r\n")).unwrap();
        k.delete_value("Multi\"Line").unwrap();
        let out = std::process::Command::new("reg").arg("import").arg(&file).output().unwrap();
        let _ = fs::remove_file(&file);
        let back = k.get_raw_value("Multi\"Line");
        let _ = hkcu.delete_subkey_all(path);
        println!("reg import exit={:?} {}", out.status.code(), String::from_utf8_lossy(&out.stderr).trim());
        let back = back.expect("value not restored by reg import");
        assert_eq!(back.vtype, REG_SZ);
        assert_eq!(back.bytes, orig.bytes);
        println!("hex(1) REG_SZ restored byte for byte ({} bytes)", back.bytes.len());
    }

    #[test]
    fn removed_categories_stay_removed() {
        for gone in ["shared_dlls", "installer_folders"] {
            assert!(CATEGORIES.iter().all(|(k, _)| *k != gone));
        }
    }
}
