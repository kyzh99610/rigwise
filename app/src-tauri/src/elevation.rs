//! Administrator rights at start, and the "please quit" signal from the installer.
//!
//! The exe is `asInvoker` (app.manifest), so Windows starts it with the user's normal rights.
//! On an administrator account (split UAC token) the first thing a release build does is ask
//! Windows for an elevated copy of itself (ShellExecuteEx "runas"): "是" → the elevated copy runs
//! and this process ends before it opens anything; "否" → this process carries on in normal-rights
//! mode (scan only, with the "以管理员身份重新打开" banner). Standard users are never asked at start.
//! The setting `ask_admin_on_start` turns the question off.
//!
//! The per-user installer up to 0.6.4 ran with normal rights and could not close an elevated
//! RigWise (Restart Manager reports "permission denied" and Tauri's template gives up); the
//! per-machine installer is elevated, but Tauri's check would simply end RigWise, also in the
//! middle of an install. Every running RigWise therefore waits on a named event that
//! `nsis/hooks.nsh` signals before it installs or uninstalls: an idle RigWise quits, a busy one
//! stays and the installer offers 重试.

use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, ERROR_ELEVATION_REQUIRED, HANDLE, HLOCAL, HWND, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ACCESS_MASK, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType,
    TokenElevationTypeFull, TokenElevationTypeLimited,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenEventW, OpenProcessToken, ResetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::{HSTRING, PCWSTR, w};

use crate::{settings, tray, util};

/// Given to the elevated copy: it never asks again, and a single-instance check can tell this
/// hand-over (the old process may still be closing) from a second start.
pub const RELAUNCHED_ARG: &str = "--elevated-relaunch";
/// Start in normal-rights mode without asking.
pub const NO_ELEVATE_ARG: &str = "--no-elevate";
/// The event `nsis/hooks.nsh` signals. `Local\` = this logon session only.
const QUIT_EVENT: &str = r"Local\RigWise-Quit";
/// SYSTEM and Administrators get full access; interactive users may only signal and wait on it
/// (EVENT_MODIFY_STATE | SYNCHRONIZE, all the installer hooks use). Its integrity label is Medium:
/// an event an elevated process creates is labelled High by default, and a normal-rights installer
/// (up to 0.6.4) could then not signal it ("no write up").
const QUIT_EVENT_SDDL: PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100002;;;IU)S:(ML;;NW;;;ME)");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Elevation {
    /// Running elevated.
    Full,
    /// Administrator account, running with the filtered (normal-rights) token: can elevate with a click.
    Limited,
    /// No split token: a standard user (not elevated), or UAC is off / the built-in Administrator
    /// (then elevated already, `util::is_admin()` tells which).
    Default,
}

/// The process token's elevation type (TokenElevationType).
pub fn elevation() -> Option<Elevation> {
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut t = TOKEN_ELEVATION_TYPE(0);
        let mut len = 0u32;
        let r = GetTokenInformation(
            tok,
            TokenElevationType,
            Some(&mut t as *mut TOKEN_ELEVATION_TYPE as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut len,
        );
        let _ = CloseHandle(tok);
        r.ok()?;
        Some(if t == TokenElevationTypeFull {
            Elevation::Full
        } else if t == TokenElevationTypeLimited {
            Elevation::Limited
        } else {
            Elevation::Default
        })
    }
}

/// Makes Administrators the default owner of what this elevated process, and every program it
/// starts, creates. Returns the owner it replaced (SID text), None when nothing changed.
///
/// UAC's elevated token normally names Administrators, but a RigWise started by another elevated
/// program may inherit a token whose default owner is the signed-in user. Found on the BD790i
/// (2026-12-19): a development build started from the elevated Claude desktop app (an MSIX
/// package) updated CPU-Z 2.20 → 3.02.1, and every file its installer put in
/// `Program Files\CPUID\CPU-Z` belonged to the user, who then had full control through Program
/// Files' CREATOR OWNER entry, so a normal-rights program could replace its uninstaller. The
/// 13900KS's elevated shell inside that app creates files owned by the user, too. Windows lets a
/// process pick any of its token's groups that carry SE_GROUP_OWNER as the default owner, and
/// Administrators carries it in an elevated token.
pub fn own_files_to_admins() -> Option<String> {
    use windows::Win32::Security::{
        CreateWellKnownSid, EqualSid, GetLengthSid, PSID, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_OWNER,
        TokenGroups, TokenOwner, WinBuiltinAdministratorsSid,
    };
    // winnt.h (the windows crate has it only in a feature RigWise doesn't otherwise need)
    const SE_GROUP_OWNER: u32 = 0x8;
    if !util::is_admin() {
        return None;
    }
    // a token information block in a buffer aligned for the pointers in it
    unsafe fn info(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
        let mut len = 0u32;
        let _ = unsafe { GetTokenInformation(tok, class, None, 0, &mut len) };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        unsafe { GetTokenInformation(tok, class, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), len, &mut len) }.ok()?;
        Some(buf)
    }
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut tok).ok()?;
        let tok = Owned(tok);
        let mut ba = vec![0u64; 9]; // SECURITY_MAX_SID_SIZE is 68 bytes
        let mut n = (ba.len() * 8) as u32;
        let ba_sid = PSID(ba.as_mut_ptr() as *mut core::ffi::c_void);
        CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(ba_sid), &mut n).ok()?;
        let owner_buf = info(tok.0, TokenOwner)?;
        let owner = (*(owner_buf.as_ptr() as *const TOKEN_OWNER)).Owner;
        if EqualSid(owner, ba_sid).is_ok() {
            return None;
        }
        let groups_buf = info(tok.0, TokenGroups)?;
        let g = &*(groups_buf.as_ptr() as *const TOKEN_GROUPS);
        let list = std::slice::from_raw_parts(g.Groups.as_ptr(), g.GroupCount as usize);
        if !list.iter().any(|x| EqualSid(x.Sid, ba_sid).is_ok() && x.Attributes & SE_GROUP_OWNER != 0) {
            return None;
        }
        let old = sid_text(std::slice::from_raw_parts(owner.0 as *const u8, GetLengthSid(owner) as usize)).unwrap_or_default();
        let new = TOKEN_OWNER { Owner: ba_sid };
        SetTokenInformation(tok.0, TokenOwner, &new as *const TOKEN_OWNER as *const core::ffi::c_void, std::mem::size_of::<TOKEN_OWNER>() as u32).ok()?;
        Some(old)
    }
}

