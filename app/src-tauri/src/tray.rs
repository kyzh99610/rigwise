//! Notification-area (tray) icon and a menu to open the window, jump to the live monitor, or quit.
//! Closing the window can hide it here instead of quitting (setting `close_to_tray`).
//!
//! Hovering the icon shows a small panel like Task Manager's performance list (CPU, memory, graphics,
//! disks, network, each with its last minute as a curve): a second, borderless window
//! ("flyout", `flyout.html`) that never takes the focus or the mouse. It is made on the first hover
//! and only hidden afterwards. The icon's own tooltip (CPU load, temperature, memory) is cleared
//! while the panel shows, and stays for keyboard and screen-reader users, and as the fallback when
//! the panel can't be made. The hover ends when tray-icon reports Leave or when `watch` sees the
//! cursor off the icon, whichever comes first.

use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::Foundation::{FILETIME, HWND, POINT, RECT};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, GetWindowRect, HWND_TOPMOST, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow,
    WindowFromPoint,
};

use crate::{sensors, util};

const TRAY_ID: &str = "main";
pub const FLYOUT: &str = "flyout";
/// Width of the hover panel in logical pixels (its height comes from the page).
const FLYOUT_W: f64 = 300.0;
/// How long the cursor rests on the icon before the panel shows.
const HOVER_DELAY: Duration = Duration::from_millis(300);

/// How often `watch` compares the cursor with the icon while a hover lasts.
const WATCH_EVERY: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Hover {
    /// the cursor is on the icon
    inside: bool,
    /// a click put the panel away: it stays away until the cursor leaves the icon
    quiet: bool,
    /// bumped on every enter, leave and click, so a late show from an earlier hover is dropped
    turn: u64,
    /// bumped when a hover starts, so the `watch` of an earlier one ends nothing
    visit: u64,
    /// the icon's rectangle in physical pixels: left, top, right, bottom
    rect: Option<(i32, i32, i32, i32)>,
    /// the panel was shown during this hover
    shown: bool,
    /// the panel window couldn't be made: keep the text tooltip instead
    broken: bool,
}

impl Hover {
    /// The cursor is on the icon: start a hover unless one is going on. Returns the new hover's
    /// `visit`.
    fn arrive(&mut self, rect: (i32, i32, i32, i32)) -> Option<u64> {
        self.rect = Some(rect);
        if self.inside {
            return None;
        }
        self.inside = true;
        self.quiet = false;
        self.shown = false;
        self.turn += 1;
        self.visit += 1;
        Some(self.visit)
    }

    /// A click: no panel until the cursor leaves. Returns whether the panel was shown.
    fn put_away(&mut self) -> bool {
        self.quiet = true;
        self.turn += 1;
        std::mem::take(&mut self.shown)
    }

    /// The cursor left the icon. With `visit`, only if that hover is still going on. Returns
    /// whether the panel was shown, or None when nothing ended.
    fn end(&mut self, visit: Option<u64>) -> Option<bool> {
        if visit.is_some_and(|v| v != self.visit || !self.inside) {
            return None;
        }
        self.inside = false;
        self.quiet = false;
        self.turn += 1;
        Some(std::mem::take(&mut self.shown))
    }
}

static HOVER: Mutex<Option<Hover>> = Mutex::new(None);

fn hover<R>(f: impl FnOnce(&mut Hover) -> R) -> R {
    let mut g = HOVER.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Hover::default))
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let open = MenuItem::with_id(app, "open", tr!("打开机灵"), true, None::<&str>)?;
    let monitor = MenuItem::with_id(app, "monitor", tr!("实时监控"), true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", tr!("退出"), true, None::<&str>)?;
    Menu::with_items(app, &[&open, &monitor, &sep, &quit])
}

/// Take the icon out of the notification area (the development build's hidden normal window
/// after an admin relaunch).
pub fn remove(app: &AppHandle) {
    let _ = app.remove_tray_by_id(TRAY_ID);
}

