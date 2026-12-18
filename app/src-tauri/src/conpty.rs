//! Run a console program in a pseudo console (ConPTY) and read what it draws.
//!
//! winget draws its download progress ("██████  12.0 MB / 63.4 MB") only on a console: with its
//! output redirected to a pipe it prints the "Downloading <url>" line and nothing until the file is
//! there. Delivery Optimization, which does the download, reports no bytes either until the end
//! (Get-DeliveryOptimizationStatus: TotalBytesDownloaded 0 while Downloading), and the temporary
//! file stays empty until the last second (13900KS, 2026-12-17, VLC 63 MB). So the download runs in
//! a pseudo console and we read the progress from its screen.

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList, ResumeThread,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

/// PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE (ProcThreadAttributeValue(22, FALSE, TRUE, FALSE)).
const PSEUDOCONSOLE_ATTR: usize = 0x0002_0016;

/// `code` is None when the program was ended (timeout or `cancel`).
pub struct ConOut {
    pub code: Option<i32>,
    /// Everything the program wrote, with the console's control sequences taken out.
    pub text: String,
    pub timed_out: bool,
}

/// Quote one argument the way CommandLineToArgvW reads it back.
fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut s = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                s.push_str(&"\\".repeat(slashes * 2 + 1));
                s.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            s.push_str(&"\\".repeat(slashes));
            slashes = 0;
            s.push(c);
        }
    }
    s.push_str(&"\\".repeat(slashes * 2));
    s.push('"');
    s
}

/// Our environment without the WebView2 variables (an installer must not inherit the elevated
/// window's data folder), as a CREATE_UNICODE_ENVIRONMENT block.
fn env_block() -> Vec<u16> {
    let mut v: Vec<u16> = Vec::new();
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, val)| Some((k.into_string().ok()?, val.into_string().ok()?)))
        .filter(|(k, _)| !k.to_ascii_uppercase().starts_with("WEBVIEW2_"))
        .collect();
    vars.sort_by_key(|(k, _)| k.to_ascii_uppercase());
    for (k, val) in vars {
        v.extend(format!("{k}={val}").encode_utf16());
        v.push(0);
    }
    v.push(0);
    v
}

/// Where an escape sequence that `s` ends in the middle of starts: it is kept for the next read, or
/// its halves would turn into stray text.
fn open_escape(s: &str) -> Option<usize> {
    let i = s.rfind('\u{1b}')?;
    let rest = &s[i + 1..];
    let done = match rest.chars().next() {
        None => false,
        Some('[') => rest[1..].chars().any(|c| ('\u{40}'..='\u{7e}').contains(&c)),
        Some(']') => rest.contains('\u{07}') || rest.contains("\u{1b}\\"),
        Some(_) => true,
    };
    (!done).then_some(i)
}

/// Remove the console's control sequences (CSI, OSC and two-byte escapes) and turn carriage
/// returns into line breaks, so a progress bar redrawn in place reads as one line per redraw.
pub fn plain(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.next() {
                Some('[') => {
                    // parameters and intermediates, then one final byte 0x40–0x7E
                    for d in it.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&d) {
                            // cursor moves stand for line changes on the screen
                            if matches!(d, 'H' | 'f' | 'E' | 'F' | 'G' | 'K' | 'J') {
                                out.push('\n');
                            }
                            break;
                        }
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ESC \
                    while let Some(d) = it.next() {
                        if d == '\u{07}' {
                            break;
                        }
                        if d == '\u{1b}' {
                            it.next();
                            break;
                        }
                    }
                }
                Some(_) | None => {}
            },
            '\r' => out.push('\n'),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

fn unit_bytes(u: &str) -> Option<f64> {
    Some(match u {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    })
}

/// The last "<n> <unit> / <n> <unit>" in winget's output: bytes done and in all.
pub fn parse_progress(text: &str) -> Option<(u64, u64)> {
    let mut found = None;
    for line in text.lines() {
        let Some(slash) = line.rfind(" / ") else { continue };
        let (left, right) = (&line[..slash], &line[slash + 3..]);
        let lw: Vec<&str> = left.split_whitespace().rev().take(2).collect();
        let rw: Vec<&str> = right.split_whitespace().take(2).collect();
        if lw.len() < 2 || rw.len() < 2 {
            continue;
        }
        let (Ok(a), Some(ua), Ok(b), Some(ub)) = (lw[1].parse::<f64>(), unit_bytes(lw[0]), rw[0].parse::<f64>(), unit_bytes(rw[1])) else {
            continue;
        };
        let (done, all) = ((a * ua) as u64, (b * ub) as u64);
        if all > 0 && done <= all + all / 50 {
            found = Some((done.min(all), all));
        }
    }
    found
}

