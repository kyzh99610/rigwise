//! Notification-area (tray) icon: a tooltip with CPU load, temperature and memory, and a menu to
//! open the window, jump to the live monitor, or quit. Closing the window can hide it here instead
//! of quitting (setting `close_to_tray`).

use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::sensors;

const TRAY_ID: &str = "main";

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let open = MenuItem::with_id(app, "open", tr!("打开机灵"), true, None::<&str>)?;
    let monitor = MenuItem::with_id(app, "monitor", tr!("实时监控"), true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", tr!("退出"), true, None::<&str>)?;
    Menu::with_items(app, &[&open, &monitor, &sep, &quit])
}

/// Rebuild the menu after the display language changed (the tooltip follows on its next tick).
/// Take the icon out of the notification area (the development build's hidden normal window
/// after an admin relaunch).
pub fn remove(app: &AppHandle) {
    let _ = app.remove_tray_by_id(TRAY_ID);
}

pub fn refresh(app: &AppHandle) {
    if let (Some(tray), Ok(m)) = (app.tray_by_id(TRAY_ID), menu(app)) {
        let _ = tray.set_menu(Some(m));
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let menu = menu(app)?;
    let mut b = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(tr!("机灵 RigWise"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show(app),
            "monitor" => {
                show(app);
                let _ = app.emit("tray-nav", "monitor");
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    let app = app.clone();
    std::thread::spawn(move || tooltip_loop(app));
    Ok(())
}

/// Bring the main window to the front: restore it if minimized, show it if hidden to the tray.
pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn ticks(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Whole-machine CPU busy share since the previous call (GetSystemTimes; kernel time includes idle).
struct CpuLoad(Option<(u64, u64)>);

impl CpuLoad {
    fn next(&mut self) -> Option<f64> {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let (idle, total) = (ticks(idle), ticks(kernel) + ticks(user));
        let prev = self.0.replace((idle, total));
        let (i0, t0) = prev?;
        let dt = total.saturating_sub(t0);
        (dt > 0).then(|| (1.0 - idle.saturating_sub(i0) as f64 / dt as f64).clamp(0.0, 1.0) * 100.0)
    }
}

fn memory() -> Option<(f64, f64)> {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    let gb = |b: u64| b as f64 / 1073741824.0;
    Some((gb(m.ullTotalPhys - m.ullAvailPhys), gb(m.ullTotalPhys)))
}

fn tooltip_loop(app: AppHandle) {
    let mut cpu = CpuLoad(None);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
        let mut lines = vec![tr!("机灵 RigWise")];
        let mut c = String::new();
        if let Some(p) = cpu.next() {
            c = format!("CPU {p:.0}%");
        }
        if let Some(t) = sensors::recent_cpu_temp() {
            c = if c.is_empty() { format!("CPU {t:.0} °C") } else { format!("{c} · {t:.0} °C") };
        }
        if !c.is_empty() {
            lines.push(c);
        }
        if let Some((used, total)) = memory() {
            lines.push(tr!("内存 {used:.1} / {total:.0} GB", used, total));
        }
        let _ = tray.set_tooltip(Some(lines.join("\n")));
    }
}
