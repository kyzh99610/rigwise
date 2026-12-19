//! 卸载 on the installed-programs list (软件更新 page): the program's own uninstaller, with its
//! window, the way Windows' Installed apps page runs it, then a check that the entry is gone.
//! Nothing is removed silently and nothing is removed by RigWise itself: the uninstaller asks
//! its own questions, the user may cancel it, and leftovers it misses (an uninstall entry
//! pointing at nothing) are for the registry page, with its .reg backup.
//!
//! - MSI products run `msiexec /X{ProductCode}` from System32 (Windows Installer's own question
//!   and restore point), whatever their UninstallString says (/I opens the repair dialog).
//! - An entry under HKCU, which any program running as the user may write, runs with the user's
//!   normal rights (`elevation::spawn_as_user_suspended`), never with the elevated app's: otherwise
//!   a planted "uninstall" command would run as administrator at the user's click.
//! - The elevated app gives an uninstaller a fresh TEMP in its admin-only folder: NSIS and Inno
//!   uninstallers copy themselves to %TEMP% and run that copy, which a normal-rights program could
//!   swap in the user's own %TEMP%.
//! - Every uninstaller starts in System32, not in its own folder, which it could then not delete.
//! - The uninstaller joins a job object before it runs and RigWise waits until every process it
//!   started has ended (the NSIS copy outlives the uninstaller that started it), at most 2 h;
//!   nothing is ever killed.
//! - Never offered: entries Windows marks NoRemove, RigWise itself and the WebView2 runtime (the
//!   window RigWise and many other programs draw in).

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::apps;
use crate::progress::Reporter;
use crate::util::{self, log};

/// What the window asks to uninstall: one entry of the installed list, as it showed it.
#[derive(Deserialize, Clone, Debug)]
pub struct Target {
    pub key_name: String,
    pub scope: String,
    pub x86: bool,
}

/// How an uninstaller is started: the exe and the rest of the command line as written.
#[derive(Debug, PartialEq)]
pub(crate) struct Plan {
    pub exe: PathBuf,
    pub args: String,
    pub msi: bool,
}

/// Programs that must not be uninstalled from here (compared by DisplayName).
pub(crate) fn protected(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("webview2") || n.split(|c: char| !c.is_alphanumeric()).any(|w| w == "rigwise")
}

/// A product code ("{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}") in a command line, upper case.
fn product_code(s: &str) -> Option<String> {
    s.char_indices().find_map(|(i, _)| s.get(i..i + 38).filter(|c| apps::is_guid_key(c)).map(str::to_uppercase))
}

/// The uninstaller for an entry: UninstallString (environment variables expanded), or msiexec
/// for an MSI product. None when there is nothing to run.
pub(crate) fn plan(uninstall: &str, windows_installer: bool, key_name: &str) -> Option<Plan> {
    let sys32 = PathBuf::from(util::windir()).join("System32");
    let msi = |code: String| Plan { exe: sys32.join("msiexec.exe"), args: format!("/X{code}"), msi: true };
    if windows_installer && apps::is_guid_key(key_name) {
        return Some(msi(key_name.to_uppercase()));
    }
    let cmd = util::expand_env(uninstall.trim());
    let (exe, args) = split_command(&cmd, &sys32)?;
    if exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("msiexec.exe")) {
        return product_code(&args).map(msi);
    }
    Some(Plan { exe, args, msi: false })
}

/// Exe and arguments of a command line. A quoted exe ends at its quote; an unquoted one at the
/// first ".exe" followed by a space or the end (never at a space before it: "D:\Games\My Game\
/// unins000.exe" must not run a planted "D:\Games\My.exe", which CreateProcess would try first).
/// A bare name (MsiExec.exe) is looked up in System32 only.
fn split_command(cmd: &str, sys32: &Path) -> Option<(PathBuf, String)> {
    let cmd = cmd.trim();
    let (exe, rest) = if let Some(r) = cmd.strip_prefix('"') {
        let end = r.find('"')?;
        (&r[..end], &r[end + 1..])
    } else {
        let low = cmd.to_ascii_lowercase();
        let end = low.match_indices(".exe").map(|(i, _)| i + 4).find(|&e| e == cmd.len() || cmd[e..].starts_with(' '))?;
        (&cmd[..end], &cmd[end..])
    };
    let p = PathBuf::from(exe.trim());
    let p = if p.is_absolute() {
        p
    } else if p.components().count() == 1 {
        sys32.join(p)
    } else {
        return None;
    };
    p.is_file().then(|| (p, rest.trim().to_string()))
}