/// Rebuild the menu after the display language changed (the tooltip follows on its next tick).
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
            let app = tray.app_handle();
            match e {
                TrayIconEvent::Click { button, button_state, rect, .. } => {
                    // a click (left: open the window, right: the menu) puts the panel away until
                    // the cursor leaves the icon
                    arrive(app, rect);
                    if hover(Hover::put_away) {
                        sensors::set_flyout(app, false);
                    }
                    hide_flyout(app);
                    if button == MouseButton::Left && button_state == MouseButtonState::Up {
                        show(app);
                    }
                }
                // tray-icon sends Enter once until its own Leave: when `watch` ended the hover
                // first, the next one starts with a Move
                TrayIconEvent::Enter { rect, .. } | TrayIconEvent::Move { rect, .. } => {
                    if arrive(app, rect) {
                        enter(app);
                    }
                }
                TrayIconEvent::Leave { .. } => leave(app, None),
                _ => {}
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

fn phys(r: tauri::Rect) -> (i32, i32, i32, i32) {
    let p = r.position.to_physical::<i32>(1.0);
    let s = r.size.to_physical::<i32>(1.0);
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

/// The cursor is on the icon: start a hover and its `watch` unless one is going on. True if it did.
fn arrive(app: &AppHandle, rect: tauri::Rect) -> bool {
    let Some(visit) = hover(|h| h.arrive(phys(rect))) else { return false };
    watch(app.clone(), visit);
    true
}

/// tray-icon reports Leave from a timer that it starts on the second mouse move over the icon. A
/// hover that brings only one (the hidden-icons popup closing under the cursor, a quick pass) never
/// got a Leave, and the panel, always on top, stayed until the next hover. So while a hover lasts,
/// the cursor is compared with the icon here too.
fn watch(app: AppHandle, visit: u64) {
    std::thread::spawn(move || {
        let mut away = 0;
        loop {
            std::thread::sleep(WATCH_EVERY);
            if !hover(|h| h.inside && h.visit == visit) {
                return;
            }
            // twice in a row, so one failed look-up doesn't end a hover
            away = if on_icon(&app) { 0 } else { away + 1 };
            if away >= 2 {
                leave(&app, Some(visit));
                return;
            }
        }
    });
}

/// Whether the cursor is on the icon now; false when either can't be found (a locked screen, the
/// icon in the closed hidden-icons popup), as in tray-icon's own check.
fn on_icon(app: &AppHandle) -> bool {
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    let Some(r) = app.tray_by_id(TRAY_ID).and_then(|t| t.rect().ok().flatten()) else { return false };
    let (l, t, r, b) = phys(r);
    (l..r).contains(&p.x) && (t..b).contains(&p.y)
}

/// A hover started: show the panel if the cursor stays a moment.
fn enter(app: &AppHandle) {
    let Some(turn) = hover(|h| (!h.broken).then_some(h.turn)) else { return };
    // the panel says it all; Windows' own tooltip would cover part of it
    if let Some(t) = app.tray_by_id(TRAY_ID) {
        let _ = t.set_tooltip(None::<&str>);
    }
    let app = app.clone();
    // a new thread: making a window from the event loop's own thread can hang on Windows
    std::thread::spawn(move || {
        std::thread::sleep(HOVER_DELAY);
        if hover(|h| h.inside && h.turn == turn) {
            open_flyout(&app);
        }
    });
}

/// The cursor left the icon: hide the panel. With `visit` (from `watch`), only if that hover is
/// still going on.
fn leave(app: &AppHandle, visit: Option<u64>) {
    let Some(shown) = hover(|h| h.end(visit)) else { return };
    hide_flyout(app);
    if shown {
        sensors::set_flyout(app, false);
    }
}

/// The panel is shown with SetWindowPos (Tauri's `show` would take the focus), so it is hidden the
/// same way: Tauri still thinks it hidden and would skip the call.
fn hide_flyout(app: &AppHandle) {
    if let Some(Ok(h)) = app.get_webview_window(FLYOUT).map(|w| w.hwnd()) {
        let _ = unsafe { ShowWindow(HWND(h.0 as _), SW_HIDE) };
    }
}

fn open_flyout(app: &AppHandle) {
    hover(|h| h.shown = true);
    sensors::set_flyout(app, true);
    if app.get_webview_window(FLYOUT).is_some() {
        // the page draws the newest numbers, measures itself and calls `fit`, which shows it
        let _ = app.emit_to(FLYOUT, "flyout-show", ());
        return;
    }
    let mut b = tauri::WebviewWindowBuilder::new(app, FLYOUT, tauri::WebviewUrl::App("flyout.html".into()))
        .title("RigWise")
        .inner_size(FLYOUT_W, 200.0)
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focused(false)
        .focusable(false)
        .shadow(true)
        .visible(false);
    // every window of one WebView2 folder must be opened with the same browser arguments
    if let Some(a) = app.config().app.windows.first().and_then(|w| w.additional_browser_args.clone()) {
        b = b.additional_browser_args(&a);
    }
    match b.build() {
        Ok(w) => {
            // it shows information only: clicks and the wheel go to whatever is below
            let _ = w.set_ignore_cursor_events(true);
        }
        Err(e) => {
            util::log(&format!("tray panel: {e}"));
            hover(|h| {
                h.broken = true;
                h.shown = false;
            });
            sensors::set_flyout(app, false);
        }
    }
}

/// The panel page laid itself out at `height` logical pixels: size it and put it next to the icon,
/// inside the work area of the screen the icon is on, without taking the focus.
pub fn fit(app: &AppHandle, height: f64) {
    let Some(w) = app.get_webview_window(FLYOUT) else { return };
    let (inside, rect) = hover(|h| (h.inside && h.shown, h.rect));
    let Some((l, t, r, b)) = rect.filter(|_| inside) else {
        // the cursor left while the page was getting ready
        hide_flyout(app);
        return;
    };
    let (cx, cy) = ((l + r) / 2, (t + b) / 2);
    let Ok(Some(m)) = app.monitor_from_point(cx as f64, cy as f64) else { return };
    let k = m.scale_factor();
    let a = m.work_area();
    let (wl, wt) = (a.position.x, a.position.y);
    let (wr, wb) = (wl + a.size.width as i32, wt + a.size.height as i32);
    let (ww, wh) = ((FLYOUT_W * k).round() as i32, (height.clamp(60.0, 900.0) * k).round() as i32);
    let gap = (8.0 * k).round() as i32;
    let mut icon = (l, t, r, b);
    if t < wb && b > wt {
        // an icon in the hidden-icons popup: stay clear of the whole popup, not just the icon
        let mut p = RECT::default();
        let root = unsafe { GetAncestor(WindowFromPoint(POINT { x: cx, y: cy }), GA_ROOT) };
        if !root.is_invalid() && unsafe { GetWindowRect(root, &mut p) }.is_ok() && p.left <= l && p.right >= r && p.top <= t && p.bottom >= b && p.bottom - p.top < (wb - wt) / 2 {
            icon = (l, p.top, r, p.bottom);
        }
    }
    let Ok(h) = w.hwnd() else { return };
    let h = HWND(h.0 as _);
    // The window's frame takes a few pixels of the size SetWindowPos gets, so measure the page's
    // area and grow the window by the difference. More than once: moving to a screen with another
    // scale resizes the window on the way.
    let (mut ow, mut oh) = (ww, wh);
    for _ in 0..3 {
        let (x, y) = flyout_pos(icon, (wl, wt, wr, wb), (ow, oh), gap);
        let _ = unsafe { SetWindowPos(h, Some(HWND_TOPMOST), x, y, ow, oh, SWP_NOACTIVATE | SWP_SHOWWINDOW) };
        let mut c = RECT::default();
        if unsafe { GetClientRect(h, &mut c) }.is_ok() && c.right > 0 && c.bottom > 0 {
            (ow, oh) = (ww + (ow - c.right).clamp(0, 64), wh + (oh - c.bottom).clamp(0, 64));
        }
    }
}

/// Where the panel goes: on the inner side of the taskbar next to the icon (above it for the usual
/// bottom taskbar), else above the icon (the overflow area), kept inside the work area.
fn flyout_pos(icon: (i32, i32, i32, i32), work: (i32, i32, i32, i32), size: (i32, i32), gap: i32) -> (i32, i32) {
    let (l, t, r, b) = icon;
    let (wl, wt, wr, wb) = work;
    let (ww, wh) = size;
    let (cx, cy) = ((l + r) / 2, (t + b) / 2);
    let (x, y) = if t >= wb {
        (cx - ww / 2, wb - wh - gap)
    } else if b <= wt {
        (cx - ww / 2, wt + gap)
    } else if r <= wl {
        (wl + gap, cy - wh / 2)
    } else if l >= wr {
        (wr - ww - gap, cy - wh / 2)
    } else if t - wh - gap >= wt {
        (cx - ww / 2, t - wh - gap)
    } else {
        (cx - ww / 2, b + gap)
    };
    (x.clamp(wl + gap, (wr - ww - gap).max(wl + gap)), y.clamp(wt + gap, (wb - wh - gap).max(wt + gap)))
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

/// Memory in use and total, GB: Task Manager's figure (`sensors::memory_now`), else total − available.
fn memory() -> Option<(f64, f64)> {
    let gb = |b: u64| b as f64 / 1073741824.0;
    if let Some((used, total)) = sensors::memory_now() {
        return Some((gb(used), gb(total)));
    }
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some((gb(m.ullTotalPhys - m.ullAvailPhys), gb(m.ullTotalPhys)))
}

fn tooltip_loop(app: AppHandle) {
    let mut cpu = CpuLoad(None);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
        // while the panel may show (it says it all); again after a click put it away
        if hover(|h| h.inside && !h.quiet && !h.broken) {
            continue;
        }
        let mut lines = vec![tr!("机灵 RigWise")];
        let mut c = String::new();
        // the sampler's figure when it runs (Task Manager's, as the panel and the monitor show it);
        // the idle-time share otherwise. Ask for the next idle-time value either way, so a fallback
        // after the sampler stops is a fresh 2-s value.
        let idle_share = cpu.next();
        if let Some(p) = sensors::recent_cpu_load().or(idle_share) {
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

#[cfg(test)]
mod tests {
    use super::{Hover, flyout_pos};

    const ICON: (i32, i32, i32, i32) = (2963, 2040, 3043, 2160);

    #[test]
    fn a_hover_ends_once_whoever_sees_the_cursor_leave() {
        let mut h = Hover::default();
        let v = h.arrive(ICON).expect("a hover starts");
        // more moves on the icon: the same hover
        assert_eq!(h.arrive(ICON), None);
        h.shown = true;
        // `watch` saw the cursor leave: the panel goes
        assert_eq!(h.end(Some(v)), Some(true));
        assert!(!h.inside);
        // tray-icon's own Leave afterwards changes nothing that matters
        assert_eq!(h.end(None), Some(false));
        // tray-icon still thinks the cursor is on the icon, so the next hover starts with a Move
        let w = h.arrive(ICON).expect("a new hover");
        assert_ne!(v, w);
        // the old hover's watch must not end the new one
        assert_eq!(h.end(Some(v)), None);
        assert!(h.inside);
    }

    #[test]
    fn a_click_keeps_the_panel_away_until_the_cursor_leaves() {
        let mut h = Hover::default();
        h.arrive(ICON);
        h.shown = true;
        let turn = h.turn;
        assert!(h.put_away());
        // a show that was waiting for the hover delay is dropped, and moves don't start a hover
        assert_ne!(h.turn, turn);
        assert_eq!(h.arrive(ICON), None);
        assert!(h.quiet && h.inside);
        h.end(None);
        assert!(!h.quiet);
        assert!(h.arrive(ICON).is_some());
    }

    #[test]
    fn panel_sits_next_to_the_taskbar() {
        // 1920×1080, taskbar at the bottom (work area ends at 1032): above the icon, inside the screen
        let work = (0, 0, 1920, 1032);
        assert_eq!(flyout_pos((1700, 1040, 1724, 1072), work, (300, 400), 8), (1562, 624));
        // an icon near the right edge: kept inside
        assert_eq!(flyout_pos((1890, 1040, 1914, 1072), work, (300, 400), 8), (1612, 624));
        // taskbar at the top
        assert_eq!(flyout_pos((1700, 8, 1724, 40), (0, 48, 1920, 1080), (300, 400), 8), (1562, 56));
        // taskbar on the right
        assert_eq!(flyout_pos((1880, 900, 1904, 924), (0, 0, 1860, 1080), (300, 400), 8), (1552, 672));
        // the overflow area: inside the work area, above the icon
        assert_eq!(flyout_pos((1600, 900, 1624, 924), work, (300, 400), 8), (1462, 492));
    }
}
