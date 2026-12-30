//! Keep a failed start from immediately running the same probes again. This is independent
//! of PawnIO: WebView2, GPU libraries, drive enumeration and the first scans all run early.
//! An interrupted start alone says nothing about which component was responsible.

use crate::util;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_DEFBUTTON2, MB_DEFBUTTON3, MB_ICONERROR, MB_ICONWARNING, MB_OK,
    MB_YESNO, MB_YESNOCANCEL, MessageBoxW,
};
use windows::core::HSTRING;

const WINDOW: Duration = Duration::from_secs(90);

// The installed and development instances have independent single-instance locks.
fn file() -> PathBuf {
    util::data_dir().join(if cfg!(debug_assertions) { "startup-pending-dev.txt" } else { "startup-pending.txt" })
}

fn pending(path: &Path, manual: bool) -> std::io::Result<bool> {
    if path.try_exists()? {
        return Ok(true);
    }
    if manual {
        // A later double-click must stay protected too.
        util::write_atomic(path, "manual\n")?;
    }
    Ok(manual)
}

fn show_error(e: std::io::Error) {
    let text = HSTRING::from(tr!("无法保存启动保护状态，机灵已停止启动。请检查数据文件夹的权限和剩余空间。\n{e}", e));
    unsafe { MessageBoxW(None, &text, &HSTRING::from(tr!("机灵 RigWise")), MB_OK | MB_ICONERROR) };
}

/// Run under the instance lock, before UAC. No WebView, helper, updater, tray or sensor
/// thread in this path. Even confirming a reset only changes the *next* launch.
pub fn recover(manual: bool) -> bool {
    let path = file();
    match pending(&path, manual) {
        Ok(false) => return false,
        Err(e) => {
            show_error(e);
            return true;
        }
        Ok(true) => {}
    }

    let title = HSTRING::from(tr!("机灵 RigWise"));
    let text = HSTRING::from(tr!("启动保护已生效。机灵没有开始扫描或读取传感器。如果电脑曾在启动时蓝屏，请先保留日志和 Windows 转储文件。\n\n是：打开日志文件夹并退出。\n否：选择是否在下次恢复正常启动。\n取消：保持保护并退出。"));
    let answer = unsafe { MessageBoxW(None, &text, &title, MB_YESNOCANCEL | MB_ICONWARNING | MB_DEFBUTTON3) };
    if answer == IDYES {
        util::open_folder(&util::sub_dir("logs"));
    } else if answer == IDNO {
        let warning = HSTRING::from(tr!("下次打开机灵时恢复自动扫描吗？如果问题仍然存在，电脑可能再次蓝屏。不确定时请选择“否”。"));
        let reset = unsafe { MessageBoxW(None, &warning, &title, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) };
        if reset == IDYES {
            if let Err(e) = std::fs::remove_file(&path) {
                show_error(e);
            }
        }
    }
    true
}

// Only the process that kept the lock after UAC arms the timer. Serialize both ways
// out, so the old timer cannot remove an elevated successor's marker after hand-over.
static ARMED: Mutex<bool> = Mutex::new(false);

pub fn arm() -> bool {
    let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
    let stamp = format!("version={}\npid={}\nstarted={}\n", env!("CARGO_PKG_VERSION"), std::process::id(), chrono::Utc::now());
    if let Err(e) = util::write_atomic(&file(), stamp) {
        show_error(e);
        return false;
    }
    *armed = true;
    true
}

pub fn window_up() {
    std::thread::spawn(|| {
        std::thread::sleep(WINDOW);
        finish();
    });
}

pub fn finish() {
    let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
    if std::mem::take(&mut *armed) {
        if let Err(e) = std::fs::remove_file(file()) {
            util::log(&format!("startup guard: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_is_sticky_and_independent_of_pawnio() {
        let dir = std::env::temp_dir().join(format!("rigwise-startup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("pending.txt");
        let _ = std::fs::remove_file(&p);
        assert!(!pending(&p, false).unwrap());
        assert!(pending(&p, true).unwrap());
        assert!(pending(&p, false).unwrap());
        // A corrupt or empty file after a power loss still counts. Preserve evidence.
        std::fs::write(&p, [0u8; 16]).unwrap();
        assert!(pending(&p, true).unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), vec![0u8; 16]);
        std::fs::remove_file(&p).unwrap();
        assert!(!pending(&p, false).unwrap());
        assert!(pending(&dir.join("missing/marker"), true).is_err());
        let _ = std::fs::remove_dir(dir);
    }
}
