//! Shared helpers: data folders, logging, running hidden child processes, sizes.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Child processes must never flash a console window.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The elevated app points WebView2 at its own data folder through this variable;
/// child processes must not inherit it.
const WEBVIEW_ENV: &str = "WEBVIEW2_USER_DATA_FOLDER";

/// Before 0.6 the app was called KaiUpdater: the name of its old data folders.
pub const OLD_NAME: &str = "KaiUpdater";

pub fn local_base() -> PathBuf {
    std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir())
}

/// Who made RigWise and where the genuine one comes from: named in every report and on every stick, because copies
/// of it are sold (CLAUDE.md, "Keep in every build").
pub const AUTHOR: &str = "kyzh99610";
pub const HOME: &str = "github.com/kyzh99610/rigwise";

/// %LOCALAPPDATA%\RigWise — everything the app writes lives here; on a USB stick this PC's folder on it.
pub fn data_dir() -> PathBuf {
    let d = crate::portable::data_dir().unwrap_or_else(|| local_base().join("RigWise"));
    let _ = fs::create_dir_all(&d);
    d
}

/// First start after the rename: copy settings, logs, registry backups, sensor logs and the
/// crash-guard markers from the old data folder. The old folder is left as it is (the old app's
/// uninstaller may still need it); nothing already in the new folder is overwritten.
pub fn migrate_old_data() {
    if crate::portable::on() {
        return;
    }
    let old = local_base().join(OLD_NAME);
    let new = data_dir();
    let mark = new.join("migrated-from-old-name.txt");
    if old == new || mark.exists() || !old.is_dir() {
        return;
    }
    // Both folders belong to the user, and any of the user's programs may make one of the new
    // folder's subfolders a junction to Program Files: an elevated copy of files that program chose
    // would land there. So the copy is left to a start with normal rights, which comes first anyway
    // (the UAC question is asked after this). `Default`: no split token (UAC off), nothing to gain.
    if crate::elevation::elevation() == Some(crate::elevation::Elevation::Full) {
        return;
    }
    let mut copied = 0usize;
    let mut failed = 0usize;
    if let Ok(rd) = fs::read_dir(&old) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let keep = matches!(name.as_str(), "settings.json" | "logs" | "backups" | "sensor-logs" | "ring0-suspended.txt" | "reboot_required.txt")
                || (name.starts_with("ring0-active-") && name.ends_with(".txt"));
            if keep {
                copy_tree(&e.path(), &new.join(&name), &mut copied, &mut failed);
            }
        }
    }
    let _ = fs::write(&mark, format!("{}\r\n", old.display()));
    if copied + failed > 0 {
        let dir = old.display();
        log(&if failed > 0 {
            tr!("从旧版数据文件夹 {dir} 复制了 {copied} 个文件，{failed} 个没复制成功", dir, copied, failed)
        } else {
            tr!("从旧版数据文件夹 {dir} 复制了 {copied} 个文件", dir, copied)
        });
    }
}

fn copy_tree(from: &Path, to: &Path, copied: &mut usize, failed: &mut usize) {
    let Ok(m) = fs::symlink_metadata(from) else { return };
    if m.file_type().is_symlink() {
        return;
    }
    if m.is_dir() {
        let _ = fs::create_dir_all(to);
        if let Ok(rd) = fs::read_dir(from) {
            for e in rd.flatten() {
                copy_tree(&e.path(), &to.join(e.file_name()), copied, failed);
            }
        }
    } else if !to.exists() {
        match fs::copy(from, to) {
            Ok(_) => *copied += 1,
            Err(_) => *failed += 1,
        }
    }
}

/// A folder under the data folder. Exception: "downloads" in the elevated app lives under
/// %ProgramData%\RigWise and only SYSTEM and Administrators may write there, because the
/// elevated app runs the installers it downloads (a normal-rights process of the same user could
/// otherwise swap an installer or plant a DLL next to it in %LOCALAPPDATA%).
pub fn sub_dir(name: &str) -> PathBuf {
    if name == "downloads" && is_admin() {
        return admin_downloads_dir();
    }
    let d = data_dir().join(name);
    let _ = fs::create_dir_all(&d);
    d
}

/// Every place downloads may have been left in: %LOCALAPPDATA% (normal rights, and versions
/// before 0.5) and %ProgramData% (elevated). Does not create anything.
pub fn download_dirs() -> Vec<PathBuf> {
    download_roots().into_iter().map(|(base, rel)| base.join(rel)).collect()
}

/// `download_dirs` as a folder of Windows' and the part below it. The user's programs may change
/// everything below %LOCALAPPDATA%, so what the elevated app deletes there goes through
/// `clear_dir_under` / `remove_files_under`, which refuse a link anywhere in the second part.
pub fn download_roots() -> Vec<(PathBuf, PathBuf)> {
    let pd = program_data_base();
    let mut v = vec![(local_base(), PathBuf::from("RigWise").join("downloads"))];
    if let (Some(base), Some(name)) = (pd.parent(), pd.file_name()) {
        v.push((base.to_path_buf(), PathBuf::from(name).join("downloads")));
    }
    let old = PathBuf::from(OLD_NAME).join("downloads");
    if local_base().join(&old).is_dir() && !v.contains(&(local_base(), old.clone())) {
        v.push((local_base(), old));
    }
    v
}

/// Where the records that decide what may be installed are kept (publisher history, the user's
/// approvals, see trust.rs): the SYSTEM + Administrators-only %ProgramData%\RigWise when elevated,
/// so a program running with normal rights can't approve its own installer; otherwise the data folder.
pub fn trust_dir() -> PathBuf {
    if is_admin() {
        if let Some(base) = admin_downloads_dir().parent() {
            if DOWNLOADS_SECURED.load(Ordering::SeqCst) {
                return base.to_path_buf();
            }
        }
    }
    data_dir()
}

/// A folder for data this program trusts later without checking it again (a cache of answers
/// from the network): the SYSTEM + Administrators-only %ProgramData%\RigWise when elevated, so a
/// program running with normal rights can't plant anything there; None when that folder's
/// permissions could not be set. With normal rights, the data folder.
pub fn private_dir() -> Option<PathBuf> {
    if is_admin() {
        let base = admin_downloads_dir().parent()?.to_path_buf();
        return DOWNLOADS_SECURED.load(Ordering::SeqCst).then_some(base);
    }
    Some(data_dir())
}

fn program_data_base() -> PathBuf {
    let pd = env("ProgramData");
    let pd = if pd.is_empty() { format!("{}\\ProgramData", system_drive()) } else { pd };
    PathBuf::from(pd).join("RigWise")
}

static DOWNLOADS_SECURED: AtomicBool = AtomicBool::new(false);

fn admin_downloads_dir() -> PathBuf {
    let base = program_data_base();
    let d = base.join("downloads");
    if !DOWNLOADS_SECURED.load(Ordering::SeqCst) || !d.is_dir() {
        match secure_base(&base).and_then(|_| secure_dir(&d)) {
            Ok(()) => DOWNLOADS_SECURED.store(true, Ordering::SeqCst),
            Err(e) => log(&tr!("下载文件夹 {dir} 的权限没设置好：{e}", dir = d.display(), e)),
        }
    }
    d
}

pub(crate) fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// `secure_dir` for %ProgramData%\RigWise itself. A program with normal rights can create folders
/// in %ProgramData%, so if it made this one before RigWise first ran elevated (or put something in
/// it while it wasn't locked yet), it owns the folder or what is inside, and keeps the right to
/// change them after `secure_dir` has locked the folder itself: an installer swapped between its
/// checks and its start, a forged cache or approval. So a folder that isn't admin-only already is
/// moved aside and deleted with everything in it (caches, downloads and approvals, which only cost
/// a new lookup or a new click), and a folder made just now is emptied once it is locked.
fn secure_base(base: &Path) -> Result<(), String> {
    let unsafe_now = !is_link(base) && base.is_dir() && {
        // can't read its permissions: neither trust it nor throw away what is in it
        let s = sddl_of(base).ok_or_else(|| tr!("读不到 {dir} 的权限", dir = base.display()))?;
        !admin_only_sddl(&s)
    };
    if unsafe_now {
        let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let name = base.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let aside = base.with_file_name(format!("{name}.untrusted-{ms}"));
        fs::rename(base, &aside).map_err(|e| tr!("{dir} 不是机灵自己建的，也挪不开：{e}", dir = base.display(), e))?;
        let _ = fs::remove_dir_all(&aside);
        log(&tr!("{dir} 不是只有管理员能改的文件夹（可能是别的程序抢先建的），已经删掉重建", dir = base.display()));
    }
    let fresh = !base.exists();
    secure_dir(base)?;
    if fresh {
        for e in fs::read_dir(base).map_err(|e| tr!("读不了文件夹：{e}", e))?.flatten() {
            let p = e.path();
            // remove_dir_all removes a link itself, never what it points to
            let gone = if e.file_type().is_ok_and(|t| t.is_dir()) { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            gone.map_err(|e| tr!("{dir} 不是机灵自己建的，也挪不开：{e}", dir = p.display(), e))?;
        }
    }
    Ok(())
}

/// A folder an elevated installer unpacks into on its own (NVIDIA's `%SystemDrive%\NVIDIA`): made
/// only SYSTEM and Administrators can change it before the installer runs, by `secure_base`'s rule
/// (a folder that isn't admin-only yet is moved aside and deleted). Elevated app only.
pub fn secure_scratch(p: &Path) -> Result<(), String> {
    if !is_admin() {
        return Err(tr!("需要管理员权限"));
    }
    secure_base(p)
}

/// Only SYSTEM, Administrators and TrustedInstaller can change this file or folder (its own
/// permissions; what they pass down to new files doesn't count). None = unreadable.
pub fn admin_only(p: &Path) -> Option<bool> {
    sddl_of(p).map(|s| admin_only_sddl_as(&s, true))
}

/// The owner and permissions of a file or folder as SDDL text ("O:BAD:PAI(A;OICI;FA;;;SY)…").
fn sddl_of(p: &Path) -> Option<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::core::{HSTRING, PWSTR};
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let name = HSTRING::from(p.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let r = unsafe { GetNamedSecurityInfoW(&name, SE_FILE_OBJECT, info, None, None, None, None, &mut sd) };
    if r.is_err() {
        return None;
    }
    let mut text = PWSTR::null();
    let ok = unsafe { ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, info, &mut text, None) };
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    ok.ok()?;
    let s = unsafe { text.to_string() }.ok();
    unsafe { LocalFree(Some(HLOCAL(text.0 as *mut core::ffi::c_void))) };
    s
}

/// Whether SDDL text describes something only SYSTEM and Administrators can change: owned by one of
/// them, and every allow entry for anyone else read-only (Explorer's "Continue" button adds a read
/// entry for the user who clicked it). Unknown rights count as write.
fn admin_only_sddl(s: &str) -> bool {
    admin_only_sddl_as(s, false)
}

/// NT SERVICE\TrustedInstaller, which owns Windows' own folders (System32 …).
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

/// `admin_only_sddl`; with `this_only`, entries that only pass down to things created inside later
/// (inherit-only, "IO") are left out: what counts is who can change this file or folder now. A
/// folder RigWise is going to use itself (`secure_base`) is checked with them.
fn admin_only_sddl_as(s: &str, this_only: bool) -> bool {
    admin_only_with(s, this_only, false)
}