#[derive(Debug)]
pub enum RelaunchError {
    /// The user clicked "否" (or closed the UAC prompt).
    Cancelled,
    Other(String),
}

impl RelaunchError {
    pub fn message(&self) -> String {
        match self {
            RelaunchError::Cancelled => tr!("没有获得管理员权限（可能在弹窗里点了“否”）"),
            RelaunchError::Other(e) => tr!("没能以管理员身份重新打开：{e}", e),
        }
    }
}

/// One command-line argument, quoted the way CommandLineToArgvW reads it back.
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from('"');
    let mut slashes = 0usize;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// The parameters for the elevated copy: this process's own arguments plus `RELAUNCHED_ARG`.
fn relaunch_params(args: &[OsString]) -> String {
    let mut v: Vec<String> = args.iter().map(|a| quote_arg(&a.to_string_lossy())).collect();
    if !args.iter().any(|a| a == RELAUNCHED_ARG) {
        v.push(RELAUNCHED_ARG.to_string());
    }
    v.join(" ")
}

/// Start this program again with administrator rights (Windows shows the UAC prompt; standard
/// users are asked for an administrator's password). Returns once the user has answered, with the
/// new process (handle value; give it to `wait_and_close` or `close`) when Windows hands one back.
pub fn relaunch_elevated() -> Result<Option<isize>, RelaunchError> {
    let exe = std::env::current_exe().map_err(|e| RelaunchError::Other(e.to_string()))?;
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Development builds: RIGWISE_ADMIN_DEBUG_PORT asks for a debugging port in the admin window
    // (lib.rs). The environment doesn't cross the elevation, so it goes on the command line.
    if cfg!(debug_assertions) {
        args.retain(|a| !a.to_string_lossy().starts_with("--debug-port="));
        if let Some(p) = std::env::var("RIGWISE_ADMIN_DEBUG_PORT").ok().and_then(|p| p.parse::<u16>().ok()) {
            args.push(format!("--debug-port={p}").into());
        }
    }
    run_as_admin(exe.as_os_str(), &relaunch_params(&args), std::env::current_dir().ok().as_deref())
}

/// Start `file` with administrator rights the way Explorer's "以管理员身份运行" does (UAC prompt;
/// standard users are asked for an administrator's password; no prompt when this process is
/// elevated already). Our environment doesn't cross the elevation. Returns once the user has
/// answered, with the new process (handle value; give it to `wait_and_close` or `close`) when
/// Windows hands one back.
pub fn run_as_admin(file: &std::ffi::OsStr, params: &str, dir: Option<&std::path::Path>) -> Result<Option<isize>, RelaunchError> {
    run_as_admin_for(HWND::default(), file, params, dir).map_err(|e| if e.code() == ERROR_CANCELLED.to_hresult() { RelaunchError::Cancelled } else { RelaunchError::Other(win_err(&e)) })
}

/// `run_as_admin` on behalf of a window (none = `HWND::default()`): Windows shows the UAC prompt at once
/// when that window is in front, otherwise only a flashing button on the taskbar.
fn run_as_admin_for(window: HWND, file: &std::ffi::OsStr, params: &str, dir: Option<&std::path::Path>) -> windows::core::Result<Option<isize>> {
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = HSTRING::from(file);
    let params = HSTRING::from(params);
    let dir = dir.map(|d| HSTRING::from(d.as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: the caller may exit right after this returns
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        hwnd: window,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }?;
    Ok((!info.hProcess.is_invalid()).then_some(info.hProcess.0 as isize))
}

/// Why a program didn't start with normal rights.
#[derive(Debug)]
pub enum SpawnError {
    /// It only runs with administrator rights (its manifest says so): CreateProcess refuses it with
    /// error 740 and leaves the question to the caller; ShellExecuteEx asks it (`ask_admin_line`).
    NeedsAdmin,
    Other(String),
}

/// Whether CreateProcess refused a program because it needs administrator rights (740).
pub fn needs_admin(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED.0 as i32)
}

