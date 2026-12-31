//! One copy of the app per Windows session. A second launch (Start menu, desktop shortcut) asks the
//! running copy to bring its window to the front (restored if minimized, shown if hidden to the tray)
//! and quits before it does anything else: no second startup scan, no second set of PawnIO modules
//! on the shared buses, no second `ring0-active-<pid>.txt`.
//!
//! The lock is a named auto-reset event in the session namespace. The copy that created it waits on
//! it and shows its window when it is set; a later copy only sets it. Its security descriptor lets a
//! non-elevated copy (or a standard user's) set an elevated copy's event and nothing more: no
//! SYNCHRONIZE, so no other program can wait on it and swallow the signal, and mandatory label
//! Medium, so low-integrity (sandboxed) processes cannot set it.
//!
//! Debug builds (`tauri dev`) use their own name, so the installed app and a dev build do not block
//! each other. Not `tauri-plugin-single-instance`: it checks only once Tauri is being built (after
//! our startup work), its mutex and WM_COPYDATA do not cross from a non-elevated to an elevated
//! copy, and it would swallow the elevated copy that `relaunch_admin` starts.

use std::sync::{Mutex, OnceLock};
use tauri::AppHandle;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Threading::{CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, MB_ICONINFORMATION, MB_OK, MessageBoxW};
use windows::core::{HSTRING, PCWSTR, w};

#[cfg(not(debug_assertions))]
const NAME: PCWSTR = w!("Local\\RigWise.Instance");
#[cfg(debug_assertions)]
const NAME: PCWSTR = w!("Local\\RigWise.Dev.Instance");
/// The one on a USB stick opens beside an installed one: it is another version, with other settings.
const ON_A_STICK: PCWSTR = w!("Local\\RigWise.USB.Instance");

/// SYSTEM and Administrators: everything; interactive users: EVENT_MODIFY_STATE (SetEvent) only;
/// integrity label Medium, no write-up.
const SDDL: PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x2;;;IU)S:(ML;;NW;;;ME)");

struct Lock {
    /// the named event
    event: isize,
    /// unnamed event that ends the waiter thread (0 = no thread yet)
    stop: isize,
    waiter: Option<std::thread::JoinHandle<()>>,
}

static LOCK: Mutex<Option<Lock>> = Mutex::new(None);
static APP: OnceLock<AppHandle> = OnceLock::new();

fn handle(v: isize) -> HANDLE {
    HANDLE(v as *mut _)
}

fn is_access_denied(e: &windows::core::Error) -> bool {
    e.code() == ERROR_ACCESS_DENIED.to_hresult()
}

/// Wake the running copy. Windows lets this freshly launched process take the foreground, the
/// running one has no such right of its own, so hand it over first.
fn wake(event: HANDLE) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetEvent(event);
        let _ = CloseHandle(event);
    }
}

/// The event is there but this process may not set it (should not happen with our descriptor).
fn tell_already_running() {
    // runs before i18n::init (which may save settings): only switch to the saved language
    crate::i18n::apply(&crate::settings::load().language);
    let text = HSTRING::from(tr!("机灵已经在运行了，但这次没能把它的窗口调出来。请在任务栏或右下角通知区域找到机灵的图标。"));
    let title = HSTRING::from(tr!("机灵 RigWise"));
    unsafe {
        MessageBoxW(None, &text, &title, MB_OK | MB_ICONINFORMATION);
    }
}

/// Ask the running copy to show itself. None = no running copy.
fn wake_existing(name: PCWSTR) -> Option<()> {
    match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, name) } {
        Ok(h) => wake(h),
        Err(e) if is_access_denied(&e) => tell_already_running(),
        Err(_) => return None, // ERROR_FILE_NOT_FOUND: nobody holds the lock
    }
    Some(())
}

/// First thing at start. true = this is the only copy and now holds the lock; false = another copy
/// runs and has been asked to show its window, so this one should quit right away.
pub fn claim() -> bool {
    claim_as(if crate::portable::on() { ON_A_STICK } else { NAME })
}