/// The names of a registry key's sub-keys. Not with winreg's own list: once the key has been deleted
/// (an uninstaller still at work while a scan looks around), Windows answers every further step with
/// the same error, and `.flatten()` steps over errors for ever: the leftovers scan never ended
/// (13900KS, 2026-12-23). Here the first error ends the list.
pub(crate) fn sub_keys(k: &winreg::RegKey) -> Vec<String> {
    use windows::Win32::System::Registry::{HKEY, RegEnumKeyExW};
    let mut name = [0u16; 256]; // the longest name of a key, and its NUL
    let mut out = vec![];
    for i in 0.. {
        let mut n = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(HKEY(k.raw_handle() as *mut _), i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) };
        if r.is_err() {
            break;
        }
        out.extend(String::from_utf16(&name[..n as usize]));
    }
    out
}

/// The same for a key's values (name and data), with room for the longest name Windows allows. A
/// value of an unknown type is left out.
pub(crate) fn key_values(k: &winreg::RegKey) -> Vec<(String, winreg::RegValue<'static>)> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{HKEY, RegEnumValueW};
    use winreg::enums::*;
    let mut name = vec![0u16; 16_384];
    let mut data = vec![0u8; 4096];
    let mut out = vec![];
    let (mut i, mut grown) = (0u32, 0);
    loop {
        let (mut n, mut size, mut ty) = (name.len() as u32, data.len() as u32, 0u32);
        let r = unsafe {
            RegEnumValueW(HKEY(k.raw_handle() as *mut _), i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut n, None, Some(&mut ty), Some(data.as_mut_ptr()), Some(&mut size))
        };
        // the data didn't fit: once more with room for it (it may have grown again meanwhile)
        if r == ERROR_MORE_DATA && size as usize > data.len() && grown < 4 {
            data.resize(size as usize, 0);
            grown += 1;
            continue;
        }
        if r != ERROR_SUCCESS && r != ERROR_MORE_DATA {
            break;
        }
        (i, grown) = (i + 1, 0);
        let vtype = match ty {
            0 => REG_NONE,
            1 => REG_SZ,
            2 => REG_EXPAND_SZ,
            3 => REG_BINARY,
            4 => REG_DWORD,
            5 => REG_DWORD_BIG_ENDIAN,
            6 => REG_LINK,
            7 => REG_MULTI_SZ,
            8 => REG_RESOURCE_LIST,
            9 => REG_FULL_RESOURCE_DESCRIPTOR,
            10 => REG_RESOURCE_REQUIREMENTS_LIST,
            11 => REG_QWORD,
            _ => continue,
        };
        if let (ERROR_SUCCESS, Ok(name)) = (r, String::from_utf16(&name[..n as usize])) {
            // on the heap even when empty: winreg reads the bytes of a string as aligned UTF-16
            let mut bytes = Vec::with_capacity(size.max(8) as usize);
            bytes.extend_from_slice(&data[..size as usize]);
            out.push((name, winreg::RegValue { bytes: bytes.into(), vtype }));
        }
    }
    out
}

/// `admin_only_sddl_as` for a registry key (SDDL of its owner and DACL, inherit-only entries left
/// out): set value, create sub-key, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL / GENERIC_WRITE
/// count as changing it (`KEY_WRITE_RIGHTS`). Ignored: TERMINAL SERVER USER (S-1-5-13), to which Windows'
/// own Uninstall key gives write rights and which is only in the tokens of the old Terminal Server
/// install-compatibility mode (none of the 13900KS's, 2026-12-19), and CREATOR OWNER / GROUP, which
/// stand for the creator only when an entry is passed down and never match anyone in an access
/// check (HKLM\SOFTWARE gives CREATOR OWNER full control on itself).
pub fn admin_only_key_sddl(s: &str) -> bool {
    admin_only_with(s, true, true)
}

/// Set value, create sub-key, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL, GENERIC_WRITE. Not
/// KEY_CREATE_LINK (0x20): Windows Installer's uninstall entries give it to Everyone and Windows'
/// own COM classes to Users ("CCSWRPWPRC"), but a link is a new sub-key, which takes create sub-key.
const KEY_WRITE_RIGHTS: u32 = 0x2 | 0x4 | 0x10000 | 0x40000 | 0x80000 | 0x10000000 | 0x40000000;

fn admin_only_with(s: &str, this_only: bool, key: bool) -> bool {
    let admin_sid = |x: &str| matches!(x, "BA" | "SY" | "S-1-5-32-544" | "S-1-5-18" | TRUSTED_INSTALLER);
    let Some(rest) = s.strip_prefix("O:") else { return false };
    let Some(d) = rest.find("D:") else { return false };
    if !admin_sid(&rest[..d]) {
        return false;
    }
    let dacl = &rest[d + 2..];
    let Some(open) = dacl.find('(') else { return false };
    let aces = &dacl[open..];
    aces.trim_start_matches('(').trim_end_matches(')').split(")(").all(|ace| {
        let f: Vec<&str> = ace.split(';').collect();
        if f.len() < 6 {
            return false;
        }
        let admin = admin_sid(f[5]) || (key && matches!(f[5], "S-1-5-13" | "CO" | "CG"));
        if this_only && f[1].contains("IO") {
            return true;
        }
        let write = if key { KEY_WRITE_RIGHTS } else { WRITE_RIGHTS };
        // "XA" / "XD" are conditional ("callback") entries: they apply only while their condition
        // holds, so an allow grants at most what a plain one would and a deny only takes rights
        // away. Copilot's installer puts one on its folder (read and run for Users while the
        // Microsoft 365 app asks), which made RigWise run its uninstaller with normal rights
        // (5980HX laptop and AERO 15, 2026-12-19; Edge's folder
        // in Program Files (x86)\Microsoft has one too)
        match f[0] {
            "D" | "XD" => true,
            "A" | "XA" => admin || sddl_rights_as(f[2], key).is_some_and(|r| r & write == 0),
            _ => false,
        }
    })
}

/// Any of these lets a holder change a file or folder, its contents or its permissions: write /
/// add file (0x2), append / add folder (0x4), write extended attributes (0x10), delete child
/// (0x40), write attributes (0x100), DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL, GENERIC_WRITE.
const WRITE_RIGHTS: u32 = 0x2 | 0x4 | 0x10 | 0x40 | 0x100 | 0x10000 | 0x40000 | 0x80000 | 0x10000000 | 0x40000000;

/// The access mask of an SDDL rights field: hex ("0x1200a9") or two-letter codes ("FR", "DCLCRPCR").
#[cfg(test)]
fn sddl_rights(r: &str) -> Option<u32> {
    sddl_rights_as(r, false)
}

/// `sddl_rights`; with `key`, also the registry codes KA / KR / KW / KX.
fn sddl_rights_as(r: &str, key: bool) -> Option<u32> {
    if key {
        match r {
            "KA" => return Some(0xF003F),
            "KR" | "KX" => return Some(0x20019),
            "KW" => return Some(0x20006),
            _ => {}
        }
    }
    if let Some(h) = r.strip_prefix("0x").or_else(|| r.strip_prefix("0X")) {
        return u32::from_str_radix(h, 16).ok();
    }
    if r.len() % 2 != 0 {
        return None;
    }
    let mut mask = 0u32;
    for i in (0..r.len()).step_by(2) {
        mask |= match r.get(i..i + 2)? {
            "FA" => 0x1F01FF,
            "FR" => 0x120089,
            "FW" => 0x120116,
            "FX" => 0x1200A0,
            "GA" => 0x10000000,
            "GR" => 0x80000000,
            "GW" => 0x40000000,
            "GX" => 0x20000000,
            "RC" => 0x20000,
            "SD" => 0x10000,
            "WD" => 0x40000,
            "WO" => 0x80000,
            "CC" => 0x1,
            "DC" => 0x2,
            "LC" => 0x4,
            "SW" => 0x8,
            "RP" => 0x10,
            "WP" => 0x20,
            "DT" => 0x40,
            "LO" => 0x80,
            "CR" => 0x100,
            _ => return None,
        };
    }
    Some(mask)
}

/// Create `p` (if needed) and make it a folder only SYSTEM and Administrators can use:
/// owner Administrators, inherited permissions removed, full control for S-1-5-18 and S-1-5-32-544.
fn secure_dir(p: &Path) -> Result<(), String> {
    if is_link(p) {
        // somebody put a link/junction here: remove the link itself and make a real folder
        if fs::remove_dir(p).is_err() {
            fs::remove_file(p).map_err(|e| tr!("删不掉链接：{e}", e))?;
        }
    }
    fs::create_dir_all(p).map_err(|e| tr!("建不了文件夹：{e}", e))?;
    if is_link(p) {
        return Err(tr!("文件夹是一个链接"));
    }
    let ps = p.to_string_lossy().to_string();
    let t = Duration::from_secs(30);
    // without the owner change, a previous owner could give its rights back to itself
    let o = run("icacls.exe", &[&ps, "/setowner", "*S-1-5-32-544", "/Q"], t)?;
    if !o.ok() {
        return Err(tr!("icacls /setowner 失败：{out}{err}", out = o.stdout.trim(), err = o.stderr.trim()));
    }
    let o = run(
        "icacls.exe",
        &[&ps, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "/Q"],
        t,
    )?;
    if !o.ok() {
        return Err(tr!("icacls /grant 失败：{out}{err}", out = o.stdout.trim(), err = o.stderr.trim()));
    }
    Ok(())
}

pub fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

pub fn system_drive() -> String {
    let s = env("SystemDrive");
    if s.is_empty() { "C:".into() } else { s }
}

pub fn windir() -> String {
    let s = env("WINDIR");
    if s.is_empty() { format!("{}\\Windows", system_drive()) } else { s }
}

/// Replace a state file so that a freeze or power loss leaves either the old or the new content:
/// write a temp file next to it, flush it to disk, then rename it over the old one. Without the
/// flush, NTFS can make the rename (and the new size) permanent before the data: after a hard freeze
/// on the 9700X workstation (2026-12-17) install-trust.json was 1650 zero bytes, and every
/// waiting-time approval in it was gone.
pub fn write_atomic(path: &Path, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let done = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data.as_ref())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Append one line to today's log file.
pub fn log(msg: &str) {
    let now = chrono::Local::now();
    let f = sub_dir("logs").join(format!("{}.log", now.format("%Y-%m-%d")));
    if let Ok(mut fh) = OpenOptions::new().create(true).append(true).open(f) {
        let _ = fh.write_all(log_line(&now.format("%H:%M:%S").to_string(), msg).as_bytes());
    }
}

/// One log line, ready to be written in a single call: `writeln!` to the file writes the time, the
/// text and the line break one after the other, so lines of several threads ran into each other
/// (5980HX, 2026-12-23: the catalog's lookups all fail at once when the connection drops).
fn log_line(time: &str, msg: &str) -> String {
    format!("[{time}] {msg}\n")
}

pub fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// Like `stamp`, with milliseconds: 20261212_101530_123.
pub fn stamp_ms() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S_%3f").to_string()
}

/// Same units as the UI's fmtSize (1024-based, like Explorer), so reports and the UI agree.
pub fn fmt_size(b: u64) -> String {
    let f = b as f64;
    if f >= 1099511627776.0 {
        format!("{:.2} TB", f / 1099511627776.0)
    } else if f >= 1073741824.0 {
        format!("{:.2} GB", f / 1073741824.0)
    } else if f >= 1048576.0 {
        format!("{:.1} MB", f / 1048576.0)
    } else if b > 0 {
        format!("{:.0} KB", (f / 1024.0).max(1.0))
    } else {
        "0".into()
    }
}

/// Decode console output: UTF-8 if valid, otherwise the OEM code page (e.g. GBK on Chinese Windows).
pub fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    use windows::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    unsafe {
        let n = MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if n <= 0 {
            return String::from_utf8_lossy(bytes).to_string();
        }
        let mut buf = vec![0u16; n as usize];
        MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut buf));
        String::from_utf16_lossy(&buf)
    }
}