/// The argument of the helper below.
pub const ASK_ADMIN_ARG: &str = "--ask-admin";
/// In an exit code of `ask_admin_helper`: the rest is Windows' error, the program never ran. The bit is
/// the one Windows leaves to applications (winerror.h, "customer code flag").
const ASK_ADMIN_FAILED: u32 = 0x2000_0000;

/// The arguments that make RigWise.exe the helper for `file params`: the window the question belongs
/// to, the program and its parameters, each as CommandLineToArgvW gives them back unchanged.
pub fn ask_admin_args(window: isize, file: &std::path::Path, params: &str) -> String {
    format!("{ASK_ADMIN_ARG} {window} {} {}", quote_arg(&file.to_string_lossy()), quote_arg(params))
}

/// `RigWise.exe --ask-admin <window> <program> <parameters>`: a one-shot copy with the user's normal
/// rights that has Windows ask for administrator rights for a program (UAC names it and its
/// publisher) and waits for it. The elevated app can't ask itself: what it starts is elevated without
/// a question, and a command any program could have planted must not get that. The exit code is the
/// program's, 1223 after "否", or `ASK_ADMIN_FAILED` with Windows' error.
pub fn ask_admin_helper(args: &[String]) -> i32 {
    use windows::Win32::System::Threading::GetExitCodeProcess;
    let [window, file, params, ..] = args else { return ASK_ADMIN_FAILED as i32 };
    let window = HWND(window.parse::<isize>().unwrap_or(0) as *mut std::ffi::c_void);
    let sys32 = std::path::PathBuf::from(util::windir()).join("System32");
    match run_as_admin_for(window, file.as_ref(), params, Some(&sys32)) {
        Ok(Some(p)) => {
            let p = Owned(HANDLE(p as *mut std::ffi::c_void));
            let mut code = 0u32;
            unsafe { WaitForSingleObject(p.0, INFINITE) };
            if unsafe { GetExitCodeProcess(p.0, &mut code) }.is_ok() { code as i32 } else { 0 }
        }
        Ok(None) => 0,
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => ERROR_CANCELLED.0 as i32,
        Err(e) => (ASK_ADMIN_FAILED | (e.code().0 as u32 & 0xFFFF)) as i32,
    }
}

/// Windows' reason in an exit code of `ask_admin_helper` that means the program never ran.
pub fn ask_admin_failure(code: i32) -> Option<String> {
    let code = code as u32;
    (code & 0xFFFF_0000 == ASK_ADMIN_FAILED).then(|| win_err(&windows::core::Error::from_hresult(windows::Win32::Foundation::WIN32_ERROR(code & 0xFFFF).to_hresult())))
}

/// RigWise's own window when it is the one in front, else 0.
pub fn front_window() -> isize {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let front = unsafe { GetForegroundWindow() };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
    if pid == std::process::id() { front.0 as isize } else { 0 }
}

/// Let a process RigWise started put its window in front; Windows allows that only while RigWise is
/// in front itself.
pub fn may_come_to_front(process: HANDLE) {
    use windows::Win32::System::Threading::GetProcessId;
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    let _ = unsafe { AllowSetForegroundWindow(GetProcessId(process)) };
}

/// Windows' text for an error, or its code when Windows has none (the start-up prompt ended without
/// "否" once logged "启动时请求管理员权限没成功（）").
fn win_err(e: &windows::core::Error) -> String {
    let m = e.message();
    if m.trim().is_empty() { format!("{:#010X}", e.code().0 as u32) } else { m }
}

/// An argument `run_as_user` can pass through `cmd /c`: nothing cmd would read as syntax.
fn cmd_safe(a: &str) -> bool {
    !a.is_empty() && !a.contains(['&', '|', '<', '>', '^', '%', '!', '"', '\r', '\n'])
}

/// `program args > "out" 2>&1` for `cmd /d /s /c "…"` (/s: cmd takes off the outer quotes and
/// leaves the rest as it is). None if a part holds a character cmd would read as syntax: winget
/// IDs and versions never do. Pure: also used by the tests.
fn user_cmd_line(program: &str, args: &[String], out: &str) -> Option<String> {
    if !(cmd_safe(program) && cmd_safe(out) && args.iter().all(|a| cmd_safe(a))) {
        return None;
    }
    let q = |a: &str| if a.contains([' ', '\t']) { format!("\"{a}\"") } else { a.to_string() };
    let words: Vec<String> = std::iter::once(program).chain(args.iter().map(|a| a.as_str())).map(q).collect();
    Some(format!("cmd.exe /d /s /c \"{} > \"{out}\" 2>&1\"", words.join(" ")))
}

/// The user SID of a token, as bytes (to compare two tokens).
unsafe fn token_user(token: HANDLE) -> Option<Vec<u8>> {
    use windows::Win32::Security::{GetLengthSid, TOKEN_USER, TokenUser};
    let mut len = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    unsafe { GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), len, &mut len) }.ok()?;
    let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    let n = unsafe { GetLengthSid(sid) } as usize;
    Some(unsafe { std::slice::from_raw_parts(sid.0 as *const u8, n) }.to_vec())
}