struct Pty(HPCON);
impl Drop for Pty {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

/// Run `program args` in a pseudo console. `on_text` gets the plain text of each piece of output as
/// it comes; `cancel` is asked about four times a second and ends the program (and anything it
/// started) when it says yes. The program is killed after `timeout`.
/// `program` with a folder as it is; a bare name from the folders on PATH (absolute ones only),
/// with ".exe" added when it has no extension. App Execution Aliases (winget) are reparse points
/// that can't be followed, so only the entry itself must exist.
fn resolve(program: &str) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(program);
    if p.components().count() > 1 {
        return Some(p.to_path_buf());
    }
    let name = if p.extension().is_some() { program.to_string() } else { format!("{program}.exe") };
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(';')
        .map(|d| std::path::PathBuf::from(d.trim().trim_matches('"')))
        .filter(|d| d.is_absolute())
        .map(|d| d.join(&name))
        .find(|f| std::fs::symlink_metadata(f).is_ok())
}

pub fn run(program: &str, args: &[String], timeout: Duration, mut on_text: impl FnMut(&str), cancel: impl Fn() -> bool) -> Result<ConOut, String> {
    let (in_read, in_write) = std::io::pipe().map_err(|e| e.to_string())?;
    let (mut out_read, out_write) = std::io::pipe().map_err(|e| e.to_string())?;
    // wide enough that winget's progress line never wraps
    let size = COORD { X: 220, Y: 40 };
    let hpc = unsafe { CreatePseudoConsole(size, HANDLE(in_read.as_raw_handle()), HANDLE(out_write.as_raw_handle()), 0) }.map_err(|e| e.message())?;
    let pty = Pty(hpc);
    // the pseudo console holds its own copies now
    drop(in_read);
    drop(out_write);

    // the attribute list that hands the pseudo console to the child
    let mut list_size = 0usize;
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut list_size) };
    let mut list_buf = vec![0u8; list_size];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(list_buf.as_mut_ptr().cast());
    unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut list_size) }.map_err(|e| e.message())?;
    let hpc_value = pty.0;
    let set = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PSEUDOCONSOLE_ATTR,
            Some(hpc_value.0 as *const std::ffi::c_void),
            std::mem::size_of::<HPCON>(),
            None,
            None,
        )
    };
    if let Err(e) = set {
        unsafe { DeleteProcThreadAttributeList(list) };
        return Err(e.message());
    }
    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // without this a child can pick up our own standard handles instead of the pseudo console
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.lpAttributeList = list;
    let mut line: Vec<u16> = std::iter::once(quote(program)).chain(args.iter().map(|a| quote(a))).collect::<Vec<_>>().join(" ").encode_utf16().collect();
    line.push(0);
    let env = env_block();
    // CreateProcessW without an application name looks in the current folder first: find the
    // program on PATH ourselves, the way Rust's Command does
    let exe = resolve(program).ok_or_else(|| tr!("无法启动 {program}：{e}", program, e = "PATH"))?;
    let exe_w = windows::core::HSTRING::from(exe.as_os_str());
    let mut pi = PROCESS_INFORMATION::default();
    let made = unsafe {
        CreateProcessW(
            &exe_w,
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            Some(env.as_ptr().cast()),
            None,
            &si.StartupInfo,
            &mut pi,
        )
    };
    unsafe { DeleteProcThreadAttributeList(list) };
    made.map_err(|e| tr!("无法启动 {program}：{e}", program, e = e.message()))?;
    // a job, so cancelling or a timeout also ends what the program started
    let job = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.ok();
    if let Some(j) = job {
        let mut lim = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = unsafe { SetInformationJobObject(j, JobObjectExtendedLimitInformation, &lim as *const _ as *const _, std::mem::size_of_val(&lim) as u32) };
        let _ = unsafe { AssignProcessToJobObject(j, pi.hProcess) };
    }
    unsafe { ResumeThread(pi.hThread) };
    let _ = unsafe { CloseHandle(pi.hThread) };

    // the console blocks the program when nobody reads its screen: read on a thread
    let (tx, rx) = channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match out_read.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    // `timeout` counts from the program's last output: a big download that keeps drawing its
    // progress bar may take as long as it needs
    let mut last_output = Instant::now();
    let mut text = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let (mut timed_out, mut cancelled) = (false, false);
    // the console's output after the program ended: what is still held back is let through
    let mut take = |bytes: Vec<u8>, pending: &mut Vec<u8>, text: &mut String| {
        pending.extend_from_slice(&bytes);
        // keep an unfinished UTF-8 sequence for the next piece
        let mut valid = match std::str::from_utf8(pending) {
            Ok(_) => pending.len(),
            Err(e) => e.valid_up_to(),
        };
        // valid UTF-8 up to `valid`, so this can't fail
        let text_now = String::from_utf8_lossy(&pending[..valid]).into_owned();
        if let Some(i) = open_escape(&text_now) {
            valid = i;
        }
        let piece = plain(&text_now[..valid]);
        pending.drain(..valid);
        if !piece.trim().is_empty() {
            on_text(&piece);
            text.push_str(&piece);
        }
    };
    loop {
        if unsafe { WaitForSingleObject(pi.hProcess, 0) } == WAIT_OBJECT_0 {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(b) => {
                last_output = Instant::now();
                take(b, &mut pending, &mut text)
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {}
        }
        if cancel() {
            cancelled = true;
        } else if last_output.elapsed() > timeout {
            timed_out = true;
        }
        if cancelled || timed_out {
            match job {
                Some(j) => {
                    let _ = unsafe { TerminateJobObject(j, 1) };
                }
                None => {
                    let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(pi.hProcess, 1) };
                }
            }
            let _ = unsafe { WaitForSingleObject(pi.hProcess, 5000) };
            break;
        }
    }
    let mut code = 0u32;
    let code = unsafe { GetExitCodeProcess(pi.hProcess, &mut code) }.ok().map(|_| code as i32);
    // what is still in the pipe, then close the console (which ends the reader)
    while let Ok(b) = rx.recv_timeout(Duration::from_millis(100)) {
        take(b, &mut pending, &mut text);
    }
    drop(pty);
    while let Ok(b) = rx.recv_timeout(Duration::from_millis(200)) {
        take(b, &mut pending, &mut text);
    }
    let _ = reader.join();
    drop(in_write);
    let _ = unsafe { CloseHandle(pi.hProcess) };
    if let Some(j) = job {
        let _ = unsafe { CloseHandle(j) };
    }
    if !pending.is_empty() {
        let rest = plain(&String::from_utf8_lossy(&pending));
        on_text(&rest);
        text.push_str(&rest);
    }
    Ok(ConOut { code: if timed_out || cancelled { None } else { code }, text, timed_out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_console_codes() {
        let raw = "\u{1b}[?25l\u{1b}[2J\u{1b}[m\u{1b}[HFound VLC\r\n  \u{1b}[38;5;14m██████\u{1b}[m  12.0 MB / 63.4 MB\r  ███████████  30.5 MB / 63.4 MB\u{1b}]0;title\u{7}";
        let p = plain(raw);
        assert!(p.contains("Found VLC"));
        assert!(!p.contains('\u{1b}'));
        assert!(!p.contains("title"));
        assert_eq!(parse_progress(&p), Some(((30.5 * 1048576.0) as u64, (63.4 * 1048576.0) as u64)));
    }

    #[test]
    fn escape_split_between_reads() {
        assert_eq!(open_escape("abc\u{1b}[38;5"), Some(3));
        assert_eq!(open_escape("abc\u{1b}"), Some(3));
        assert_eq!(open_escape("abc\u{1b}[m done"), None);
        assert_eq!(open_escape("\u{1b}]0;title"), Some(0));
        assert_eq!(open_escape("\u{1b}]0;title\u{7}x"), None);
        assert_eq!(open_escape("plain"), None);
    }

    #[test]
    fn progress_units() {
        assert_eq!(parse_progress("  ▌ 512 KB / 2.00 MB"), Some((512 * 1024, 2 * 1048576)));
        assert_eq!(parse_progress("██ 1.10 GB / 1.25 GB").map(|p| p.1), Some((1.25 * 1073741824.0) as u64));
        assert_eq!(parse_progress("Downloading https://example.com/a / b"), None);
        assert_eq!(parse_progress("nothing here"), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("download"), "download");
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(""), "\"\"");
    }

    /// Download VLC with winget in a pseudo console and print the progress read from its screen.
    /// `cargo test --lib live_conpty_winget -- --ignored --nocapture` (downloads ~60 MB, installs nothing).
    #[test]
    #[ignore]
    fn live_conpty_winget() {
        let dir = std::env::temp_dir().join(format!("rigwise-conpty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let args: Vec<String> = ["download", "--id", "VideoLAN.VLC", "-e", "--source", "winget", "-d", &dir.to_string_lossy(), "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let t0 = Instant::now();
        let mut last = None;
        let out = run("winget", &args, Duration::from_secs(300), |t| {
            if let Some(p) = parse_progress(t) {
                if last != Some(p) {
                    println!("{:>5.1}s  {:.1} / {:.1} MB", t0.elapsed().as_secs_f64(), p.0 as f64 / 1048576.0, p.1 as f64 / 1048576.0);
                    last = Some(p);
                }
            }
        }, || false)
        .unwrap();
        println!("exit {:?} in {:.1}s", out.code, t0.elapsed().as_secs_f64());
        println!("--- text ---\n{}", out.text.lines().filter(|l| !l.trim().is_empty() && !l.contains(" / ")).collect::<Vec<_>>().join("\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