fn claim_as(name: PCWSTR) -> bool {
    if wake_existing(name).is_some() {
        return false;
    }
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // without the descriptor: default security, then only same-elevation copies can wake us
        let _ = ConvertStringSecurityDescriptorToSecurityDescriptorW(SDDL, SDDL_REVISION_1, &mut sd, None);
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let r = CreateEventW(Some(&sa), false, false, name);
        let err = GetLastError();
        if !sd.0.is_null() {
            LocalFree(Some(HLOCAL(sd.0)));
        }
        match r {
            // another copy started at the same moment and won
            Ok(h) if err == ERROR_ALREADY_EXISTS => {
                wake(h);
                false
            }
            Ok(h) => {
                *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Lock { event: h.0 as isize, stop: 0, waiter: None });
                true
            }
            // the same race, against a copy whose event we may only set
            Err(e) if is_access_denied(&e) => {
                if wake_existing(name).is_none() {
                    tell_already_running();
                }
                false
            }
            // no lock at all (should not happen): better two copies than none
            Err(_) => true,
        }
    }
}

fn start_waiter(l: &mut Lock) {
    let Some(app) = APP.get().cloned() else { return };
    let Ok(stop) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else { return };
    l.stop = stop.0 as isize;
    let (event, stop) = (l.event, l.stop);
    l.waiter = Some(std::thread::spawn(move || {
        loop {
            let r = unsafe { WaitForMultipleObjects(&[handle(event), handle(stop)], false, INFINITE) };
            if r != WAIT_OBJECT_0 {
                return;
            }
            crate::util::log(&tr!("又打开了一次机灵：没有再启动一个，把已经在运行的窗口调到了前面"));
            crate::tray::show(&app);
        }
    }));
}

/// From setup, once the window and the tray exist: show the window whenever a later copy wakes us.
pub fn listen(app: &AppHandle) {
    let _ = APP.set(app.clone());
    if let Some(l) = LOCK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        start_waiter(l);
    }
}

/// Let go of the lock: on exit (a launch while this copy is closing then starts a fresh one instead
/// of waking one that is going away), and before `relaunch_admin` starts the elevated copy, which
/// has to take the lock itself.
pub fn release() {
    let Some(mut l) = LOCK.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    unsafe {
        if l.stop != 0 {
            let _ = SetEvent(handle(l.stop));
        }
        if let Some(t) = l.waiter.take() {
            let _ = t.join();
        }
        let _ = CloseHandle(handle(l.event));
        if l.stop != 0 {
            let _ = CloseHandle(handle(l.stop));
        }
    }
}

/// Take the lock back after a failed hand-over (UAC declined). If another copy got it meanwhile,
/// that one has just been woken; this window stays open without the lock.
pub fn reclaim() {
    if claim() {
        if let Some(l) = LOCK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            start_waiter(l);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptor_parses() {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows::Win32::Security::PSECURITY_DESCRIPTOR;
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(super::SDDL, SDDL_REVISION_1, &mut sd, None).unwrap();
            assert!(!sd.0.is_null());
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }

    /// claim → a second copy wakes the first → release → the name is free again.
    #[test]
    fn claim_wake_release() {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;
        let owned = windows::core::HSTRING::from(format!("Local\\RigWise.Test.{}", std::process::id()));
        let name = windows::core::PCWSTR(owned.as_ptr());
        assert!(super::wake_existing(name).is_none());
        assert!(super::claim_as(name));
        let event = super::LOCK.lock().unwrap().as_ref().unwrap().event;
        assert_eq!(unsafe { WaitForSingleObject(super::handle(event), 0) }, WAIT_TIMEOUT);
        // a second copy: wakes the first and must quit
        assert!(!super::claim_as(name));
        assert_eq!(unsafe { WaitForSingleObject(super::handle(event), 0) }, WAIT_OBJECT_0);
        // auto-reset: the wake is consumed once
        assert_eq!(unsafe { WaitForSingleObject(super::handle(event), 0) }, WAIT_TIMEOUT);
        super::release();
        assert!(super::LOCK.lock().unwrap().is_none());
        assert!(super::wake_existing(name).is_none());
    }
}