/// A handle that is closed when dropped.
pub struct Owned(pub HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// The access token of the desktop shell (Explorer).
fn shell_token(access: TOKEN_ACCESS_MASK) -> Result<Owned, String> {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    unsafe {
        let shell = GetShellWindow();
        let mut pid = 0u32;
        if !shell.is_invalid() {
            GetWindowThreadProcessId(shell, Some(&mut pid));
        }
        if pid == 0 {
            return Err(tr!("找不到桌面（资源管理器没有运行）"));
        }
        let process = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|e| win_err(&e))?);
        let mut t = HANDLE::default();
        OpenProcessToken(process.0, access, &mut t).map_err(|e| win_err(&e))?;
        Ok(Owned(t))
    }
}

/// Whether the desktop belongs to another account than the one RigWise runs as: a standard user typed
/// an administrator's password. False when that can't be told (no desktop, a token Windows won't open).
pub fn desktop_of_another_user() -> bool {
    let Ok(shell) = shell_token(TOKEN_QUERY) else { return false };
    let mut own = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own) }.is_err() {
        return false;
    }
    let own = Owned(own);
    let (me, desktop) = unsafe { (token_user(own.0), token_user(shell.0)) };
    me.is_some() && desktop.is_some() && me != desktop
}

/// What SHGetKnownFolderPath needs of a token.
const FOLDERS: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(TOKEN_QUERY.0 | windows::Win32::Security::TOKEN_IMPERSONATE.0);

#[cfg(test)]
pub fn with_desktop<T>(f: impl FnOnce(HANDLE) -> T) -> Result<T, String> {
    shell_token(FOLDERS).map(|t| f(t.0))
}

/// Runs `f` with the token of the account whose desktop this is, when that is another one than RigWise's
/// (as above). Ok(None) = the same account; an error when it can't be told.
pub fn other_desktop<T>(f: impl FnOnce(HANDLE) -> T) -> Result<Option<T>, String> {
    let shell = shell_token(FOLDERS)?;
    let mut own = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own) }.map_err(|e| win_err(&e))?;
    let own = Owned(own);
    match unsafe { (token_user(own.0), token_user(shell.0)) } {
        (Some(me), Some(desktop)) => Ok((me != desktop).then(|| f(shell.0))),
        _ => Err("no account in the token".into()),
    }
}

/// The signed-in user's normal-rights token, taken from the desktop shell (Explorer) as a primary
/// token for CreateProcessWithTokenW, and that user's SID (bytes). Only when Explorer belongs to
/// the same user as this process and isn't elevated: a standard user who typed an administrator's
/// password runs us as that administrator, and the desktop's token then belongs to someone else.
fn desktop_token() -> Result<(Owned, Vec<u8>), String> {
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_ELEVATION, TokenElevation, TokenPrimary,
    };
    let shell_token = shell_token(TOKEN_DUPLICATE | TOKEN_QUERY)?;
    unsafe {
        let mut el = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        GetTokenInformation(
            shell_token.0,
            TokenElevation,
            Some(&mut el as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .map_err(|e| win_err(&e))?;
        if el.TokenIsElevated != 0 {
            return Err(tr!("桌面本身就以管理员身份运行"));
        }
        let mut own = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own).map_err(|e| win_err(&e))?;
        let own = Owned(own);
        let (me, desktop_user) = (token_user(own.0), token_user(shell_token.0));
        if me.is_none() || me != desktop_user {
            return Err(tr!("桌面属于另一个用户"));
        }
        let mut p = HANDLE::default();
        DuplicateTokenEx(
            shell_token.0,
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut p,
        )
        .map_err(|e| win_err(&e))?;
        let token = Owned(p);
        Ok((token, desktop_user.unwrap_or_default()))
    }
}

/// Start a program with the signed-in user's normal rights (see `desktop_token`), its window shown,
/// suspended: the caller puts it in a job object and resumes `thread`. `line` is the whole command
/// line, passed to CreateProcessWithTokenW as it is (no cmd in between). The user's own environment.
pub fn spawn_as_user_suspended(line: &str, dir: &std::path::Path) -> Result<(Owned, Owned), SpawnError> {
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Threading::{CreateProcessWithTokenW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW};
    use windows::core::PWSTR;
    let (token, _) = desktop_token().map_err(SpawnError::Other)?;
    unsafe {
        let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
        CreateEnvironmentBlock(&mut env, Some(token.0), false).map_err(|e| SpawnError::Other(win_err(&e)))?;
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desktop.as_mut_ptr()), ..Default::default() };
        let mut cmdline: Vec<u16> = format!("{line}\0").encode_utf16().collect();
        let d = HSTRING::from(dir.as_os_str());
        let mut pi = PROCESS_INFORMATION::default();
        let started = CreateProcessWithTokenW(
            token.0,
            LOGON_WITH_PROFILE,
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            Some(env as *const core::ffi::c_void),
            PCWSTR(d.as_ptr()),
            &si,
            &mut pi,
        );
        let _ = DestroyEnvironmentBlock(env);
        started.map_err(|e| if e.code() == ERROR_ELEVATION_REQUIRED.to_hresult() { SpawnError::NeedsAdmin } else { SpawnError::Other(win_err(&e)) })?;
        Ok((Owned(pi.hProcess), Owned(pi.hThread)))
    }
}