pub struct CmdOut {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CmdOut {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }
    /// Exit code as unsigned 32-bit (winget / HRESULT style codes are easier to read this way).
    pub fn code_u32(&self) -> Option<u32> {
        self.code.map(|c| c as u32)
    }
}

/// Run a program hidden, capture its output, kill it after `timeout`.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Result<CmdOut, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    run_cmd(cmd, timeout)
}

/// How long to wait for the output reader threads after the program has exited. A grandchild
/// that inherited the pipe can keep it open for ever; after this the readers are left behind.
const READER_GRACE: Duration = Duration::from_secs(3);

/// Read a pipe on its own thread into a shared buffer (so partial output can be taken even if
/// the reader never sees the end of the pipe), optionally also sending each chunk to `tx`.
fn read_pipe<R: Read + Send + 'static>(mut r: R, tx: Option<std::sync::mpsc::Sender<Vec<u8>>>) -> (Arc<Mutex<Vec<u8>>>, JoinHandle<()>) {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let b2 = buf.clone();
    let h = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        let mut tx = tx;
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // once nobody waits for us any more, keep draining (so the writer never blocks)
                    // but stop keeping the data
                    if Arc::strong_count(&b2) > 1 {
                        if let Ok(mut v) = b2.lock() {
                            v.extend_from_slice(&chunk[..n]);
                        }
                    }
                    if tx.as_ref().is_some_and(|t| t.send(chunk[..n].to_vec()).is_err()) {
                        tx = None;
                    }
                }
            }
        }
    });
    (buf, h)
}

/// Wait at most `grace` for the reader threads to finish; the ones still blocked are detached.
fn wait_readers(handles: Vec<JoinHandle<()>>, grace: Duration) {
    let deadline = Instant::now() + grace;
    while handles.iter().any(|h| !h.is_finished()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    for h in handles {
        if h.is_finished() {
            let _ = h.join();
        } // else: dropping the handle detaches the thread
    }
}

fn take_buf(b: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    std::mem::take(&mut *b.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A new, empty TEMP for an installer or uninstaller RigWise runs. Elevated: a short folder in the
/// admin-only %ProgramData%\RigWise (`t\<hex>`, about 30 characters), because NSIS and Inno unpack
/// plug-in DLLs into %TEMP% and load them, and the user's %TEMP% is writable by every normal-rights
/// program. With normal rights the user's own %TEMP% (`rw<hex>` in it) is no less trusted.
/// `fallback` only when neither can be made (its old contents are removed first).
///
/// Short because installers move whole program folders through it. Antigravity 2.42's
/// electron-builder setup runs the old version's uninstaller with `--updated`, which first renames
/// every file of the install folder into %TEMP%\nsXXXX.tmp\old-install, and when one rename fails it
/// moves everything back and quits with exit code 2: "Failed to uninstall old application files.
/// Please try running the installer again.: 2", a message box even with /S. Under the old TEMP
/// (downloads\Google.Antigravity_20261218_235000\tmp, 46 characters longer than
/// %LOCALAPPDATA%\Programs\antigravity) 20 of its files went past MAX_PATH; under the user's own
/// %TEMP% none would (AERO 15, 2026-12-18). This folder is shorter than a usual %TEMP%.
///
/// Folders under `t` older than two days are deleted here: a caller leaves its folder behind when it
/// stopped waiting while the installer may still be running.
pub fn installer_temp(fallback: &Path) -> PathBuf {
    let admin = is_admin();
    let base = if admin { private_dir().map(|b| b.join("t")) } else { Some(std::env::temp_dir()) };
    if let Some(base) = base.filter(|b| fs::create_dir_all(b).is_ok()) {
        if admin {
            let old = Duration::from_secs(2 * 24 * 3600);
            for e in fs::read_dir(&base).into_iter().flatten().flatten() {
                let stale = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > old);
                if stale {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        }
        let ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let seed = ms ^ ((std::process::id() as u64) << 12);
        for i in 0..64u64 {
            let d = base.join(format!("{}{:x}", if admin { "" } else { "rw" }, (seed + i) & 0xF_FFFF));
            // create_dir, not create_dir_all: a folder that already exists belongs to someone else
            if fs::create_dir(&d).is_ok() {
                return d;
            }
        }
    }
    let _ = fs::remove_dir_all(fallback);
    let _ = fs::create_dir_all(fallback);
    fallback.to_path_buf()
}

/// What `run_and_wait` saw.
pub struct Waited {
    /// the installer and every process it started have ended
    pub ended: bool,
    /// the first process's exit code
    pub code: Option<i32>,
    pub timed_out: bool,
}

/// Run an installer and wait for it and everything it starts (a job object: Intel's graphics
/// package unpacks itself, starts its real installer and exits). Once `done` says the new driver is
/// in, wait at most `linger` more (`lingering` is called once); never longer than `max_wait`.
/// Nothing is killed: the user may still be looking at its window.
///
/// The installer starts suspended and joins the job before it runs a single instruction (otherwise
/// an unpacker that starts its child and exits at once escapes the wait), and its TEMP / TMP are a
/// new folder from `installer_temp`: in the elevated app a short one in the admin-only
/// %ProgramData%\RigWise, where a normal-rights program can't swap what a self-extractor unpacks
/// into the user's %TEMP% before it runs (Intel's 32.0.101.7092 unpacked into %TEMP%\RarSFX0,
/// AERO 15, 2026-12-17). It is deleted once everything in the job has ended.
pub fn run_and_wait(file: &Path, args: &[String], done: impl Fn() -> bool, lingering: impl Fn(), linger: Duration, max_wait: Duration) -> Result<Waited, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION};
    use windows::Win32::System::Threading::CREATE_SUSPENDED;

    let dir = file.parent().unwrap_or(Path::new("."));
    let temp = installer_temp(&dir.join("tmp"));
    if !temp.is_dir() {
        return Err(tr!("无法启动安装程序：{e}", e = temp.display().to_string()));
    }
    let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let mut cmd = Command::new(file);
    cmd.args(args)
        .current_dir(dir)
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .creation_flags(CREATE_SUSPENDED.0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                let _ = CloseHandle(job);
            }
            return Err(tr!("无法启动安装程序：{e}", e));
        }
    };
    let in_job = unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }.is_ok();
    if !resume_threads(child.id()) {
        let _ = child.kill();
        unsafe {
            let _ = CloseHandle(job);
        }
        return Err(tr!("无法启动安装程序：{e}", e = "ResumeThread"));
    }
    let active = || {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe { QueryInformationJobObject(Some(job), JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, std::mem::size_of_val(&info) as u32, None) }.is_ok();
        ok && info.ActiveProcesses > 0
    };
    let start = Instant::now();
    let (mut code, mut exited, mut in_since) = (None, false, None::<Instant>);
    let w = loop {
        if !exited {
            if let Ok(Some(s)) = child.try_wait() {
                exited = true;
                code = s.code();
            }
        }
        if !(if in_job { active() } else { !exited }) {
            if !exited {
                code = child.wait().ok().and_then(|s| s.code());
            }
            break Waited { ended: true, code, timed_out: false };
        }
        if in_since.is_none() && done() {
            in_since = Some(Instant::now());
            lingering();
        }
        if in_since.is_some_and(|t| t.elapsed() > linger) {
            break Waited { ended: false, code, timed_out: false };
        }
        if start.elapsed() > max_wait {
            break Waited { ended: false, code, timed_out: true };
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    unsafe {
        let _ = CloseHandle(job);
    }
    // a folder an installer we stopped waiting for may still use stays (`installer_temp` sweeps it later)
    if w.ended {
        let _ = fs::remove_dir_all(&temp);
    }
    Ok(w)
}

/// Let a process started with CREATE_SUSPENDED run: resume its threads (it has one).
pub(crate) fn resume_threads(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, THREADENTRY32, TH32CS_SNAPTHREAD, Thread32First, Thread32Next};
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }) else { return false };
    let mut te = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut more = unsafe { Thread32First(snap, &mut te) }.is_ok();
    let mut resumed = false;
    while more {
        if te.th32OwnerProcessID == pid {
            if let Ok(t) = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, te.th32ThreadID) } {
                resumed |= unsafe { ResumeThread(t) } != u32::MAX;
                let _ = unsafe { CloseHandle(t) };
            }
        }
        more = unsafe { Thread32Next(snap, &mut te) }.is_ok();
    }
    let _ = unsafe { CloseHandle(snap) };
    resumed
}

/// Wait until a program ends, at most this long. With a fixed sleep of 150 ms instead, reg.exe
/// (13-33 ms) and wevtutil (17-70 ms) took 150 ms each (13900KS, 2026-12-23).
fn wait_exit(child: &std::process::Child, at_most: Duration) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
    use windows::Win32::System::Threading::WaitForSingleObject;
    if unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), at_most.as_millis() as u32) } == WAIT_FAILED {
        std::thread::sleep(at_most);
    }
}

pub fn run_cmd(cmd: Command, timeout: Duration) -> Result<CmdOut, String> {
    run_cmd_watched(cmd, timeout, &mut |_| false)
}

/// `run_cmd`, asking `stop` at least every 150 ms, with the time the program has run: true ends it as the
/// time limit does.
pub fn run_cmd_watched(mut cmd: Command, timeout: Duration, stop: &mut dyn FnMut(Duration) -> bool) -> Result<CmdOut, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove(WEBVIEW_ENV)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd
        .spawn()
        .map_err(|e| tr!("无法启动 {program}：{e}", program = format!("{:?}", cmd.get_program()), e))?;
    let (out_buf, t1) = read_pipe(child.stdout.take().unwrap(), None);
    let (err_buf, t2) = read_pipe(child.stderr.take().unwrap(), None);
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                let ran = start.elapsed();
                if ran > timeout || stop(ran) {
                    let _ = child.kill();
                    timed_out = true;
                    break child.wait().ok();
                }
                wait_exit(&child, Duration::from_millis(150));
            }
            Err(_) => break None,
        }
    };
    wait_readers(vec![t1, t2], READER_GRACE);
    let out = take_buf(&out_buf);
    let err = take_buf(&err_buf);
    Ok(CmdOut {
        code: status.and_then(|s| s.code()),
        stdout: decode(&out),
        stderr: decode(&err),
        timed_out,
    })
}

/// Events of a Windows log as XML, newest first, at most `max` of them; `query` as wevtutil takes it
/// ("/q:*[System[…]]"). No event is an empty text; an error means that the log couldn't be read, which
/// is logged and must not pass for "nothing happened".
pub fn events(log_name: &str, query: &str, max: u32) -> Result<String, String> {
    let r = run("wevtutil", &["qe", log_name, query, "/f:xml", "/rd:true", &format!("/c:{max}")], Duration::from_secs(20)).and_then(|o| match o {
        o if o.timed_out => Err("timed out".into()),
        o if !o.ok() => Err(format!("exit {:?}: {}", o.code, o.stderr.trim())),
        o => Ok(o.stdout),
    });
    r.inspect_err(|e| log(&format!("event log {log_name}: {e}")))
}

/// Run a PowerShell script. Output is forced to UTF-8. Extra values are passed as
/// environment variables (KU_ARG0, KU_ARG1, ...) so paths never need quoting.
pub fn powershell(script: &str, args: &[&str], timeout: Duration) -> Result<CmdOut, String> {
    powershell_watched(script, args, timeout, &mut |_| false)
}