/// The registry path of an entry's key, and whether it still exists.
fn entry_key(t: &Target) -> (winreg::HKEY, String) {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let hive = if t.scope == "user" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    let base = if t.x86 { apps::UNINSTALL_WOW } else { apps::UNINSTALL };
    (hive, format!(r"{base}\{}", t.key_name))
}

pub(crate) fn entry_exists(t: &Target) -> bool {
    let (hive, path) = entry_key(t);
    winreg::RegKey::predef(hive).open_subkey_with_flags(path, winreg::enums::KEY_READ).is_ok()
}

/// Run an uninstaller in a job object and wait until it and everything it started have ended (or
/// 2 h): (ended, exit code of the first process).
fn run_wait(p: &Plan, as_user: bool, temp: Option<&Path>) -> Result<(bool, Option<i32>), String> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION};
    use windows::Win32::System::Threading::{GetExitCodeProcess, ResumeThread, CREATE_SUSPENDED};

    // started in System32, never in its own folder: a process's working folder can't be deleted
    // while it runs, so Copilot 159's uninstaller (Chromium's setup.exe) deleted every file, could
    // not delete its empty Installer folder, which its own first process was waiting in, and ended
    // with 20 (UNINSTALL_FAILED), leaving Copilot\Application\159.0.4402.55\Installer behind
    let sys32 = PathBuf::from(util::windir()).join("System32");
    let dir = sys32.as_path();
    let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.map_err(|e| e.to_string())?;
    let job = crate::elevation::Owned(job);
    // the first process, for its exit code: started with the user's token, or by Command
    let mut first: Option<crate::elevation::Owned> = None;
    let mut child: Option<std::process::Child> = None;
    if as_user {
        let line = format!("\"{}\" {}", p.exe.display(), p.args);
        let (proc, thread) = crate::elevation::spawn_as_user_suspended(line.trim(), dir)?;
        if unsafe { AssignProcessToJobObject(job.0, proc.0) }.is_err() || unsafe { ResumeThread(thread.0) } == u32::MAX {
            let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(proc.0, 1) };
            return Err(tr!("无法启动卸载程序：{e}", e = "job"));
        }
        first = Some(proc);
    } else {
        let mut cmd = std::process::Command::new(&p.exe);
        cmd.raw_arg(&p.args).current_dir(dir).env_remove("WEBVIEW2_USER_DATA_FOLDER").creation_flags(CREATE_SUSPENDED.0);
        if let Some(t) = temp {
            cmd.env("TEMP", t).env("TMP", t);
        }
        let c = cmd.spawn().map_err(|e| tr!("无法启动卸载程序：{e}", e))?;
        let h = HANDLE(c.as_raw_handle());
        if unsafe { AssignProcessToJobObject(job.0, h) }.is_err() || !util::resume_threads(c.id()) {
            let mut c = c;
            let _ = c.kill();
            return Err(tr!("无法启动卸载程序：{e}", e = "job"));
        }
        child = Some(c);
    }
    let active = || {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe { QueryInformationJobObject(Some(job.0), JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, std::mem::size_of_val(&info) as u32, None) }.is_ok();
        ok && info.ActiveProcesses > 0
    };
    let start = Instant::now();
    let ended = loop {
        if !active() {
            break true;
        }
        if start.elapsed() > Duration::from_secs(2 * 3600) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let code = match (child.as_mut(), &first) {
        (Some(c), _) => c.try_wait().ok().flatten().and_then(|s| s.code()),
        (None, Some(h)) => {
            let mut code = 0u32;
            // 259 = STILL_ACTIVE
            unsafe { GetExitCodeProcess(h.0, &mut code) }.ok().map(|_| code as i32).filter(|&c| c != 259)
        }
        (None, None) => None,
    };
    Ok((ended, code))
}

/// Uninstall one program of the installed list with its own uninstaller (see the module comment).
pub fn uninstall(t: &Target, rep: &Reporter) -> Result<String, String> {
    uninstall_as(t, rep, &t.key_name)
}

