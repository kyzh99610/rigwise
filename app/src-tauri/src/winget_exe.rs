//! Which winget the elevated app starts. winget is an App Execution Alias in
//! `%LOCALAPPDATA%\Microsoft\WindowsApps`, found through the user's PATH: any program of the user may
//! replace that file, or put a folder of its own earlier into the user's PATH, and an elevated
//! RigWise that starts "winget" by name would then run that program with its own rights.
//!
//! So the elevated app reads the alias (a reparse point naming the package and the exe it stands for),
//! accepts it only when it stands for `winget.exe` in Microsoft's App Installer package under
//! `Program Files\WindowsApps`, where nobody but Windows may write, and starts a copy of that alias in
//! its own admin-only folder, which can't be swapped between the check and the start. Started through
//! an alias, winget has its package identity and with it the same sources and settings as always.
//! Should Windows not start the copy, the exe itself is started. With normal rights the name does:
//! nothing is gained by replacing it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::util;

const FAMILY: &str = "Microsoft.DesktopAppInstaller_8wekyb3d8bbwe";
const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
/// MAXIMUM_REPARSE_DATA_BUFFER_SIZE
const MAX_REPARSE: usize = 16 * 1024;

fn no_winget() -> String {
    tr!("这台电脑上没有 winget。请在 Microsoft Store 里安装或更新“应用安装程序 (App Installer)”。")
}

/// What to start for winget: the name with normal rights, a checked full path when elevated.
pub fn program() -> Result<PathBuf, String> {
    if !util::is_admin() {
        return Ok(PathBuf::from("winget"));
    }
    // the exe the alias stood for when it was checked, and what starts it
    static CHECKED: Mutex<Option<(String, PathBuf)>> = Mutex::new(None);
    let mut checked = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    let data = alias().ok_or_else(no_winget)?;
    let target = target_of(&data).filter(|t| is_app_installer(t, &util::env("ProgramFiles"))).ok_or_else(|| {
        util::log("winget: the alias doesn't stand for App Installer's winget.exe, not started");
        tr!("winget 的启动文件不是微软的“应用安装程序”装的那个，为了安全没有运行它。请在 Microsoft Store 里更新“应用安装程序 (App Installer)”")
    })?;
    // App Installer updates itself while RigWise runs: its folder then has a new name
    if let Some((_, p)) = checked.as_ref().filter(|(t, p)| *t == target && p.exists_as_is()) {
        return Ok(p.clone());
    }
    let copy = util::private_dir().and_then(|d| copy_alias(&d.join("winget"), &data).map_err(|e| util::log(&format!("winget: no copy of the alias: {e}"))).ok());
    let found = copy.into_iter().chain([PathBuf::from(&target)]).find(|p| starts(p)).ok_or_else(no_winget)?;
    util::log(&format!("winget: {} (for {target})", found.display()));
    *checked = Some((target, found.clone()));
    Ok(found)
}

trait AsIs {
    /// The entry itself exists: an alias can't be followed.
    fn exists_as_is(&self) -> bool;
}
impl AsIs for PathBuf {
    fn exists_as_is(&self) -> bool {
        std::fs::symlink_metadata(self).is_ok()
    }
}

fn starts(p: &Path) -> bool {
    let o = util::run(&p.to_string_lossy(), &["--version"], Duration::from_secs(30));
    let ok = o.as_ref().is_ok_and(|o| o.ok() && !o.stdout.trim().is_empty());
    if !ok {
        util::log(&format!("winget: {} didn't start: {}", p.display(), o.map(|o| format!("{:?} {}{}", o.code, o.stdout, o.stderr)).unwrap_or_else(|e| e)));
    }
    ok
}

/// The reparse data of the user's own winget alias. The folder is Windows' own answer, not
/// %LOCALAPPDATA%, which the user's environment can point elsewhere.
fn alias() -> Option<Vec<u8>> {
    let local = util::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData)?;
    read_reparse(&local.join(r"Microsoft\WindowsApps\winget.exe"))
}

fn open_itself(p: &Path, write: bool) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    std::fs::OpenOptions::new().read(true).write(write).create(write).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p)
}

fn read_reparse(p: &Path) -> Option<Vec<u8>> {
    use std::os::windows::io::AsRawHandle;
    let f = open_itself(p, false).ok()?;
    let mut buf = vec![0u8; MAX_REPARSE];
    let mut n = 0u32;
    unsafe {
        windows::Win32::System::IO::DeviceIoControl(
            windows::Win32::Foundation::HANDLE(f.as_raw_handle()),
            FSCTL_GET_REPARSE_POINT,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut n),
            None,
        )
    }
    .ok()?;
    buf.truncate(n as usize);
    Some(buf)
}

/// REPARSE_DATA_BUFFER: tag, data length (u16), reserved (u16), then for an app alias a version (u32)
/// and its texts, each ending with a zero: package family, application id, exe, type. The exe, when
/// the family is App Installer's.
fn target_of(data: &[u8]) -> Option<String> {
    let u32_at = |i: usize| data.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if u32_at(0)? != IO_REPARSE_TAG_APPEXECLINK {
        return None;
    }
    let len = u16::from_le_bytes([*data.get(4)?, *data.get(5)?]) as usize;
    let text: Vec<u16> = data.get(12..(8 + len).min(data.len()))?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let parts: Vec<String> = text.split(|c| *c == 0).map(String::from_utf16_lossy).collect();
    let (family, id, exe) = (parts.first()?, parts.get(1)?, parts.get(2)?);
    (family.eq_ignore_ascii_case(FAMILY) && id.split('!').next().is_some_and(|f| f.eq_ignore_ascii_case(FAMILY))).then(|| exe.clone())
}