/// `powershell` with `run_cmd_watched`'s way to end it early. A script that is ended doesn't get to its
/// `finally`: what must be put back is put back by the caller.
pub fn powershell_watched(script: &str, args: &[&str], timeout: Duration, stop: &mut dyn FnMut(Duration) -> bool) -> Result<CmdOut, String> {
    // Windows PowerShell puts the user's own Documents\WindowsPowerShell\Modules first in its module
    // path at start, whatever PSModulePath says, and loads a cmdlet's module from the first folder
    // that has one: a module planted there by a program with normal rights ran in the elevated app
    // and answered Get-AuthenticodeSignature for it (checked 2026-12-17 with a stand-in module).
    // So before any cmdlet the script looks only in Windows' own and Program Files' module folders,
    // both from the system's API, not from environment variables.
    let full = format!(
        "$env:PSModulePath=[IO.Path]::Combine([Environment]::SystemDirectory,'WindowsPowerShell\\v1.0\\Modules')+';'+[IO.Path]::Combine([Environment]::GetFolderPath('ProgramFiles'),'WindowsPowerShell\\Modules');\
         $ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.Encoding]::UTF8;{script}"
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &full]);
    // Started from PowerShell 7 (a terminal, a script, `tauri dev`), we inherit pwsh's PSModulePath;
    // Windows PowerShell then tries pwsh's own modules and fails ("Get-AuthenticodeSignature ...
    // the module could not be loaded"), which quietly turned every signature check into "can't
    // check" and blocked the Update Catalog install (seen 2026-12-12). Without the variable,
    // Windows PowerShell uses its default module path.
    cmd.env_remove("PSModulePath");
    for (i, a) in args.iter().enumerate() {
        cmd.env(format!("KU_ARG{i}"), a);
    }
    run_cmd_watched(cmd, timeout, stop)
}

pub fn is_admin() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

/// Total size of a folder (does not follow links).
pub fn dir_size(p: &Path) -> (u64, u64) {
    let mut total = 0u64;
    let mut files = 0u64;
    let Ok(rd) = fs::read_dir(p) else { return (0, 0) };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            let (s, n) = dir_size(&e.path());
            total += s;
            files += n;
        } else if let Ok(m) = e.metadata() {
            total += m.len();
            files += 1;
        }
    }
    (total, files)
}

fn age_ok(t: Option<SystemTime>, min_age: Duration) -> bool {
    match t {
        Some(t) => SystemTime::now().duration_since(t).map(|d| d >= min_age).unwrap_or(false),
        None => false,
    }
}

/// A file is old enough when both its modified and its created time are old enough: extractors
/// keep the original modified time, so a just-unpacked installer file has an old modified time
/// but a new created time.
fn old_enough(m: &fs::Metadata, min_age: Duration) -> bool {
    if min_age.is_zero() {
        return true;
    }
    let newest = match (m.modified().ok(), m.created().ok()) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    age_ok(newest, min_age)
}

/// Folders go by their created time (the modified time changes whenever something inside changes).
fn dir_old_enough(m: &fs::Metadata, min_age: Duration) -> bool {
    if min_age.is_zero() {
        return true;
    }
    age_ok(m.created().or_else(|_| m.modified()).ok(), min_age)
}

/// Age check for a folder (`dir`) or a link, without following links.
fn entry_old_enough(p: &Path, min_age: Duration, dir: bool) -> bool {
    if min_age.is_zero() {
        return true;
    }
    match fs::symlink_metadata(p) {
        Ok(m) if dir => dir_old_enough(&m, min_age),
        Ok(m) => old_enough(&m, min_age),
        Err(_) => false,
    }
}

/// A folder in a temp directory whose program still works in it, by its times: it holds files itself, so
/// it belongs to one program, and something in it (or further down) changed within `min_age`. Its older
/// files are part of that work, so it is cleaned as a whole or not at all. A folder that only holds
/// folders is looked at folder by folder. Before 0.8.30 each file went by its own time: on the 13900KS
/// (2026-12-23) 1.1 GB of the 1.15 GB ticked by default were the working files of Claude sessions that
/// had been running for days.
fn in_use_lately(p: &Path, min_age: Duration) -> bool {
    !min_age.is_zero() && fs::read_dir(p).is_ok_and(|rd| rd.flatten().any(|e| e.file_type().is_ok_and(|t| t.is_file()))) && changed_within(p, min_age)
}

/// Whether anything under `p` was created or written within `min_age`; also when part of it can't be read.
pub(crate) fn changed_within(p: &Path, min_age: Duration) -> bool {
    let Ok(rd) = fs::read_dir(p) else { return true };
    rd.flatten().any(|e| match e.file_type() {
        Ok(t) if t.is_symlink() => false,
        Ok(t) if t.is_dir() => !entry_old_enough(&e.path(), min_age, true) || changed_within(&e.path(), min_age),
        Ok(_) => !e.metadata().is_ok_and(|m| old_enough(&m, min_age)),
        Err(_) => true,
    })
}

/// Could `p` be deleted right now? Opening it for DELETE with full sharing fails when another
/// program holds it open without FILE_SHARE_DELETE (a log it is writing) or the permissions forbid
/// it. A program image that some process has loaded still opens for DELETE, but Windows refuses to
/// delete it; opening it for writing fails with a sharing violation, so that is the second probe
/// (2026-12-16 on the AERO 15: two INS_*.TMP files in %TEMP%, loaded into NVIDIA Container, Task
/// Manager, Runtime Broker and Intel Graphics Software, showed up as junk again after every clean).
/// Only a sharing violation counts there: a read-only file (`clear_dir` clears that flag first) or
/// one whose permissions allow deleting but not writing gets "access denied" and still counts. A
/// file someone has open with delete sharing but without write sharing is left out too, although
/// the clean would delete it: better to show a little less than will be freed than junk that stays.
fn deletable(p: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const FILE_WRITE_DATA: u32 = 0x2;
    const FILE_SHARE_ALL: u32 = 0x7; // read | write | delete
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    // OPEN_EXISTING without truncation: nothing about the file changes
    let open = |access| fs::OpenOptions::new().access_mode(access).share_mode(FILE_SHARE_ALL).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p);
    if open(DELETE).is_err() {
        return false;
    }
    match open(DELETE | FILE_WRITE_DATA) {
        Ok(_) => true,
        Err(e) => e.raw_os_error() != Some(ERROR_SHARING_VIOLATION),
    }
}

/// Size of files under `p` that are at least `min_age` old (folders created more recently and those
/// still in use, `in_use_lately`, are left out entirely, the same way `clear_dir` leaves them alone). Files that can't be deleted
/// right now are left out too: the clean skips them, and counting them showed the same size
/// again after every clean (2026-12-16 on the AERO 15: Word's 64 MB of diagnostic logs in %TEMP%,
/// open while Word runs, came back as "70.2 MB to clean" right after cleaning).
pub fn dir_size_older(p: &Path, min_age: Duration) -> (u64, u64) {
    let mut total = 0u64;
    let mut files = 0u64;
    let Ok(rd) = fs::read_dir(p) else { return (0, 0) };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if !entry_old_enough(&e.path(), min_age, true) || in_use_lately(&e.path(), min_age) {
                continue;
            }
            let (s, n) = dir_size_older(&e.path(), min_age);
            total += s;
            files += n;
        } else if let Ok(m) = e.metadata() {
            if old_enough(&m, min_age) && deletable(&e.path()) {
                total += m.len();
                files += 1;
            }
        }
    }
    (total, files)
}

/// Delete the contents of `p` (never `p` itself). Locked files are skipped silently.
/// Files, folders and links younger than `min_age` are left alone (see `old_enough`).
/// Returns (bytes freed, files deleted, files skipped).
pub fn clear_dir(p: &Path, min_age: Duration) -> (u64, u64, u64) {
    // The elevated app deletes here, and most targets sit where a normal-rights program can make
    // folders (%TEMP%, C:\AMD, a browser's cache). A target, or a folder in it, swapped for a
    // junction between the scan and the delete would send an admin delete anywhere. So the target
    // itself must not be a link, and every file and folder is deleted through a handle opened on
    // the entry itself (never through a link) whose real path is checked to be inside the target.
    if is_link(p) {
        log(&format!("clean: {} is a link or junction, left alone", p.display()));
        return (0, 0, 0);
    }
    let Some(root) = open_entry(p, FILE_READ_ATTRIBUTES).and_then(|f| final_path(&f)) else { return (0, 0, 0) };
    clear_in(p, &root, min_age)
}

/// `clear_dir` (no age limit) for `base\rel` when only `base` is trusted: the folders of `rel` belong
/// to a normal-rights program (its own folder in %LOCALAPPDATA%), which could swap one of them for a
/// junction to send the elevated delete elsewhere, and `clear_dir` only checks the last one. Refused
/// unless the folder's real path is exactly `base`'s real path followed by `rel`, i.e. nothing
/// between them is a link; every delete is then checked against that path.
pub fn clear_dir_under(base: &Path, rel: &Path) -> (u64, u64, u64) {
    let Some(root) = real_under(base, rel) else { return (0, 0, 0) };
    clear_in(&base.join(rel), &root, Duration::ZERO)
}

/// One of `download_dirs` that `clear_dir_under` leaves alone, because a folder on the way to it is a
/// link (RigWise's data folder moved to another drive).
pub fn behind_link(p: &Path) -> bool {
    download_roots().iter().any(|(base, rel)| base.join(rel) == p && p.exists() && real_under(base, rel).is_none())
}

/// The real path of `base\rel` when no folder of `rel` is a link; None (and a line in the log) when one
/// is, None when it doesn't exist. `base` itself may be one: people move AppData\Local to another drive.
fn real_under(base: &Path, rel: &Path) -> Option<String> {
    let p = base.join(rel);
    let real = |f: Option<fs::File>| f.and_then(|f| final_path(&f));
    let (b, root) = (real(open_at(base, FILE_READ_ATTRIBUTES, true))?, real(open_entry(&p, FILE_READ_ATTRIBUTES))?);
    let want = format!("{}\\{}", b.trim_end_matches('\\'), rel.to_string_lossy().trim_matches('\\').to_lowercase());
    if root != want {
        log(&format!("clean: {} leads to {root}, not under {b}: left alone", p.display()));
        return None;
    }
    Some(root)
}

/// Delete the files directly in `base\rel` but those named in `keep`, and the folder itself when that
/// left it empty, with `clear_dir_under`'s checks.
pub fn remove_files_under(base: &Path, rel: &Path, keep: &[&str]) {
    let Some(root) = real_under(base, rel) else { return };
    let p = base.join(rel);
    for e in fs::read_dir(&p).into_iter().flatten().flatten() {
        // a link goes as a link; a folder stays, as it always did
        if e.file_type().is_ok_and(|t| t.is_dir()) || keep.contains(&e.file_name().to_string_lossy().as_ref()) {
            continue;
        }
        delete_inside(&e.path(), &root, false);
    }
    if let Some((above, _)) = root.rsplit_once('\\') {
        delete_inside(&p, above, false); // only succeeds when empty
    }
}

/// A log by its name: "main1.log", and what a program renames a full one to: "x.log.3", "x.log.bak".
fn is_log(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".log") || n.rsplit_once(".log.").is_some_and(|(_, r)| r == "bak" || !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// The logs directly in `dir` that nothing wrote to for `min_age`, with their sizes and whether they are
/// read-only. Everything else in there (settings, crash reports, folders, links) is left out.
fn old_logs(dir: &Path, min_age: Duration) -> Vec<(PathBuf, u64, bool)> {
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && is_log(&e.file_name().to_string_lossy()))
        .filter_map(|e| e.metadata().ok().filter(|m| old_enough(m, min_age)).map(|m| (e.path(), m.len(), m.permissions().readonly())))
        .collect()
}

/// Size and number of the logs `clear_logs_under` would delete now.
pub fn logs_size(dir: &Path, min_age: Duration) -> (u64, u64) {
    old_logs(dir, min_age).iter().filter(|f| deletable(&f.0)).fold((0, 0), |a, f| (a.0 + f.1, a.1 + 1))
}