/// Run `program` with the signed-in user's normal rights from this elevated process, hidden, and
/// wait up to `timeout`. The rights are those of the desktop shell (Explorer), which every program
/// the user starts gets. Needed because winget won't change a package installed for the current
/// user from an administrator context (0x8A15007D, APPINSTALLER_CLI_ERROR_ADMIN_CONTEXT_ACTION_PROHIBITED:
/// GitHub CLI and uv, portable zips, on the 8700G 2026-12-17), and the app runs elevated on most
/// PCs because it asks at start. The exit code comes from the process; the output goes through a
/// file this process creates in the admin-only `util::private_dir()`, writable for the desktop user
/// and nobody else, and reads through the handle it opened then. Never a file in the user's %TEMP%:
/// a normal-rights program can point that folder (HKCU\Environment\TMP, a junction to an object
/// manager link) at any file, and the elevated app deleting "its" file there would delete that one.
/// Err when
/// there is no shell to take the rights from, the shell itself is elevated (UAC off: nothing would
/// change), it belongs to another user (a standard user who typed an administrator's password: the
/// packages are the administrator's) or Windows refuses.
pub fn run_as_user(program: &str, args: &[String], timeout: Duration) -> Result<util::CmdOut, String> {
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Threading::{
        CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetExitCodeProcess, LOGON_WITH_PROFILE, PROCESS_INFORMATION,
        STARTF_USESHOWWINDOW, STARTUPINFOW, TerminateProcess,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::PWSTR;

    let temp = std::env::temp_dir();
    let private = util::private_dir().ok_or_else(|| tr!("机灵自己的数据文件夹权限没设置好"))?;
    let out = private.join(format!("user-run-{}-{}.txt", std::process::id(), util::stamp_ms()));
    let line = user_cmd_line(program, args, &out.to_string_lossy()).ok_or_else(|| tr!("命令里有命令行会误读的字符"))?;
    let (token, desktop_user) = desktop_token()?;
    unsafe {
        let user_sid = sid_text(&desktop_user).ok_or_else(|| tr!("读不到桌面用户的身份"))?;
        let output = OutFile::create(&out, &user_sid)?;
        // the user's own environment, not ours (WEBVIEW2_USER_DATA_FOLDER, see apps.rs)
        let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
        CreateEnvironmentBlock(&mut env, Some(token.0), false).map_err(|e| win_err(&e))?;
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let mut cmdline: Vec<u16> = format!("{line}\0").encode_utf16().collect();
        let dir = HSTRING::from(temp.as_os_str());
        let mut pi = PROCESS_INFORMATION::default();
        let started = CreateProcessWithTokenW(
            token.0,
            LOGON_WITH_PROFILE,
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_CONSOLE,
            Some(env as *const core::ffi::c_void),
            PCWSTR(dir.as_ptr()),
            &si,
            &mut pi,
        );
        let _ = DestroyEnvironmentBlock(env);
        started.map_err(|e| win_err(&e))?;
        let child = Owned(pi.hProcess);
        let _thread = Owned(pi.hThread);
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(INFINITE - 1).min(INFINITE - 1);
        let timed_out = WaitForSingleObject(child.0, ms) != WAIT_OBJECT_0;
        let mut code = 0u32;
        let code = if timed_out {
            // like util::run_cmd: winget is let go, an installer it started keeps running
            let _ = TerminateProcess(child.0, 1);
            None
        } else {
            GetExitCodeProcess(child.0, &mut code).ok().map(|_| code as i32)
        };
        let stdout = util::decode(&output.read());
        Ok(util::CmdOut { code, stdout, stderr: String::new(), timed_out })
    }
}

/// A copy of `src` the desktop user can read, for a program `run_as_user` starts: the original sits
/// in the admin-only folder (a task's XML backup), which the user can't open. Created new in that
/// same folder (never an existing name, never through a link), SYSTEM and Administrators full
/// control, the desktop user read and nothing else, so nobody but an administrator can change it
/// before the program reads it. Dropping it deletes the file.
pub(crate) struct UserCopy(std::path::PathBuf);

impl UserCopy {
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for UserCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) fn user_readable_copy(src: &std::path::Path) -> Result<UserCopy, String> {
    use std::io::Write;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ};
    let data = std::fs::read(src).map_err(|e| e.to_string())?;
    let private = util::private_dir().ok_or_else(|| tr!("机灵自己的数据文件夹权限没设置好"))?;
    let ext = src.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_else(|| "dat".into());
    let path = private.join(format!("user-in-{}-{}.{ext}", std::process::id(), util::stamp_ms()));
    let (_, desktop_user) = desktop_token()?;
    let user_sid = sid_text(&desktop_user).ok_or_else(|| tr!("读不到桌面用户的身份"))?;
    // 0x120089 = FILE_GENERIC_READ
    let sddl = HSTRING::from(format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x120089;;;{user_sid})"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }.map_err(|e| win_err(&e))?;
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let name = HSTRING::from(path.as_os_str());
    let h = unsafe { CreateFileW(&name, FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, FILE_SHARE_READ, Some(&sa), CREATE_NEW, FILE_ATTRIBUTE_NORMAL, None) };
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    let h = h.map_err(|e| win_err(&e))?;
    let copy = UserCopy(path);
    let mut f = unsafe { std::fs::File::from_raw_handle(h.0) };
    f.write_all(&data).and_then(|_| f.flush()).map_err(|e| e.to_string())?;
    drop(f);
    Ok(copy)
}