/// `uninstall`, with its progress reported under `item` (the update row of 卸载旧版并装上新版).
pub fn uninstall_as(t: &Target, rep: &Reporter, item: &str) -> Result<String, String> {
    use winreg::RegKey;
    let list = apps::installed_apps();
    let app = list
        .iter()
        .find(|a| a.key_name == t.key_name && a.scope == t.scope && a.x86 == t.x86)
        .ok_or_else(|| tr!("找不到这个软件了，请重新扫描"))?;
    let name = app.name.clone();
    if !app.removable {
        return Err(tr!("{name} 不能在这里卸载", name));
    }
    let (hive, path) = entry_key(t);
    let k = RegKey::predef(hive).open_subkey_with_flags(&path, winreg::enums::KEY_READ).map_err(|_| tr!("找不到这个软件了，请重新扫描"))?;
    let p = plan(&apps::reg_str(&k, "UninstallString"), apps::reg_u32(&k, "WindowsInstaller") == 1, &t.key_name)
        .ok_or_else(|| tr!("找不到 {name} 的卸载程序，可能已经被删掉了。这条残留记录可以在“注册表”页清掉", name))?;
    let admin = util::is_admin();
    let user_entry = t.scope == "user";
    if !user_entry && !admin {
        return Err("NEED_ADMIN".into());
    }
    // a machine-wide entry runs its uninstaller elevated only when no normal-rights program could
    // have swapped that exe or put a DLL beside it; one in a folder users can write (Steam's, whose
    // games all uninstall through steam.exe) runs with the user's normal rights instead
    let dir = p.exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let exposed = admin && !user_entry && !(util::admin_only(&p.exe) == Some(true) && util::admin_only(&dir) == Some(true));
    if exposed {
        log(&tr!("卸载 {name}：卸载程序 {exe} 所在的文件夹普通程序也能改，只用普通权限运行它", name, exe = p.exe.display().to_string()));
    }
    // a per-user entry runs with the user's normal rights (see the module comment)
    let as_user = (user_entry && admin) || exposed;
    let temp = if admin && !as_user {
        let base = util::private_dir().ok_or_else(|| tr!("机灵自己的数据文件夹权限没设置好"))?;
        let d = util::installer_temp(&base.join(format!("uninstall-{}", util::stamp_ms())));
        if !d.is_dir() {
            return Err(tr!("无法启动卸载程序：{e}", e = d.display().to_string()));
        }
        Some(d)
    } else {
        None
    };
    log(&tr!("卸载 {name}：{exe} {args}", name, exe = p.exe.display().to_string(), args = p.args.clone()));
    rep.send(item, "install", &tr!("{name} 的卸载程序已经打开：请在它的窗口里按提示操作，机灵会等它结束", name));
    let r = run_wait(&p, as_user, temp.as_deref());
    if let Some(d) = &temp {
        let _ = std::fs::remove_dir_all(d);
    }
    let (ended, code) = r.map_err(|e| {
        if exposed {
            tr!("{name} 的卸载程序放在普通程序也能改动的文件夹里（{dir}），为了安全机灵只用普通权限运行它，但它没能启动（它可能要管理员权限）：{e}。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name, dir = dir.display().to_string(), e)
        } else if as_user {
            tr!("{name} 是只给你这个账户装的软件，要用普通权限卸载，但没能启动：{e}。可以在 Windows 设置 → 应用 → 安装的应用 里卸载它", name, e)
        } else {
            e
        }
    })?;
    let gone = !entry_exists(t);
    let msg = if gone {
        tr!("{name} 已经卸载", name)
    } else if !ended {
        tr!("等了 2 小时卸载程序还没结束，机灵不再等了。{name} 还在已安装列表里", name)
    } else if matches!(code, Some(1602) | Some(1223)) {
        tr!("卸载已取消，{name} 还在", name)
    } else if matches!(code, Some(3010) | Some(1641)) {
        tr!("{name} 要重启电脑后才能卸载干净", name)
    } else {
        tr!("卸载程序已经结束，但 {name} 还在已安装列表里：可能是在它的窗口里取消了，或者要重启电脑后才能删完", name)
    };
    log(&tr!("卸载 {name}：{msg}（返回 {code}）", name, msg = msg.clone(), code = code.map(|c| c.to_string()).unwrap_or_else(|| "-".into())));
    if gone || matches!(code, Some(3010) | Some(1641)) {
        Ok(msg)
    } else {
        Err(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstall_commands() {
        let sys32 = PathBuf::from(util::windir()).join("System32");
        let msiexec = sys32.join("msiexec.exe");
        let guid = "{5FCE6D76-F5DC-37AB-B2B8-22AB8CEDB1D4}";
        // an MSI product: /X with the product code, whatever the entry says
        assert_eq!(plan(&format!("MsiExec.exe /I{guid}"), true, guid), Some(Plan { exe: msiexec.clone(), args: format!("/X{guid}"), msi: true }));
        assert_eq!(plan(&format!("MsiExec.exe /X{}", guid.to_lowercase()), false, "Some App"), Some(Plan { exe: msiexec.clone(), args: format!("/X{guid}"), msi: true }));
        assert_eq!(plan("MsiExec.exe /X", false, "Some App"), None);
        // a quoted exe with arguments, and one with %SystemRoot%
        let cmd = sys32.join("cmd.exe");
        let quoted = format!("\"{}\" /c echo", cmd.display());
        assert_eq!(plan(&quoted, false, "x"), Some(Plan { exe: cmd.clone(), args: "/c echo".into(), msi: false }));
        assert_eq!(plan(r"%SystemRoot%\System32\cmd.exe /c echo", false, "x").map(|p| p.args), Some("/c echo".into()));
        // unquoted with spaces: up to ".exe", never a shorter planted name
        let dir = std::env::temp_dir().join(format!("rigwise uninstall {}", std::process::id()));
        std::fs::create_dir_all(dir.join("My Game")).unwrap();
        let real = dir.join("My Game").join("unins000.exe");
        std::fs::write(&real, b"x").unwrap();
        std::fs::write(dir.join("My.exe"), b"x").unwrap();
        let p = plan(&format!("{} /SILENT", real.display()), false, "x").unwrap();
        assert_eq!((p.exe, p.args.as_str()), (real.clone(), "/SILENT"));
        // missing uninstaller, relative paths, nothing at all
        assert_eq!(plan(r"C:\Nowhere\uninst.exe", false, "x"), None);
        assert_eq!(plan(r"tools\uninst.exe", false, "x"), None);
        assert_eq!(plan("", false, "x"), None);
        let _ = std::fs::remove_dir_all(&dir);
        // what can't be uninstalled here
        assert!(protected("Microsoft Edge WebView2 Runtime") && protected("RigWise") && protected("机灵 RigWise"));
        assert!(!protected("RigWiser Tools") && !protected("Google Chrome"));
    }

    /// A folder that is a running process's working folder can't be deleted (what left Copilot's
    /// empty Installer folder behind), and an uninstaller now starts in System32 instead of its own.
    #[test]
    fn uninstaller_starts_outside_its_folder() {
        let root = std::env::temp_dir().join(format!("rigwise-uninstall-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("App").join("Installer");
        std::fs::create_dir_all(&app).unwrap();
        let sys32 = PathBuf::from(util::windir()).join("System32");
        let exe = app.join("setup.exe");
        std::fs::copy(sys32.join("cmd.exe"), &exe).unwrap();
        // the cause: an empty folder that a running process works in can't be deleted
        let held = root.join("held");
        std::fs::create_dir(&held).unwrap();
        let mut c = std::process::Command::new(&exe).args(["/c", "ping -n 4 127.0.0.1 >nul"]).current_dir(&held).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let deleted = std::fs::remove_dir(&held).is_ok();
        let _ = c.kill();
        let _ = c.wait();
        assert!(!deleted, "a running process's working folder was deleted");
        // the fix: run_wait starts it in System32, so it writes System32 as its working folder
        let out = root.join("cwd.txt");
        let p = Plan { exe: exe.clone(), args: format!("/c cd > \"{}\"", out.display()), msi: false };
        let (ended, code) = run_wait(&p, false, None).unwrap();
        assert!(ended && code == Some(0), "{ended} {code:?}");
        let cwd = std::fs::read_to_string(&out).unwrap();
        assert!(cwd.trim().eq_ignore_ascii_case(&sys32.display().to_string()), "{cwd}");
        std::fs::remove_file(&exe).unwrap();
        assert!(std::fs::remove_dir(&app).is_ok(), "its own folder is free once it has ended");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Which machine-wide uninstallers on this PC the elevated app would run (their exe and folder
    /// admin-only): `cargo test --lib live_uninstall_admin_only -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_uninstall_admin_only() {
        use winreg::RegKey;
        for a in apps::installed_apps().iter().filter(|a| a.removable && a.scope == "machine") {
            let t = Target { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86 };
            let (hive, path) = entry_key(&t);
            let Ok(k) = RegKey::predef(hive).open_subkey(&path) else { continue };
            let Some(p) = plan(&apps::reg_str(&k, "UninstallString"), apps::reg_u32(&k, "WindowsInstaller") == 1, &t.key_name) else { continue };
            let dir = p.exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            println!("{:<5} {:<5} {} · {}", format!("{:?}", util::admin_only(&p.exe)), format!("{:?}", util::admin_only(&dir)), a.name, p.exe.display());
        }
    }
}