/// Delete the old logs directly in `base\rel` (see `old_logs`) with `clear_dir_under`'s checks.
/// Returns (bytes freed, files deleted, files skipped).
pub fn clear_logs_under(base: &Path, rel: &Path, min_age: Duration) -> (u64, u64, u64) {
    let Some(root) = real_under(base, rel) else { return (0, 0, 0) };
    let mut r = (0, 0, 0);
    for (path, size, readonly) in old_logs(&base.join(rel), min_age) {
        if delete_inside(&path, &root, readonly) {
            r.0 += size;
            r.1 += 1;
        } else {
            r.2 += 1;
        }
    }
    r
}

fn clear_in(p: &Path, root: &str, min_age: Duration) -> (u64, u64, u64) {
    let (mut freed, mut deleted, mut skipped) = (0u64, 0u64, 0u64);
    let Ok(rd) = fs::read_dir(p) else { return (0, 0, 0) };
    for e in rd.flatten() {
        let path = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            // A link/junction: remove the link itself, never what it points to.
            if !entry_old_enough(&path, min_age, false) {
                continue;
            }
            delete_inside(&path, root, false);
            continue;
        }
        if ft.is_dir() {
            // a folder created recently is probably being used right now (e.g. an installer
            // unpacking itself): leave it and everything in it alone, like one whose program is still at it
            if !entry_old_enough(&path, min_age, true) || in_use_lately(&path, min_age) {
                continue;
            }
            // it may have been swapped for a link since it was listed: only go into a real folder
            // that is still inside the target
            if is_link(&path) || !open_entry(&path, FILE_READ_ATTRIBUTES).and_then(|f| final_path(&f)).is_some_and(|f| inside(&f, root)) {
                continue;
            }
            let (f, d, s) = clear_in(&path, root, min_age);
            freed += f;
            deleted += d;
            skipped += s;
            delete_inside(&path, root, false); // only succeeds when now empty
        } else if let Ok(m) = e.metadata() {
            if !old_enough(&m, min_age) {
                continue;
            }
            if delete_inside(&path, root, m.permissions().readonly()) {
                freed += m.len();
                deleted += 1;
            } else {
                skipped += 1;
            }
        }
    }
    (freed, deleted, skipped)
}

const DELETE: u32 = 0x0001_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;

/// Open a file or folder itself with `access`, never what a link or junction there points to.
/// Any sharing, so this never stands in a program's way.
fn open_entry(p: &Path, access: u32) -> Option<fs::File> {
    open_at(p, access, false)
}

/// The same, or with `follow` what a link there points to.
fn open_at(p: &Path, access: u32, follow: bool) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_ALL: u32 = 0x7;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT })
        .open(p)
        .ok()
}

/// The real path of an open file ("\\?\C:\Users\…"), lower case, links resolved.
pub(crate) fn final_path(f: &fs::File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, GETFINALPATHNAMEBYHANDLE_FLAGS, VOLUME_NAME_DOS};
    let mut buf = vec![0u16; 1024];
    for _ in 0..2 {
        let n = unsafe { GetFinalPathNameByHandleW(HANDLE(f.as_raw_handle()), &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0)) } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..n]).to_lowercase());
        }
        buf.resize(n + 1, 0);
    }
    None
}

fn inside(path: &str, root: &str) -> bool {
    path.len() > root.len() && path.starts_with(root) && path[root.len()..].starts_with('\\')
}

/// Remove `dir\name` (a file, an empty folder or a link, never what a link points to) and then
/// `dir` itself when that left it empty, all through handles: `dir` must be a real folder (not a
/// junction or symlink) and `name` must still be inside it when it is deleted. For leftovers of
/// the elevated app in folders a normal-rights program can change (the disk benchmark's).
pub(crate) fn remove_in(dir: &Path, name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO};
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let Some(d) = open_entry(dir, DELETE | FILE_READ_ATTRIBUTES) else { return false };
    if !d.metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0) {
        return false;
    }
    let Some(root) = final_path(&d) else { return false };
    // read-only stays as it is: clearing it through a hard link would change the other file
    let removed = !dir.join(name).exists() || delete_inside(&dir.join(name), &root, false);
    // fails while anything else is in it, which is then left alone
    let info = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
    let _ = unsafe { SetFileInformationByHandle(HANDLE(d.as_raw_handle()), FileDispositionInfo, &info as *const _ as *const _, std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32) };
    removed
}

/// Delete one file, empty folder or link through a handle on that entry, only when its real path
/// is inside `root` (a `final_path`). `readonly`: clear the read-only flag first.
pub(crate) fn delete_inside(p: &Path, root: &str, readonly: bool) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, FileDispositionInfo, SetFileInformationByHandle, FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
        GetFileInformationByHandleEx,
    };
    let access = DELETE | FILE_READ_ATTRIBUTES | if readonly { FILE_WRITE_ATTRIBUTES } else { 0 };
    let Some(f) = open_entry(p, access) else { return false };
    if !final_path(&f).is_some_and(|fp| inside(&fp, root)) {
        log(&format!("clean: {} now leads outside the folder being cleaned, left alone", p.display()));
        return false;
    }
    let h = HANDLE(f.as_raw_handle());
    if readonly {
        let mut b = FILE_BASIC_INFO::default();
        let size = std::mem::size_of::<FILE_BASIC_INFO>() as u32;
        if unsafe { GetFileInformationByHandleEx(h, FileBasicInfo, &mut b as *mut _ as *mut _, size) }.is_ok() {
            b.FileAttributes &= !FILE_ATTRIBUTE_READONLY.0;
            let _ = unsafe { SetFileInformationByHandle(h, FileBasicInfo, &b as *const _ as *const _, size) };
        }
    }
    let d = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
    // the name goes when the handle closes (and with it any other open with delete sharing)
    unsafe { SetFileInformationByHandle(h, FileDispositionInfo, &d as *const _ as *const _, std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32) }.is_ok()
}

/// Make a string safe to use as a folder name.
pub fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// Expand %VAR% references using the process environment. Unknown variables are left as-is.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            match std::env::var(name) {
                Ok(v) if !name.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push('%');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Open a folder in Explorer.
pub fn open_folder(p: &Path) {
    let _ = Command::new("explorer.exe").arg(p).env_remove(WEBVIEW_ENV).creation_flags(0).spawn();
}

// ------------------------------------------------------------------ the user's temp folder

/// The temp folder Windows gives this process (GetTempPath2W where the system has it,
/// otherwise GetTempPathW, otherwise %TEMP%).
fn temp_path_raw() -> PathBuf {
    use windows::Win32::Storage::FileSystem::GetTempPathW;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{s, w};
    type TempPath2 = unsafe extern "system" fn(u32, *mut u16) -> u32;
    let mut buf = vec![0u16; 1024];
    let n = unsafe {
        // looked up at run time: older Windows 10 builds do not have GetTempPath2W, and a
        // static import would stop the whole app from starting there
        let f2: Option<TempPath2> = GetModuleHandleW(w!("kernel32.dll"))
            .ok()
            .and_then(|k| GetProcAddress(k, s!("GetTempPath2W")))
            .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, TempPath2>(f));
        match f2 {
            Some(f) => f(buf.len() as u32, buf.as_mut_ptr()),
            None => GetTempPathW(Some(&mut buf)),
        }
    };
    if n > 0 && (n as usize) < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
    }
    PathBuf::from(env("TEMP"))
}

pub fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

/// Folders a temp folder must never be (nor be a parent of).
fn protected_folders() -> Vec<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads};
    let mut v: Vec<PathBuf> = ["USERPROFILE", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "APPDATA", "LOCALAPPDATA"]
        .iter()
        .map(|k| env(k))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    v.push(PathBuf::from(windir()));
    for id in [&FOLDERID_Desktop, &FOLDERID_Documents, &FOLDERID_Downloads] {
        v.extend(known_folder(id));
    }
    // also the real location behind links and short (8.3) names
    let real: Vec<PathBuf> = v.iter().filter_map(|p| fs::canonicalize(p).ok()).collect();
    v.extend(real);
    v
}

/// Lower-case, backslashes, no trailing backslash, no \\?\ prefix: for comparing folders.
fn norm_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    // \\?\C:\... (what canonicalize returns) -> C:\...
    let s = if s.starts_with("\\\\?\\") && s.as_bytes().get(5) == Some(&b':') { s[4..].to_string() } else { s };
    PathBuf::from(s.trim_end_matches('\\'))
}

/// Why `p` must not be cleaned as a temp folder, or None when it looks like a real temp folder.
fn temp_dir_problem(p: &Path, protected: &[PathBuf]) -> Option<String> {
    // shown without the \\?\ prefix a canonical path carries ("\\?\C:\Users\…\Temp" on the junk page)
    let shown = p.display().to_string();
    let shown = shown.strip_prefix(r"\\?\").filter(|r| r.as_bytes().get(1) == Some(&b':')).map(str::to_string).unwrap_or(shown);
    if shown.trim().is_empty() {
        return Some(tr!("找不到临时文件夹的位置，为安全起见不清理"));
    }
    if !p.is_absolute() {
        return Some(tr!("临时文件夹（TEMP）被设成了相对路径“{shown}”，为安全起见不清理", shown));
    }
    let n = norm_path(p);
    if !n.components().any(|c| matches!(c, std::path::Component::Normal(_))) {
        return Some(tr!("临时文件夹（TEMP）指向整个磁盘“{shown}”，为安全起见不清理", shown));
    }
    if protected.iter().any(|f| norm_path(f).starts_with(&n)) {
        return Some(tr!("临时文件夹（TEMP）指向“{shown}”，这是系统或个人文件夹，为安全起见不清理", shown));
    }
    let last = n.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    if last != "temp" && last != "tmp" {
        return Some(tr!("临时文件夹（TEMP）指向“{shown}”，不像专门的临时文件夹（名字不是 Temp），为安全起见不清理", shown));
    }
    None
}

/// The user's temp folder, checked so a strange TEMP setting (a drive root, the user profile,
/// Windows, Program Files, Desktop / Documents / Downloads, ...) can never be emptied.
/// Err = the reason it is refused, ready to show.
pub fn user_temp_dir() -> Result<PathBuf, String> {
    let p = temp_path_raw();
    let protected = protected_folders();
    if let Some(why) = temp_dir_problem(&p, &protected) {
        return Err(why);
    }
    // check where it really points too (a Temp folder that is a link to D:\, a short 8.3 name, ...)
    if let Ok(real) = fs::canonicalize(&p) {
        if let Some(why) = temp_dir_problem(&real, &protected) {
            return Err(why);
        }
    }
    Ok(p)
}

// ------------------------------------------------------------------ streaming output

fn detect_utf16(all: &[u8]) -> Option<(bool, usize)> {
    if all.len() < 2 {
        return None;
    }
    if all[0] == 0xFF && all[1] == 0xFE {
        return Some((true, 2));
    }
    Some((all[1] == 0 && all[0] != 0, 0))
}

fn decode_line(bytes: &[u8], utf16: bool) -> String {
    if utf16 {
        let w: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w)
    } else {
        decode(bytes)
    }
}