/// A SID (bytes, as `token_user` gives them) as text ("S-1-5-…"), for an SDDL string.
fn sid_text(sid: &[u8]) -> Option<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::PSID;
    use windows::core::PWSTR;
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(PSID(sid.as_ptr() as *mut core::ffi::c_void), &mut text) }.ok()?;
    let s = unsafe { text.to_string() }.ok();
    unsafe { LocalFree(Some(HLOCAL(text.0 as *mut core::ffi::c_void))) };
    s.filter(|s| s.starts_with("S-1-") && s[4..].chars().all(|c| c.is_ascii_digit() || c == '-'))
}

/// `run_as_user`'s output file: created new (never an existing name, never through a link) in the
/// admin-only folder, SYSTEM and Administrators full control, the desktop user read and write and
/// nothing else, so the child's `> "file"` can write it but nobody can rename, delete or replace
/// it. The handle opened here is what gets read; dropping it deletes the file.
struct OutFile {
    file: std::fs::File,
    path: std::path::PathBuf,
}

impl OutFile {
    fn create(path: &std::path::Path, user_sid: &str) -> Result<OutFile, String> {
        use std::os::windows::io::FromRawHandle;
        use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
        use windows::Win32::Storage::FileSystem::{
            CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // 0x12019F = FILE_GENERIC_READ | FILE_GENERIC_WRITE: what cmd's "> file" opens it with
        let sddl = HSTRING::from(format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019F;;;{user_sid})"));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None) }.map_err(|e| win_err(&e))?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let name = HSTRING::from(path.as_os_str());
        let h = unsafe {
            CreateFileW(
                &name,
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                Some(&sa),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        let h = h.map_err(|e| win_err(&e))?;
        Ok(OutFile { file: unsafe { std::fs::File::from_raw_handle(h.0) }, path: path.to_path_buf() })
    }

    /// Everything the child wrote (cmd's "> file" truncates and rewrites this same file).
    fn read(&self) -> Vec<u8> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = &self.file;
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(0)).is_ok() {
            let _ = f.take(16 << 20).read_to_end(&mut buf);
        }
        buf
    }
}

impl Drop for OutFile {
    fn drop(&mut self) {
        // in the admin-only folder: nobody else can have put a link under this name
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Should this start ask UAC for an elevated copy? Only release builds on an administrator account
/// running with the filtered token, not started by that hand-over or with `--no-elevate`, and not
/// turned off in 设置.
pub fn ask_at_start() -> bool {
    // `tauri dev`: the dev server and the page belong to this process
    if cfg!(debug_assertions) {
        return false;
    }
    if std::env::args_os().skip(1).any(|a| a == RELAUNCHED_ARG || a == NO_ELEVATE_ARG) {
        return false;
    }
    if elevation() != Some(Elevation::Limited) {
        return false;
    }
    if !settings::load().ask_admin_on_start {
        util::log(&tr!("设置里关掉了“启动时请求管理员权限”，以普通权限打开"));
        return false;
    }
    true
}

/// Ask UAC now (after `ask_at_start`). True = the elevated copy is starting and this process must
/// end before it opens anything; false = the user clicked "否" (or it failed): carry on in
/// normal-rights mode.
pub fn relaunch_at_start() -> bool {
    match relaunch_elevated() {
        Ok(child) => {
            if let Some(h) = child {
                close(h);
            }
            true
        }
        Err(RelaunchError::Cancelled) => {
            util::log(&tr!("启动时请求管理员权限：没有得到（在 Windows 弹窗里点了“否”，或者没人回应），以普通权限打开（需要管理员权限的操作会再问）"));
            false
        }
        Err(RelaunchError::Other(e)) => {
            util::log(&tr!("启动时请求管理员权限没成功（{e}），以普通权限打开", e));
            false
        }
    }
}

/// Wait until the process from `relaunch_elevated` ends, then close its handle.
pub fn wait_and_close(process: isize) {
    unsafe { WaitForSingleObject(HANDLE(process as *mut std::ffi::c_void), INFINITE) };
    close(process);
}

/// Close the process handle from `relaunch_elevated` without waiting.
/// Has the process behind this handle ended?
pub fn ended(process: isize) -> bool {
    unsafe { WaitForSingleObject(HANDLE(process as *mut std::ffi::c_void), 0) == WAIT_OBJECT_0 }
}

pub fn close(process: isize) {
    let _ = unsafe { CloseHandle(HANDLE(process as *mut std::ffi::c_void)) };
}

fn create_quit_event() -> Result<HANDLE, String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(QUIT_EVENT_SDDL, SDDL_REVISION_1, &mut sd, None) }
        .map_err(|e| e.message())?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    // manual reset: one signal reaches every running RigWise (normal and elevated)
    let name = HSTRING::from(QUIT_EVENT);
    let h = unsafe { CreateEventW(Some(&sa), true, false, &name) };
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    // Another copy made it already and this one has normal rights: CreateEventW asks for full
    // access, which the DACL gives only to administrators. Waiting and resetting is all we need.
    h.or_else(|_| unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE, false, &name) }).map_err(|e| e.message())
}