/// `<Program Files>\WindowsApps\Microsoft.DesktopAppInstaller_<version>_<arch>__8wekyb3d8bbwe\winget.exe`
fn is_app_installer(exe: &str, program_files: &str) -> bool {
    let (exe, root) = (exe.to_lowercase(), format!(r"{}\windowsapps\", program_files.trim_end_matches('\\')).to_lowercase());
    let Some((folder, file)) = exe.strip_prefix(&root).and_then(|r| r.split_once('\\')) else { return false };
    let (name, publisher) = FAMILY.split_once('_').unwrap_or_default();
    !program_files.is_empty()
        && file == "winget.exe"
        && folder.starts_with(&format!("{name}_").to_lowercase())
        && folder.ends_with(&format!("_{publisher}"))
        && folder.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The same alias as `winget.exe` in `dir`, a folder below the admin-only one.
fn copy_alias(dir: &Path, data: &[u8]) -> Result<PathBuf, String> {
    use std::os::windows::io::AsRawHandle;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dir.join("winget.exe");
    if read_reparse(&p).as_deref() == Some(data) {
        return Ok(p);
    }
    let _ = std::fs::remove_file(&p);
    let f = open_itself(&p, true).map_err(|e| e.to_string())?;
    let mut n = 0u32;
    unsafe {
        windows::Win32::System::IO::DeviceIoControl(
            windows::Win32::Foundation::HANDLE(f.as_raw_handle()),
            FSCTL_SET_REPARSE_POINT,
            Some(data.as_ptr().cast()),
            data.len() as u32,
            None,
            0,
            Some(&mut n),
            None,
        )
    }
    .map_err(|e| e.message())?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(tag: u32, parts: &[&str]) -> Vec<u8> {
        let text: Vec<u8> = parts.iter().flat_map(|p| p.encode_utf16().chain([0])).flat_map(u16::to_le_bytes).collect();
        let mut d = tag.to_le_bytes().to_vec();
        d.extend(((text.len() + 4) as u16).to_le_bytes());
        d.extend([0, 0]);
        d.extend(3u32.to_le_bytes());
        d.extend(text);
        d
    }

    #[test]
    fn only_app_installers_alias() {
        let exe = r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1.29.290.0_x64__8wekyb3d8bbwe\winget.exe";
        let id = format!("{FAMILY}!winget");
        let real = link(IO_REPARSE_TAG_APPEXECLINK, &[FAMILY, &id, exe, "0"]);
        assert_eq!(target_of(&real).as_deref(), Some(exe));
        assert!(is_app_installer(exe, r"C:\Program Files"));
        // another package's alias under the same file name, another kind of link, cut-off data
        assert_eq!(target_of(&link(IO_REPARSE_TAG_APPEXECLINK, &["Evil_abc", "Evil_abc!App", exe, "0"])), None);
        assert_eq!(target_of(&link(IO_REPARSE_TAG_APPEXECLINK, &[FAMILY, "Evil_abc!App", exe, "0"])), None);
        assert_eq!(target_of(&link(0xA000_000C, &[FAMILY, &id, exe, "0"])), None);
        for n in 0..real.len() {
            assert!(target_of(&real[..n]).is_none_or(|t| t == exe || !is_app_installer(&t, r"C:\Program Files")), "{n}");
        }
        for bad in [
            r"C:\Users\k\AppData\Local\Temp\winget.exe",
            r"C:\Program Files\WindowsApps\..\Evil\winget.exe",
            r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe\..\winget.exe",
            r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe\sub\winget.exe",
            r"C:\Program Files\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__abcdefghijklm\winget.exe",
            r"C:\Program Files\WindowsApps\Evil_1_x64__8wekyb3d8bbwe\winget.exe",
            r"C:\Program Files\WindowsAppsX\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe\winget.exe",
        ] {
            assert!(!is_app_installer(bad, r"C:\Program Files"), "{bad}");
        }
        assert!(!is_app_installer(r"\WindowsApps\Microsoft.DesktopAppInstaller_1_x64__8wekyb3d8bbwe\winget.exe", ""));
    }

    /// Run it from an elevated terminal: the checked winget starts, through the copied alias, and
    /// lists the same sources as the user's own (cargo test --lib live_elevated_winget -- --ignored --nocapture).
    #[test]
    #[ignore]
    fn live_elevated_winget() {
        assert!(util::is_admin(), "run it elevated");
        let p = program().unwrap();
        println!("starts: {}", p.display());
        println!("alias:  {:?}", alias().as_deref().and_then(target_of));
        let sources = |exe: &str| util::run(exe, &["source", "list", "--disable-interactivity"], Duration::from_secs(60)).unwrap().stdout;
        let (ours, theirs) = (sources(&p.to_string_lossy()), sources("winget"));
        println!("{ours}");
        assert_eq!(ours.trim(), theirs.trim());
        // downloads start it in a pseudo console instead (conpty.rs)
        let o = crate::conpty::run(&p.to_string_lossy(), &["--version".to_string()], Duration::from_secs(60), |_| {}, || false).unwrap();
        println!("pseudo console: {:?} {}", o.code, o.text.trim());
        assert!(o.code == Some(0) && o.text.contains("v1."), "didn't start in a pseudo console");
        assert!(p.starts_with(util::private_dir().unwrap()), "Windows didn't start the copy; the exe itself is used");
    }
}