/// Split newly arrived output into lines (on \r or \n, so progress bars that redraw with \r
/// come through too) and hand each non-empty one to `on_line`.
fn emit_lines(all: &[u8], pos: &mut usize, mode: &mut Option<bool>, last: bool, on_line: &mut dyn FnMut(&str)) {
    if mode.is_none() {
        match detect_utf16(all) {
            Some((u, skip)) => {
                *mode = Some(u);
                *pos = skip;
            }
            None if last => *mode = Some(false),
            None => return,
        }
    }
    let utf16 = mode.unwrap_or(false);
    let step = if utf16 { 2 } else { 1 };
    let mut start = *pos;
    let mut i = *pos;
    while i + step <= all.len() {
        let b = all[i];
        let term = (b == b'\r' || b == b'\n') && (!utf16 || all[i + 1] == 0);
        if term {
            let line = decode_line(&all[start..i], utf16);
            let t = line.trim();
            if !t.is_empty() {
                on_line(t);
            }
            start = i + step;
        }
        i += step;
    }
    if last && start < all.len() {
        let line = decode_line(&all[start..], utf16);
        let t = line.trim();
        if !t.is_empty() {
            on_line(t);
        }
        start = all.len();
    }
    *pos = start;
}

/// Like `run_cmd`, but every output line is passed to `on_line` while the program runs.
/// Handles UTF-16 output (sfc.exe writes UTF-16 when its output is redirected).
pub fn run_stream(mut cmd: Command, timeout: Duration, mut on_line: impl FnMut(&str)) -> Result<CmdOut, String> {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove(WEBVIEW_ENV)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd
        .spawn()
        .map_err(|e| tr!("无法启动 {program}：{e}", program = format!("{:?}", cmd.get_program()), e))?;
    let (tx, rx) = channel::<Vec<u8>>();
    // stdout comes through the channel; its shared buffer is not needed
    let (_, t1) = read_pipe(child.stdout.take().unwrap(), Some(tx));
    let (err_buf, t2) = read_pipe(child.stderr.take().unwrap(), None);
    let start = Instant::now();
    let mut all: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    let mut mode: Option<bool> = None;
    let mut timed_out = false;
    let mut status = None;
    let mut exited: Option<Instant> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(chunk) => {
                all.extend_from_slice(&chunk);
                emit_lines(&all, &mut pos, &mut mode, false, &mut on_line);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if exited.is_none() {
            match child.try_wait() {
                Ok(Some(s)) => {
                    status = Some(s);
                    exited = Some(Instant::now());
                }
                Ok(None) => {}
                Err(_) => exited = Some(Instant::now()),
            }
        }
        // the program has ended but the pipe stays open (a grandchild inherited it): stop waiting
        if exited.is_some_and(|t| t.elapsed() > READER_GRACE) {
            break;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            timed_out = true;
            break;
        }
    }
    // whatever already arrived
    while let Ok(chunk) = rx.try_recv() {
        all.extend_from_slice(&chunk);
    }
    emit_lines(&all, &mut pos, &mut mode, true, &mut on_line);
    if exited.is_none() {
        status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {
                    if start.elapsed() > timeout + Duration::from_secs(15) {
                        let _ = child.kill();
                        timed_out = true;
                        break child.wait().ok();
                    }
                    wait_exit(&child, Duration::from_millis(150));
                }
                Err(_) => break None,
            }
        };
    }
    drop(rx);
    // the grace period counts from the moment the program ended (part of it may be used up above)
    let grace = exited.map(|t| READER_GRACE.saturating_sub(t.elapsed())).unwrap_or(READER_GRACE);
    wait_readers(vec![t1, t2], grace);
    let err = take_buf(&err_buf);
    let utf16 = mode.unwrap_or(false);
    let skip = if utf16 && all.starts_with(&[0xFF, 0xFE]) { 2 } else { 0 };
    Ok(CmdOut {
        code: status.and_then(|s| s.code()),
        stdout: decode_line(&all[skip.min(all.len())..], utf16),
        stderr: decode(&err),
        timed_out,
    })
}

/// The last percentage number in a line ("[====  45.3% ]", "Verification 45% complete" or German
/// "45 %").
pub fn percent_in(line: &str) -> Option<f64> {
    let p = line.rfind('%')?;
    let head = line[..p].trim_end();
    let start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit() || *c == '.')
        .last()
        .map(|(i, _)| i)?;
    head[start..].trim_matches('.').parse::<f64>().ok().filter(|v| (0.0..=100.0).contains(v))
}

/// Keeps the PC from going to sleep while a long job runs (the screen may still turn off).
pub struct KeepAwake;

impl KeepAwake {
    pub fn new() -> Self {
        use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        KeepAwake
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS};
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// Free space on a drive such as "C:".
pub fn free_space(drive: &str) -> Option<(u64, u64)> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root = HSTRING::from(format!("{}\\", drive.trim_end_matches('\\')));
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()? };
    Some((free, total))
}

/// The machine's real CPU architecture (AMD64 / ARM64 / x86), even for an emulated process.
pub fn native_arch() -> String {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
        .and_then(|k| k.get_value::<String, _>("PROCESSOR_ARCHITECTURE"))
        .unwrap_or_else(|_| "AMD64".into())
}

#[cfg(test)]
mod stream_tests {
    use super::*;