/// Wait for the installer's "please quit" signal. Idle → quit like the tray's 退出 (so the
/// normal exit path runs); busy (installing, cleaning, testing) → stay, show the window and say
/// why; the installer then offers 重试 / 取消.
pub fn listen_for_installer(app: AppHandle, busy: Arc<Mutex<Option<String>>>) {
    let ev = match create_quit_event() {
        Ok(h) => h.0 as usize, // HANDLE is not Send
        Err(e) => {
            util::log(&tr!("没能创建给安装程序用的退出信号（{e}）：升级时需要先手动退出机灵", e));
            return;
        }
    };
    std::thread::spawn(move || {
        let ev = HANDLE(ev as *mut core::ffi::c_void);
        loop {
            if unsafe { WaitForSingleObject(ev, INFINITE) } != WAIT_OBJECT_0 {
                return;
            }
            // this copy started its own update and looks whether an antivirus lets the installer run
            if crate::updater::WATCHING.load(std::sync::atomic::Ordering::SeqCst) {
                while crate::updater::WATCHING.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if !crate::updater::EXITING.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = unsafe { ResetEvent(ev) };
                    continue;
                }
            }
            // this copy started its own update and is quitting anyway
            let job = if crate::updater::EXITING.load(std::sync::atomic::Ordering::SeqCst) { None } else { busy.lock().map(|b| b.clone()).unwrap_or(None) };
            match job {
                None => {
                    util::log(&tr!("安装程序要求退出机灵：已退出"));
                    app.exit(0);
                    return;
                }
                Some(what) => {
                    util::log(&tr!("安装程序要求退出机灵，但正在{what}，先不退出", what));
                    tray::show(&app);
                    let _ = app.emit("installer-waiting", what);
                    // leave the signal up long enough for every other RigWise to see it
                    std::thread::sleep(Duration::from_secs(2));
                    let _ = unsafe { ResetEvent(ev) };
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the helper is given arrives unchanged: the uninstaller and its parameters come from the
    /// registry, with quotes, spaces and backslashes at the end.
    #[test]
    fn ask_admin_arguments_arrive_unchanged() {
        use windows::Win32::UI::Shell::CommandLineToArgvW;
        let split = |line: &str| -> Vec<String> {
            let mut n = 0;
            let v = unsafe { CommandLineToArgvW(&HSTRING::from(line), &mut n) };
            let out = (0..n as usize).map(|i| unsafe { (*v.add(i)).to_string() }.unwrap()).collect();
            let _ = unsafe { LocalFree(Some(HLOCAL(v as *mut std::ffi::c_void))) };
            out
        };
        for params in ["", "/S", r#"/S _?="C:\My Games\" "two words""#, r"/D=C:\end\", "--recycle", r#"a "" \"x"#] {
            let exe = r"C:\Program Files\A & B\uninst.exe";
            let got = split(&format!(r#""C:\Program Files\RigWise\RigWise.exe" {}"#, ask_admin_args(-42, exe.as_ref(), params)));
            assert_eq!(got[1..], [ASK_ADMIN_ARG, "-42", exe, params], "{params}");
        }
    }

    #[test]
    fn a_failed_question_is_told_from_an_exit_code() {
        // a program that isn't there: nothing is asked and nothing runs
        let missing = std::env::temp_dir().join(format!("rigwise-missing-{}.exe", std::process::id()));
        let code = ask_admin_helper(&["0".into(), missing.to_string_lossy().into(), String::new()]);
        assert_eq!(code as u32, ASK_ADMIN_FAILED | 2, "{code:#x}");
        assert!(ask_admin_failure(code).is_some_and(|e| !e.is_empty()));
        assert_eq!(ask_admin_helper(&[]) as u32, ASK_ADMIN_FAILED);
        for c in [0, 1, 7, 1223, 3010, -1, -469762016, 0xC000_0005u32 as i32] {
            assert_eq!(ask_admin_failure(c), None, "{c}");
        }
    }

    /// Elevated only, and it changes this test process's token: run on its own.
    /// cargo test --lib live_own_files_to_admins -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_own_files_to_admins() {
        let owner = |p: &std::path::Path| {
            let o = util::run("powershell.exe", &["-NoProfile", "-Command", &format!("(Get-Acl -LiteralPath '{}').GetOwner([Security.Principal.SecurityIdentifier]).Value", p.display())], Duration::from_secs(60)).unwrap();
            o.stdout.trim().to_string()
        };
        let f = |n: &str| std::env::temp_dir().join(format!("rw-owner-{}-{n}.txt", std::process::id()));
        std::fs::write(f("before"), b"x").unwrap();
        let changed = own_files_to_admins();
        std::fs::write(f("after"), b"x").unwrap();
        // a child process (as an installer would be) inherits the token
        let child = f("child");
        let o = util::run("powershell.exe", &["-NoProfile", "-Command", &format!("Set-Content -LiteralPath '{}' x", child.display())], Duration::from_secs(60)).unwrap();
        assert!(o.ok(), "{}", o.stdout);
        let (b, a, c) = (owner(&f("before")), owner(&f("after")), owner(&child));
        let short = |s: &str| if s.starts_with("S-1-5-21-") { "the user".to_string() } else { s.to_string() };
        println!("admin {}  replaced {:?}\nbefore {}\nafter  {}\nchild  {}", util::is_admin(), changed.as_deref().map(short), short(&b), short(&a), short(&c));
        for n in ["before", "after", "child"] {
            let _ = std::fs::remove_file(f(n));
        }
        if util::is_admin() {
            assert_eq!(a, "S-1-5-32-544", "Administrators");
            assert_eq!(a, c);
            assert_eq!(own_files_to_admins(), None, "nothing left to change");
        } else {
            assert_eq!(changed, None);
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("--no-elevate"), "--no-elevate");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn params_add_marker_once() {
        assert_eq!(relaunch_params(&[]), RELAUNCHED_ARG);
        let a = [OsString::from("x y"), OsString::from(RELAUNCHED_ARG)];
        assert_eq!(relaunch_params(&a), format!("\"x y\" {RELAUNCHED_ARG}"));
    }

    #[test]
    fn user_command_line() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            user_cmd_line("winget", &a(&["upgrade", "--id", "astral-sh.uv", "-e", "--version", "0.13.17"]), r"C:\Users\A B\Temp\o.txt").as_deref(),
            Some(r#"cmd.exe /d /s /c "winget upgrade --id astral-sh.uv -e --version 0.13.17 > "C:\Users\A B\Temp\o.txt" 2>&1""#)
        );
        assert_eq!(user_cmd_line("winget", &a(&["--custom", "--wait --norestart"]), "o").as_deref(), Some(r#"cmd.exe /d /s /c "winget --custom "--wait --norestart" > "o" 2>&1""#));
        // anything cmd would read as syntax is refused, not escaped
        for bad in ["a&b", "a|b", "a>b", "%PATH%", "a^b", "say \"hi\"", "!x!", ""] {
            assert!(user_cmd_line("winget", &a(&[bad]), "o").is_none(), "{bad}");
        }
        assert!(user_cmd_line("winget", &[], "C:\\100%\\o").is_none());
    }

    #[test]
    fn error_without_text_shows_code() {
        // winget's codes have no system text
        let e = windows::core::Error::from_hresult(windows::core::HRESULT(0x8A15007Du32 as i32));
        assert_eq!(win_err(&e), "0x8A15007D");
        assert!(!win_err(&windows::core::Error::from_hresult(ERROR_CANCELLED.to_hresult())).starts_with("0x"));
    }

    /// run_as_user's output file: cmd's "> file" (as the user) rewrites the file this process
    /// created, the handle reads what it wrote, and the file is gone afterwards.
    #[test]
    fn out_file_takes_cmd_output() {
        let mut own = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own) }.unwrap();
        let me = unsafe { token_user(own) }.unwrap();
        let _ = unsafe { CloseHandle(own) };
        let sid = sid_text(&me).unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        let path = std::env::temp_dir().join(format!("rigwise-outfile-test-{}.txt", std::process::id()));
        let out = OutFile::create(&path, &sid).unwrap();
        // a second create of the same name fails: never an existing file or a planted link
        assert!(OutFile::create(&path, &sid).is_err());
        let line = user_cmd_line("cmd", &["/c".into(), "echo".into(), "rigwise-ok".into()], &path.to_string_lossy()).unwrap();
        use std::os::windows::process::CommandExt;
        let st = std::process::Command::new("cmd.exe").raw_arg(&line["cmd.exe ".len()..]).status().unwrap();
        assert!(st.success());
        assert!(String::from_utf8_lossy(&out.read()).contains("rigwise-ok"));
        drop(out);
        assert!(!path.exists());
    }

    /// Elevated test runner only: the child gets the desktop's normal rights.
    #[test]
    #[ignore]
    fn live_run_as_user() {
        let o = run_as_user("whoami", &["/groups".to_string()], Duration::from_secs(30)).expect("run_as_user");
        println!("code {:?} timed_out {}\n{}", o.code, o.timed_out, o.stdout);
        assert_eq!(o.code, Some(0));
        assert!(o.stdout.contains("Medium Mandatory Level") || o.stdout.contains("S-1-16-8192"), "{}", o.stdout);
        let o = run_as_user("winget", &["--version".to_string()], Duration::from_secs(60)).expect("winget");
        println!("winget {:?}: {}", o.code, o.stdout.trim());
        assert_eq!(o.code, Some(0));
    }

    #[test]
    fn token_type_matches_is_admin() {
        // the test runner is started without elevation, or elevated from an elevated shell
        match elevation().expect("token elevation type") {
            Elevation::Full => assert!(util::is_admin()),
            Elevation::Limited => assert!(!util::is_admin()),
            Elevation::Default => {}
        }
    }

    /// `cargo test --lib live_run_as_admin -- --ignored` in an elevated shell (skipped otherwise,
    /// so it never shows a UAC prompt): the file, its parameters and the folder reach the program.
    #[test]
    #[ignore]
    fn live_run_as_admin() {
        if !util::is_admin() {
            eprintln!("not elevated: skipped (it would show a UAC prompt)");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rigwise-runas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cmd = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let h = run_as_admin(cmd.as_os_str(), "/c echo ran> \"a b.txt\"", Some(&dir)).unwrap().expect("a process handle");
        wait_and_close(h);
        let out = std::fs::read_to_string(dir.join("a b.txt")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(out.trim(), "ran");
    }

    #[test]
    fn quit_event_can_be_created() {
        let h = create_quit_event().expect("quit event");
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}
