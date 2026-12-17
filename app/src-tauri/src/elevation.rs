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
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType,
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
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = HSTRING::from(file);
    let params = HSTRING::from(params);
    let dir = dir.map(|d| HSTRING::from(d.as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: the caller may exit right after this returns
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok((!info.hProcess.is_invalid()).then_some(info.hProcess.0 as isize)),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err(RelaunchError::Cancelled),
        Err(e) => Err(RelaunchError::Other(e.message())),
    }
}

/// Run a console program with the signed-in user's normal rights from the elevated app and wait
/// for it, through the desktop shell's token (Explorer runs unelevated) and CreateProcessWithTokenW.
/// winget refuses to update a "current user only" package from an elevated process (0x8A15007D:
/// GitHub CLI 2.106.1 → 2.108.0 on 2026-12-17), so the user had to type the command themselves.
/// Only when the shell belongs to the same user as this process and is not elevated itself; the
/// output goes to a file through cmd.exe, so no pipe handles have to cross the secondary logon
/// service. Arguments are quoted for cmd; ones it could still expand (`"`, `%`, `!`) are refused.
pub fn run_as_desktop_user(program: &str, args: &[String], timeout: Duration) -> Result<util::CmdOut, String> {
    use windows::Win32::Foundation::{WAIT_TIMEOUT, HWND};
    use windows::Win32::Security::{
        DuplicateTokenEx, EqualSid, SecurityImpersonation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_ELEVATION, TOKEN_USER, TokenElevation, TokenPrimary, TokenUser,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::Threading::{
        CREATE_NEW_CONSOLE, CREATE_PROCESS_LOGON_FLAGS, CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetExitCodeProcess, OpenProcess,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW, TerminateProcess,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_HIDE};

    if let Some(bad) = std::iter::once(program).chain(args.iter().map(|a| a.as_str())).find(|a| a.contains(['"', '%', '!', '\r', '\n'])) {
        return Err(tr!("参数里有命令行不能原样传递的字符：{arg}", arg = bad));
    }
    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }
    fn token_info<T>(t: HANDLE, class: windows::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
        let mut need = 0u32;
        let _ = unsafe { GetTokenInformation(t, class, None, 0, &mut need) };
        let mut buf = vec![0u64; (need as usize).max(std::mem::size_of::<T>()).div_ceil(8)];
        unsafe { GetTokenInformation(t, class, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut need) }.ok()?;
        Some(buf)
    }
    let shell: HWND = unsafe { GetShellWindow() };
    if shell.is_invalid() {
        return Err(tr!("没有找到 Windows 桌面（资源管理器没在运行）"));
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(shell, Some(&mut pid)) };
    let proc = Owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.map_err(|e| e.message())?);
    let mut st = HANDLE::default();
    unsafe { OpenProcessToken(proc.0, TOKEN_DUPLICATE | TOKEN_QUERY, &mut st) }.map_err(|e| e.message())?;
    let shell_tok = Owned(st);
    let mut ot = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut ot) }.map_err(|e| e.message())?;
    let own_tok = Owned(ot);
    let (Some(a), Some(b)) = (token_info::<TOKEN_USER>(shell_tok.0, TokenUser), token_info::<TOKEN_USER>(own_tok.0, TokenUser)) else {
        return Err(tr!("读不到桌面进程的用户"));
    };
    let (sa, sb) = unsafe { ((*(a.as_ptr() as *const TOKEN_USER)).User.Sid, (*(b.as_ptr() as *const TOKEN_USER)).User.Sid) };
    if unsafe { EqualSid(sa, sb) }.is_err() {
        // elevated with another account's password: the desktop belongs to someone else
        return Err(tr!("Windows 桌面属于另一个用户"));
    }
    let elevated = token_info::<TOKEN_ELEVATION>(shell_tok.0, TokenElevation).is_some_and(|e| unsafe { (*(e.as_ptr() as *const TOKEN_ELEVATION)).TokenIsElevated } != 0);
    if elevated {
        return Err(tr!("Windows 桌面本身是以管理员身份运行的"));
    }
    let mut pt = HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            shell_tok.0,
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut pt,
        )
    }
    .map_err(|e| e.message())?;
    let primary = Owned(pt);

    let dir = std::env::temp_dir();
    let out = dir.join(format!("rigwise-user-{}-{}.txt", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)));
    let _ = std::fs::remove_file(&out);
    let quoted: Vec<String> = std::iter::once(program).chain(args.iter().map(|a| a.as_str())).map(|a| format!("\"{a}\"")).collect();
    // /s: cmd drops only the outer pair of quotes after /c
    let line = format!("/d /s /c \"{} > \"{}\" 2>&1\"", quoted.join(" "), out.display());
    let cmd_exe = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("cmd.exe");
    let mut wline: Vec<u16> = format!("\"{}\" {line}", cmd_exe.display()).encode_utf16().chain([0]).collect();
    let app = HSTRING::from(cmd_exe.as_os_str());
    let cwd = HSTRING::from(dir.as_os_str());
    let mut env: *mut std::ffi::c_void = std::ptr::null_mut();
    unsafe { CreateEnvironmentBlock(&mut env, Some(primary.0), false) }.map_err(|e| e.message())?;
    let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, dwFlags: STARTF_USESHOWWINDOW, wShowWindow: SW_HIDE.0 as u16, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    let started = unsafe {
        CreateProcessWithTokenW(
            primary.0,
            CREATE_PROCESS_LOGON_FLAGS(0),
            PCWSTR(app.as_ptr()),
            Some(windows::core::PWSTR(wline.as_mut_ptr())),
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            Some(env as *const _),
            PCWSTR(cwd.as_ptr()),
            &si,
            &mut pi,
        )
    };
    let _ = unsafe { DestroyEnvironmentBlock(env) };
    started.map_err(|e| tr!("没能以普通权限启动 {program}：{e}", program, e = e.message()))?;
    let (child, _thread) = (Owned(pi.hProcess), Owned(pi.hThread));
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    let timed_out = unsafe { WaitForSingleObject(child.0, ms) } == WAIT_TIMEOUT;
    if timed_out {
        // cmd.exe only: winget and the installer it started keep running, as with run_cmd
        let _ = unsafe { TerminateProcess(child.0, 1) };
    }
    let mut code = 0u32;
    let code = unsafe { GetExitCodeProcess(child.0, &mut code) }.ok().map(|_| code as i32);
    let bytes = std::fs::read(&out).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    Ok(util::CmdOut { code: if timed_out { None } else { code }, stdout: util::decode(&bytes), stderr: String::new(), timed_out })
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
            util::log(&tr!("启动时请求管理员权限：在 Windows 弹窗里点了“否”，以普通权限打开（只能扫描）"));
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
            let job = busy.lock().map(|b| b.clone()).unwrap_or(None);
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
    /// From an elevated shell: whoami /groups through the desktop's token shows the medium label
    /// and no enabled Administrators group.
    fn live_run_as_desktop_user() {
        if !crate::util::is_admin() {
            eprintln!("skipped: needs an elevated test run");
            return;
        }
        let o = super::run_as_desktop_user("whoami", &["/groups".to_string()], std::time::Duration::from_secs(30)).unwrap();
        println!("{}", o.stdout);
        assert_eq!(o.code, Some(0));
        assert!(o.stdout.contains("S-1-16-8192"), "not medium integrity");
        assert!(!o.stdout.contains("S-1-16-12288"), "still high integrity");
        assert!(super::run_as_desktop_user("cmd", &["/c".into(), "echo %PATH%".into()], std::time::Duration::from_secs(5)).is_err());
    }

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