    /// Registry keys of the 13900KS (2026-12-19, owner and DACL as RegGetKeySecurity gives them).
    /// The updater's folder in the user's own %LOCALAPPDATA%: files go, those to keep stay, and a
    /// folder on the way that is a junction is left alone with everything behind it.
    #[test]
    fn files_under_never_through_a_junction() {
        use super::remove_files_under;
        let t = std::env::temp_dir().join(format!("rwunder{}", std::process::id()));
        let (base, other) = (t.join("base"), t.join("other"));
        std::fs::create_dir_all(base.join(r"a\up")).unwrap();
        std::fs::create_dir_all(other.join("up")).unwrap();
        for f in [base.join(r"a\up\1.exe"), base.join(r"a\up\2.exe"), other.join(r"up\sys.dll"), other.join("sys.dll")] {
            std::fs::write(f, "x").unwrap();
        }
        remove_files_under(&base, Path::new(r"a\up"), &["2.exe"]);
        let kept = (base.join(r"a\up\1.exe").exists(), base.join(r"a\up\2.exe").exists());
        remove_files_under(&base, Path::new(r"a\up"), &[]);
        let gone = !base.join(r"a\up").exists() && base.join("a").exists();
        // the folder itself, then the one above it
        let link = |name: &str, to: &Path| {
            let o = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(base.join(name)).arg(to).output().unwrap();
            o.status.success() && base.join(name).join("sys.dll").exists() || base.join(name).join("up").exists()
        };
        let linked = link(r"a\up", &other) && link("b", &other);
        remove_files_under(&base, Path::new(r"a\up"), &[]);
        remove_files_under(&base, Path::new(r"b\up"), &[]);
        let safe = other.join("sys.dll").exists() && other.join(r"up\sys.dll").exists();
        // the base itself moved, with a junction in its place: its own folder is still emptied
        let (moved, at) = (t.join("moved"), t.join("at"));
        std::fs::create_dir_all(moved.join(r"RigWise\downloads")).unwrap();
        std::fs::write(moved.join(r"RigWise\downloads\1.exe"), "x").unwrap();
        let at_link = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&at).arg(&moved).output().unwrap().status.success();
        let emptied = super::clear_dir_under(&at, Path::new(r"RigWise\downloads"));
        let _ = std::fs::remove_dir(&at);
        let _ = std::fs::remove_dir(base.join(r"a\up"));
        let _ = std::fs::remove_dir(base.join("b"));
        let _ = std::fs::remove_dir_all(&t);
        assert_eq!(kept, (false, true));
        assert!(gone);
        assert!(linked && at_link, "mklink /J");
        assert!(safe, "deleted through a junction");
        assert_eq!(emptied, (1, 1, 0));
    }

    /// Only logs nothing wrote to lately, only directly in the folder, and never through a junction.
    #[test]
    fn old_logs_only() {
        use std::os::windows::fs::FileTimesExt;
        for (name, log) in [
            ("main1.log", true),
            ("products_9_mw {1D2C}1.LOG", true),
            ("Razer Central.log.3", true),
            ("GMS.log.10", true),
            ("RzSdk.log.bak", true),
            ("settings.json", false),
            ("x.log.json", false),
            ("x.log.", false),
            ("x.3", false),
            ("x.bak", false),
            ("logins.db", false),
            ("catalog", false),
        ] {
            assert_eq!(super::is_log(name), log, "{name}");
        }
        let t = std::env::temp_dir().join(format!("rwlogs{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let dir = t.join(r"Razer\Logs");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let old = SystemTime::now() - Duration::from_secs(8 * 86400);
        let write = |name: &str, aged: bool| {
            let f = std::fs::File::create(dir.join(name)).unwrap();
            std::io::Write::write_all(&mut &f, b"12345").unwrap();
            if aged {
                f.set_times(std::fs::FileTimes::new().set_created(old).set_modified(old)).unwrap();
            }
        };
        for n in ["a1.log", "a.log.2", "profile.json", r"sub\b.log"] {
            write(n, true);
        }
        write("today.log", false);
        let week = Duration::from_secs(7 * 86400);
        let seen = super::logs_size(&dir, week);
        let linked = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(t.join("Moved")).arg(t.join("Razer")).output().unwrap().status.success();
        let through = super::clear_logs_under(&t, Path::new(r"Moved\Logs"), week);
        let done = super::clear_logs_under(&t, Path::new(r"Razer\Logs"), week);
        let left: Vec<bool> = ["a1.log", "a.log.2", "profile.json", r"sub\b.log", "today.log"].iter().map(|n| dir.join(n).exists()).collect();
        let _ = std::fs::remove_dir(t.join("Moved"));
        std::fs::remove_dir_all(&t).unwrap();
        assert!(linked, "mklink /J");
        assert_eq!((seen, through, done), ((10, 2), (0, 0, 0), (10, 2, 0)));
        assert_eq!(left, [false, false, true, true, true]);
    }

    #[test]
    fn admin_only_registry_keys() {
        // Windows' Uninstall key: TERMINAL SERVER USER may write, nobody signed in has that SID
        let uninstall = "O:SYD:PAI(A;CIIO;GA;;;CO)(A;CIIO;SDGWGR;;;S-1-5-13)(A;;CCDCLCSWRPSDRC;;;S-1-5-13)(A;;KA;;;SY)(A;CIIO;GA;;;SY)(A;CIIO;GA;;;BA)(A;;KA;;;BA)(A;CIIO;GR;;;BU)(A;;KR;;;BU)(A;;KR;;;AC)(A;CIIO;GR;;;AC)";
        assert!(admin_only_key_sddl(uninstall));
        // HKLM\SOFTWARE\ASUS: inherited, Users read
        assert!(admin_only_key_sddl("O:BAD:AI(A;CIID;KR;;;BU)(A;CIID;KA;;;BA)(A;CIID;KA;;;SY)(A;CIIOID;KA;;;CO)(A;CIID;KR;;;AC)"));
        // an old program's key with full control for Users (Steam's HKLM key), or write, or create
        // sub-key alone
        assert!(!admin_only_key_sddl("O:BAD:AI(A;;KA;;;BU)(A;CIID;KR;;;BU)(A;CIID;KA;;;BA)"));
        assert!(!admin_only_key_sddl("O:BAD:(A;;KW;;;BU)(A;;KA;;;BA)"));
        assert!(!admin_only_key_sddl("O:BAD:(A;;LC;;;BU)(A;;KA;;;BA)"));
        // an MSI product's uninstall entry: Everyone reads and may "create link", no sub-keys
        assert!(admin_only_key_sddl("O:BAD:AI(A;OICI;CCSWRPWPRC;;;WD)(A;OICI;KA;;;SY)(A;OICI;KA;;;BA)(A;ID;KR;;;BU)(A;ID;KA;;;BA)(A;ID;CCDCLCSWRPSDRC;;;S-1-5-13)"));
        assert!(!admin_only_key_sddl("O:BUD:(A;;KA;;;BA)"));
        // HKLM\SOFTWARE: CREATOR OWNER full control on the key itself, which matches nobody
        assert!(admin_only_key_sddl("O:BAD:PAI(A;CI;KA;;;CO)(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;AC)"));
        // KR counts as reading for a key; for a file the same 0x10 bit would be "write attributes"
        assert!(admin_only_key_sddl("O:BAD:(A;;KA;;;BA)(A;;KR;;;WD)"));
    }

    /// Every installer gets a folder of its own, and one no longer than a folder in the user's own
    /// %TEMP% (Antigravity's update broke on a long one, see `installer_temp`).
    #[test]
    fn installer_temp_is_new_and_short() {
        let fb = std::env::temp_dir().join(format!("rigwise-fallback-{}", std::process::id()));
        let (a, b) = (installer_temp(&fb), installer_temp(&fb));
        assert!(a.is_dir() && b.is_dir() && a != b, "{} / {}", a.display(), b.display());
        if a != fb {
            assert!(a.as_os_str().len() <= std::env::temp_dir().join("rw00000").as_os_str().len(), "{}", a.display());
        }
        for d in [&a, &b, &fb] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn state_files_are_replaced_whole() {
        let dir = std::env::temp_dir().join(format!("rigwise-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("install-trust.json");
        write_atomic(&p, "{\"a\":1}").unwrap();
        write_atomic(&p, "{\"b\":2}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\"b\":2}");
        assert!(!dir.join("install-trust.json.tmp").exists());
        // a folder that doesn't exist: an error, and no temp file left behind
        let q = dir.join("missing").join("x.json");
        assert!(write_atomic(&q, "x").is_err());
        assert!(!dir.join("missing").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn admin_only_folder() {
        // what secure_dir leaves: owner Administrators, SYSTEM and Administrators only
        assert!(admin_only_sddl("O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"));
        // plus the read entry Explorer's "Continue" adds for the user who clicked it
        assert!(admin_only_sddl("O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;S-1-5-21-1-2-3-1001)"));
        // made by a program with normal rights: the user owns it
        assert!(!admin_only_sddl("O:S-1-5-21-1-2-3-1001D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"));
        // never locked: what %ProgramData% hands down (Users may add files and folders)
        assert!(!admin_only_sddl(
            "O:BAD:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIIOID;GA;;;CO)(A;OICIID;0x1200a9;;;BU)(A;CIID;DCLCRPCR;;;BU)"
        ));
        // someone else may write, change permissions or take ownership
        assert!(!admin_only_sddl("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FW;;;AU)"));
        assert!(!admin_only_sddl("O:BAD:P(A;OICI;FA;;;BA)(A;;WD;;;S-1-5-21-1-2-3-1001)"));
        assert!(!admin_only_sddl("O:BAD:P(A;OICI;FA;;;BA)(A;;XX;;;WD)"));
        // a deny entry only takes rights away
        assert!(admin_only_sddl("O:SYD:P(D;;FA;;;WD)(A;OICI;FA;;;BA)"));
        // Copilot's Installer folder (5980HX laptop, 2026-12-19): read-only entries for Users,
        // AppContainer capabilities and a conditional one for the Microsoft 365 app
        let copilot = r#"O:SYD:AI(A;ID;0x1200a9;;;S-1-15-3-1024-3635283841-2530182609-996808640-1887759898-3848208603-3313616867-983405619-2501854204)(A;OICIIOID;GXGR;;;S-1-15-3-1024-3635283841-2530182609-996808640-1887759898-3848208603-3313616867-983405619-2501854204)(A;ID;FA;;;SY)(A;OICIIOID;GA;;;SY)(A;OICIID;0x1200a9;;;RC)(XA;OICIID;0x1200a9;;;BU;(WIN://SYSAPPID Contains "Microsoft.MicrosoftOfficeHub_8wekyb3d8bbwe"))(A;OICIID;0x1200a9;;;S-1-15-3-930279079-3258969966-1203931420-3379063298-1496040207-3203565093-3038441310)(A;OICIID;FR;;;BU)(A;OICIID;0x1200a9;;;S-1-15-3-1024-3424233489-972189580-2057154623-747635277-1604371224-316187997-3786583170-1043257646)(A;OICIID;0x1200a9;;;S-1-15-3-1024-2302894289-466761758-1166120688-1039016420-2430351297-4240214049-4028510897-3317428798)(A;OICIID;0x1200a9;;;AC)(A;ID;FA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;CIIOID;GA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;ID;FA;;;BA)(A;OICIIOID;GA;;;BA)(A;ID;0x1200a9;;;BU)(A;OICIIOID;GXGR;;;BU)(A;OICIIOID;GA;;;CO)(A;OICIIOID;GXGR;;;AC)(A;ID;0x1200a9;;;S-1-15-2-2)(A;OICIIOID;GXGR;;;S-1-15-2-2)"#;
        assert!(admin_only_sddl_as(copilot, true));
        // a conditional entry that lets Users write counts like a plain one; a conditional deny
        // only takes rights away
        assert!(!admin_only_sddl(r#"O:BAD:P(A;;FA;;;BA)(XA;;0x1301bf;;;BU;(WIN://SYSAPPID Contains "x"))"#));
        assert!(admin_only_sddl(r#"O:BAD:P(XD;;FA;;;WD;(Member_of {SID(BU)}))(A;;FA;;;BA)"#));
        // System32 as Windows ships it: TrustedInstaller owns it, CREATOR OWNER's full control and
        // the users' rights on new files pass down only (IO), which counts for an existing file's
        // folder but not for a folder RigWise is going to fill
        let sys32 = "O:S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464D:PAI(A;;0x1301bf;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;OICIIO;GA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;;0x1301bf;;;SY)(A;OICIIO;GA;;;SY)(A;;0x1301bf;;;BA)(A;OICIIO;GA;;;BA)(A;;0x1200a9;;;BU)(A;OICIIO;GXGR;;;BU)(A;OICIIO;GA;;;CO)(A;;0x1200a9;;;AC)(A;OICIIO;GXGR;;;AC)";
        assert!(admin_only_sddl_as(sys32, true));
        assert!(!admin_only_sddl_as(sys32, false));
        // users may add files to the folder itself: never
        assert!(!admin_only_sddl_as("O:BAD:AI(A;;FA;;;BA)(A;;0x1301bf;;;BU)", true));
        // Copilot 159's Installer folder in Program Files (x86)\Microsoft (AERO 15, 2026-12-19):
        // Users read and run it, one of those entries only for a Store app (XA, with a condition);
        // owner and permissions only, as sddl_of reads them
        let copilot_aero15 = r#"O:SYD:AI(A;ID;0x1200a9;;;S-1-15-3-1024-3635283841-2530182609-996808640-1887759898-3848208603-3313616867-983405619-2501854204)(A;OICIIOID;GXGR;;;S-1-15-3-1024-3635283841-2530182609-996808640-1887759898-3848208603-3313616867-983405619-2501854204)(A;ID;FA;;;SY)(A;OICIIOID;GA;;;SY)(A;OICIID;0x1200a9;;;RC)(XA;OICIID;0x1200a9;;;BU;(WIN://SYSAPPID Contains "Microsoft.MicrosoftOfficeHub_8wekyb3d8bbwe"))(A;OICIID;0x1200a9;;;S-1-15-3-930279079-3258969966-1203931420-3379063298-1496040207-3203565093-3038441310)(A;OICIID;FR;;;BU)(A;OICIID;0x1200a9;;;AC)(A;ID;FA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;CIIOID;GA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;ID;FA;;;BA)(A;OICIIOID;GA;;;BA)(A;ID;0x1200a9;;;BU)(A;OICIIOID;GXGR;;;BU)(A;OICIIOID;GA;;;CO)(A;OICIIOID;GXGR;;;AC)(A;ID;0x1200a9;;;S-1-15-2-2)(A;OICIIOID;GXGR;;;S-1-15-2-2)"#;
        assert!(admin_only_sddl_as(copilot_aero15, true));
        // a conditional entry that lets someone write counts, whatever its condition
        assert!(!admin_only_sddl_as(r#"O:BAD:P(A;;FA;;;BA)(XA;;FA;;;BU;(WIN://SYSAPPID Contains "x"))"#, true));
        assert!(admin_only_sddl_as("O:BAD:P(XD;;FA;;;WD;(Member_of {SID(BU)}))(A;;FA;;;BA)", true));
        assert!(!admin_only_sddl(""));
        assert!(!admin_only_sddl("O:BA"));
        assert_eq!(sddl_rights("DCLCRPCR"), Some(0x2 | 0x4 | 0x10 | 0x100));
        assert_eq!(sddl_rights("0x1200a9"), Some(0x1200a9));
        assert_eq!(sddl_rights("FRX"), None);
    }

    /// The folder this test runs in belongs to the user, so it isn't admin-only.
    #[test]
    fn temp_folder_is_not_admin_only() {
        let s = sddl_of(&std::env::temp_dir()).expect("SDDL of %TEMP%");
        assert!(s.starts_with("O:"), "{s}");
        assert!(!admin_only_sddl(&s), "{s}");
    }

    #[test]
    fn copy_tree_keeps_existing_files() {
        let root = std::env::temp_dir().join(format!("rigwise-copytest-{}", std::process::id()));
        let (a, b) = (root.join("old"), root.join("new"));
        fs::create_dir_all(a.join("backups").join("x")).unwrap();
        fs::write(a.join("backups").join("x").join("1.reg"), "old").unwrap();
        fs::write(a.join("settings.json"), "old").unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join("settings.json"), "new").unwrap();
        let (mut c, mut f) = (0, 0);
        copy_tree(&a.join("backups"), &b.join("backups"), &mut c, &mut f);
        copy_tree(&a.join("settings.json"), &b.join("settings.json"), &mut c, &mut f);
        assert_eq!((c, f), (1, 0));
        assert_eq!(fs::read_to_string(b.join("backups").join("x").join("1.reg")).unwrap(), "old");
        assert_eq!(fs::read_to_string(b.join("settings.json")).unwrap(), "new");
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn percents() {
        assert_eq!(percent_in("[=====                      10.0%                          ]"), Some(10.0));
        assert_eq!(percent_in("Verification 45% complete."), Some(45.0));
        assert_eq!(percent_in("验证 7% 已完成。"), Some(7.0));
        assert_eq!(percent_in("no number here"), None);
    }
    #[test]
    fn utf16_lines() {
        let s = "\r\nBeginning\r\nVerification 5% complete.\rVerification 9% complete.";
        let bytes: Vec<u8> = s.encode_utf16().flat_map(|w| w.to_le_bytes()).collect();
        let mut got = Vec::new();
        let (mut pos, mut mode) = (0usize, None);
        emit_lines(&bytes, &mut pos, &mut mode, true, &mut |l| got.push(l.to_string()));
        assert_eq!(got, vec!["Beginning", "Verification 5% complete.", "Verification 9% complete."]);
        let mut got2 = Vec::new();
        let (mut pos, mut mode) = (0usize, None);
        emit_lines(b"a\r\nb\rc", &mut pos, &mut mode, true, &mut |l| got2.push(l.to_string()));
        assert_eq!(got2, vec!["a", "b", "c"]);
    }

    #[test]
    fn temp_folder_checks() {
        let prot = vec![
            PathBuf::from(r"C:\Users\alice"),
            PathBuf::from(r"C:\Windows"),
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"D:\Docs\Desktop"),
        ];
        let bad = |p: &str| temp_dir_problem(Path::new(p), &prot).is_some();
        assert!(!bad(r"C:\Users\alice\AppData\Local\Temp\"));
        assert!(!bad(r"C:\Users\alice\AppData\Local\Temp"));
        assert!(!bad(r"\\?\C:\Users\alice\AppData\Local\Temp"));
        assert!(!bad(r"D:\TMP"));
        assert!(bad("")); // not set
        assert!(bad("Temp")); // relative
        assert!(bad(r"C:Temp")); // relative to the current folder of C:
        assert!(bad(r"D:\")); // a whole drive
        assert!(bad(r"\\?\D:\"));
        assert!(bad(r"C:\Users\alice")); // the user profile
        assert!(bad(r"c:\users\KAI\")); // case and trailing backslash do not matter
        assert!(bad(r"C:\Windows"));
        assert!(bad(r"C:\Program Files"));
        assert!(bad(r"D:\Docs")); // a parent of Desktop
        assert!(bad(r"D:\Stuff")); // not called Temp / Tmp
        assert!(bad(r"C:\Users\alice\Downloads"));
    }

    /// A key deleted while it is listed ends the list; the longest name of a value and big data fit.
    #[test]
    fn registry_lists_end() {
        use winreg::enums::*;
        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let path = format!(r"Software\RigWiseListTest{}", std::process::id());
        let (k, _) = hkcu.create_subkey(&path).unwrap();
        for n in ["b", "a"] {
            k.create_subkey(n).unwrap();
        }
        let long = "n".repeat(16_383);
        k.set_value(&long, &"long").unwrap();
        k.set_value("text", &"x").unwrap();
        k.set_value("number", &7u32).unwrap();
        k.set_raw_value("big", &winreg::RegValue { bytes: vec![5u8; 300_000].into(), vtype: REG_BINARY }).unwrap();
        k.set_raw_value("empty", &winreg::RegValue { bytes: vec![].into(), vtype: REG_SZ }).unwrap();
        let keys = sub_keys(&k);
        let mut values = key_values(&k);
        values.sort_by(|a, b| a.0.cmp(&b.0));
        hkcu.delete_subkey_all(&path).unwrap();
        // the handle is still open, the key is gone
        let t = Instant::now();
        assert!(sub_keys(&k).is_empty() && key_values(&k).is_empty());
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(values.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["big", "empty", long.as_str(), "number", "text"]);
        assert!(values[0].1.vtype == REG_BINARY && values[0].1.bytes.len() == 300_000 && values[0].1.bytes.iter().all(|b| *b == 5));
        assert_eq!(values[1..].iter().map(|(_, v)| v.to_string()).collect::<Vec<_>>(), ["", "long", "7", "x"]);
    }

    #[test]
    fn reader_threads_do_not_hang() {
        // cmd exits at once, but the ping it started keeps the output pipe open for ~10 s
        let t = Instant::now();
        let o = run("cmd.exe", &["/c", "start", "/b", "ping", "-n", "11", "127.0.0.1"], Duration::from_secs(60)).unwrap();
        assert!(!o.timed_out);
        assert!(t.elapsed() < Duration::from_secs(6), "took {:?}", t.elapsed());
        let t = Instant::now();
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/c", "start", "/b", "ping", "-n", "11", "127.0.0.1"]);
        let o = run_stream(cmd, Duration::from_secs(60), |_| {}).unwrap();
        assert!(!o.timed_out);
        assert!(t.elapsed() < Duration::from_secs(6), "took {:?}", t.elapsed());
    }

    /// A log that can't be read is an error, one without such events an empty text (read-only).
    #[test]
    #[ignore]
    fn live_events() {
        assert!(events("RigWise-no-such-log", "/q:*", 1).is_err());
        assert_eq!(events("System", "/q:*[System[Provider[@Name='RigWise-no-such-provider']]]", 5).unwrap().trim(), "");
        assert!(events("System", "/q:*", 2).unwrap().matches("<Event ").count() == 2);
    }

    #[test]
    fn a_time_limit_ends_the_program() {
        let t = Instant::now();
        let o = run("ping.exe", &["-n", "30", "127.0.0.1"], Duration::from_millis(700)).unwrap();
        assert!(o.timed_out && !o.ok());
        assert!(t.elapsed() < Duration::from_secs(6), "took {:?}", t.elapsed());
        // nor does it outlive the user's "stop"
        let (t, mut asked) = (Instant::now(), 0);
        let mut cmd = Command::new("ping.exe");
        cmd.args(["-n", "30", "127.0.0.1"]);
        let o = run_cmd_watched(cmd, Duration::from_secs(60), &mut |ran| {
            asked += 1;
            ran > Duration::from_millis(500)
        });
        assert!(o.is_ok_and(|o| o.timed_out && !o.ok()) && asked >= 3 && t.elapsed() < Duration::from_secs(6), "asked {asked} times in {:?}", t.elapsed());
        // and the end of a program isn't slept through: ten of them take well under 10 x 150 ms
        // (the fastest of three rounds, for a busy PC)
        let round = || {
            let t = Instant::now();
            for _ in 0..10 {
                assert!(run("hostname.exe", &[], Duration::from_secs(30)).unwrap().ok());
            }
            t.elapsed()
        };
        let best = (0..3).map(|_| round()).min().unwrap();
        assert!(best < Duration::from_millis(1300), "ten programs took {best:?}");
    }

    #[test]
    fn children_do_not_get_webview_folder() {
        // SAFETY: Windows environment calls are thread-safe; no other test reads this variable.
        unsafe { std::env::set_var(WEBVIEW_ENV, r"C:\ku-test-webview") };
        let o = run("cmd.exe", &["/c", "echo", "[%WEBVIEW2_USER_DATA_FOLDER%]"], Duration::from_secs(30)).unwrap();
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/c", "echo", "[%WEBVIEW2_USER_DATA_FOLDER%]"]);
        let o2 = run_stream(cmd, Duration::from_secs(30), |_| {}).unwrap();
        unsafe { std::env::remove_var(WEBVIEW_ENV) };
        assert!(!o.stdout.contains("ku-test-webview"), "{}", o.stdout);
        assert!(!o2.stdout.contains("ku-test-webview"), "{}", o2.stdout);
    }

    /// A temp folder that its program still writes to keeps its older files too.
    #[test]
    fn temp_folder_in_use_stays_whole() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let root = std::env::temp_dir().join(format!("rigwise-temp-age-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let old = SystemTime::now() - Duration::from_secs(5 * 86400);
        let backdate = |p: &Path| {
            // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS (folders)
            let f = fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(p).unwrap();
            f.set_times(fs::FileTimes::new().set_created(old).set_modified(old)).unwrap();
        };
        let files = [
            ("loose.txt", true), ("fresh.txt", false),
            (r"done\a.dat", true), (r"done\sub\b.dat", true),
            (r"busy\a.dat", true), (r"busy\sub\deep\now.dat", false),
            (r"group\gone\a.dat", true), (r"group\busy\a.dat", true), (r"group\busy\now.dat", false),
        ];
        for (rel, _) in files {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), [1u8; 10]).unwrap();
        }
        for (rel, _) in files.iter().filter(|(_, is_old)| *is_old) {
            backdate(&root.join(rel));
        }
        for d in ["done", r"done\sub", "busy", r"busy\sub", r"busy\sub\deep", "group", r"group\gone", r"group\busy"] {
            backdate(&root.join(d));
        }
        let day = Duration::from_secs(86400);
        // loose.txt, done\a.dat, done\sub\b.dat, group\gone\a.dat
        assert_eq!(dir_size_older(&root, day), (40, 4));
        assert_eq!(clear_dir(&root, day), (40, 4, 0));
        let left: Vec<bool> = files.iter().map(|(rel, _)| root.join(rel).exists()).collect();
        assert_eq!(left, [false, true, false, false, true, true, false, true, true]);
        assert!(!root.join("done").exists() && !root.join(r"group\gone").exists());
        // no age limit: everything goes
        assert_eq!(clear_dir(&root, Duration::ZERO), (50, 5, 0));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn file_age_uses_newest_time() {
        // a file just written is never old, whatever its modified time says
        let p = std::env::temp_dir().join(format!("ku_age_{}.txt", std::process::id()));
        fs::write(&p, b"x").unwrap();
        let f = fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(10 * 86400)).unwrap();
        drop(f);
        let m = fs::metadata(&p).unwrap();
        let _ = fs::remove_file(&p);
        assert!(m.modified().unwrap() < SystemTime::now() - Duration::from_secs(86400));
        assert!(!old_enough(&m, Duration::from_secs(3600)));
        assert!(old_enough(&m, Duration::ZERO));
    }

    #[test]
    fn open_files_are_not_counted_as_junk() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("rigwise-locktest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.log"), dir.join("b.tmp"));
        fs::write(&a, [0u8; 100]).unwrap();
        fs::write(&b, [0u8; 10]).unwrap();
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (110, 2));
        // a program writing a log: read + write sharing, no delete sharing
        let held = fs::OpenOptions::new().write(true).share_mode(0x1 | 0x2).open(&a).unwrap();
        assert!(!deletable(&a));
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (10, 1));
        // and clear_dir skips exactly that file
        assert_eq!(clear_dir(&dir, Duration::ZERO), (10, 1, 1));
        drop(held);
        assert!(deletable(&a));
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (100, 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_program_images_are_not_counted_as_junk() {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::FreeLibrary;
        use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_AS_IMAGE_RESOURCE};
        let dir = std::env::temp_dir().join(format!("rigwise-imagetest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("INS_test.TMP");
        let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        fs::copy(Path::new(&sys).join(r"System32\msimg32.dll"), &f).unwrap();
        let len = fs::metadata(&f).unwrap().len();
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (len, 1));
        // mapped as a program image (no code runs), like a DLL loaded into other programs: it
        // still opens for DELETE, but Windows won't delete it
        let m = unsafe { LoadLibraryExW(&HSTRING::from(f.as_os_str()), None, LOAD_LIBRARY_AS_IMAGE_RESOURCE) }.unwrap();
        assert!(!deletable(&f));
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (0, 0));
        assert_eq!(clear_dir(&dir, Duration::ZERO), (0, 0, 1));
        unsafe { FreeLibrary(m) }.unwrap();
        assert!(deletable(&f));
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (len, 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_only_files_still_count_as_junk() {
        let dir = std::env::temp_dir().join(format!("rigwise-rotest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("ro.tmp");
        fs::write(&f, [0u8; 50]).unwrap();
        let mut perm = fs::metadata(&f).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&f, perm).unwrap();
        assert!(deletable(&f));
        assert_eq!(dir_size_older(&dir, Duration::ZERO), (50, 1));
        assert_eq!(clear_dir(&dir, Duration::ZERO), (50, 1, 0));
        let _ = fs::remove_dir_all(&dir);
    }
}

/// One text entry of a file's version information ("CompanyName", "ProductVersion"), trimmed;
/// "" when the file has none. The file's own languages first, then US English / neutral.
pub fn version_string(path: &str, key: &str) -> String {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows::core::HSTRING;
    let p = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&p, None);
        if size == 0 {
            return String::new();
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(&p, None, size, data.as_mut_ptr() as *mut _).is_err() {
            return String::new();
        }
        let query = |sub: &str| -> Option<(*const u8, u32)> {
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from(sub), &mut ptr, &mut len)
                .as_bool()
                .then_some((ptr as *const u8, len))
                .filter(|(p, l)| !p.is_null() && *l > 0)
        };
        let mut langs = vec![];
        if let Some((ptr, len)) = query("\\VarFileInfo\\Translation") {
            for i in 0..(len as usize / 4) {
                let b = std::slice::from_raw_parts(ptr.add(i * 4), 4);
                langs.push(format!("{:04x}{:04x}", u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]])));
            }
        }
        langs.extend(["040904b0".to_string(), "040904e4".to_string(), "000004b0".to_string()]);
        for l in langs {
            if let Some((ptr, len)) = query(&format!("\\StringFileInfo\\{l}\\{key}")) {
                let w = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                let s = String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
                let s = s.trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
        String::new()
    }
}
