//! The rescue mode's window (rescue.rs), made of Windows' own controls: the recovery environment has no WebView2.
//!
//! It has no Chinese, Japanese or Korean font either, but those of the boot menu lie in `Windows\Boot\Fonts`. They
//! are loaded for this process only and can be drawn in two heights only (`PICTURES`). What Windows itself draws, the
//! title bar and its message boxes, has only boxes for such signs: the title is English then, and questions get a
//! window of their own (`dialog`). When a language can't be shown, the window speaks English.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::rescue::{self, Files, Seen};
use crate::undelete::Drive;
use crate::util::{self, fmt_size, log};

/// from winuser.h; the windows crate has it only with all of its common controls
const EM_SETLIMITTEXT: u32 = 0x00C5;
const DONE: u32 = WM_APP + 1;
const STEP: u32 = WM_APP + 2;

// the controls' numbers
const TEXT: usize = 100;
const STATUS: usize = 101;
const REPORT: usize = 102;
const COPY: usize = 103;
const AGAIN: usize = 104;
const CLOSE: usize = 105;
const WHAT: usize = 106;
const WHERE: usize = 107;
const START: usize = 108;
const BACK: usize = 109;
const LABEL_WHAT: usize = 110;
const LABEL_WHERE: usize = 111;
const HEAD: usize = 112;
/// in a question's own window
const SAID: usize = 113;
/// IDOK and IDCANCEL: what the Enter and the Esc key send
const YES: usize = 1;
const NO: usize = 2;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Page {
    #[default]
    Result,
    Copy,
}

/// What a thread hands to the window.
enum Done {
    Seen(Box<Seen>),
    Files(Files),
    Copied(Result<String, String>),
}

#[derive(Default)]
struct State {
    font: HFONT,
    /// a line's height
    unit: i32,
    page: Page,
    busy: bool,
    seen: Option<Seen>,
    files: Option<Arc<Files>>,
    to: Vec<(Drive, bool)>,
    stop: Arc<AtomicBool>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// A window handle that may go to another thread, which only posts messages to it.
#[derive(Clone, Copy)]
struct Hand(isize);

impl Hand {
    fn window(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    fn post<T>(self, kind: u32, what: T) {
        let p = Box::into_raw(Box::new(what));
        if unsafe { PostMessageW(Some(self.window()), kind, WPARAM(0), LPARAM(p as isize)) }.is_err() {
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

// ------------------------------------------------------------------ the font

/// (language, the font it normally has, the boot menu's font of the same script)
const FONTS: [(&str, &str, &str); 4] = [("zh-CN", "Microsoft YaHei UI", "chs_boot"), ("zh-TW", "Microsoft JhengHei UI", "cht_boot"), ("ja", "Yu Gothic UI", "jpn_boot"), ("ko", "Malgun Gothic", "kor_boot")];

fn font(face: &str, height: i32) -> HFONT {
    unsafe { CreateFontW(-height, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, &HSTRING::from(face)) }
}

/// The boot menu's fonts hold only pictures of their signs, in these heights, and no outlines. At any other height
/// Windows measures their text and draws nothing at all: the whole window was empty in the first real recovery
/// environment (9950X on the Colorful bench, 2026-12-31).
const PICTURES: [i32; 2] = [24, 30];

/// The height the boot menu's fonts can be drawn in that is nearest to the wanted one.
fn drawable(height: i32) -> i32 {
    PICTURES.into_iter().min_by_key(|p| (p - height).abs()).unwrap_or(height)
}

/// Whether the font really is there, has every sign of `text` and draws it in this height.
fn shows(face: &str, height: i32, text: &str) -> bool {
    missing(face, text).is_some_and(|m| m.is_empty()) && blank(face, height, text).is_empty()
}

/// The signs of `text` that leave nothing on the screen in this height.
fn blank(face: &str, height: i32, text: &str) -> String {
    let side = height * 2;
    let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: side, biHeight: -side, biPlanes: 1, biBitCount: 32, ..Default::default() };
    let info = BITMAPINFO { bmiHeader: head, ..Default::default() };
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let Ok(picture) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return text.into();
        };
        let f = font(face, height);
        let old = (SelectObject(dc, picture.into()), SelectObject(dc, f.into()));
        let gone = text.chars().filter(|c| {
            let _ = PatBlt(dc, 0, 0, side, side, WHITENESS);
            let _ = TextOutW(dc, height / 4, height / 4, c.encode_utf16(&mut [0; 2]));
            let _ = GdiFlush();
            let seen = std::slice::from_raw_parts(bits as *const u32, (side * side) as usize).iter().any(|p| p & 0xFF_FFFF != 0xFF_FFFF);
            !c.is_whitespace() && !seen
        });
        let gone = gone.collect();
        SelectObject(dc, old.0);
        SelectObject(dc, old.1);
        let _ = DeleteObject(f.into());
        let _ = DeleteObject(picture.into());
        let _ = DeleteDC(dc);
        gone
    }
}

/// The signs of `text` the font doesn't have; None: there is no such font.
fn missing(face: &str, text: &str) -> Option<String> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let f = font(face, 20);
        let old = SelectObject(dc, f.into());
        let mut b = [0u16; 64];
        let n = GetTextFaceW(dc, Some(&mut b)).max(0) as usize;
        let own = String::from_utf16_lossy(&b[..n.min(64)]).trim_end_matches('\0').eq_ignore_ascii_case(face);
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let mut signs = vec![0u16; wide.len()];
        GetGlyphIndicesW(dc, PCWSTR(wide.as_ptr()), wide.len() as i32 - 1, signs.as_mut_ptr(), GGI_MARK_NONEXISTING_GLYPHS);
        SelectObject(dc, old);
        let _ = DeleteObject(f.into());
        let _ = DeleteDC(dc);
        own.then(|| String::from_utf16_lossy(&wide.iter().zip(&signs).filter(|(c, s)| **s == 0xFFFF && **c != 0).map(|x| *x.0).collect::<Vec<_>>()))
    }
}

/// For a test in a normal Windows: a screen of this size ("1024x768") with nothing but the recovery environment's fonts.
fn as_there() -> Option<(i32, i32)> {
    let v = std::env::var("RIGWISE_BOOT_FONT").ok().filter(|_| cfg!(debug_assertions))?;
    let (w, h) = v.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The font for the language in use and its height, `height` where the font leaves the choice; None: this Windows
/// can't show the language.
fn face_for(lang: &str, height: i32, sample: &str) -> Option<(&'static str, i32)> {
    let Some((_, usual, boot)) = FONTS.iter().find(|f| f.0 == lang) else {
        // the recovery environment has Segoe UI only in bold
        return shows("Tahoma", height, sample).then_some(("Tahoma", height));
    };
    if as_there().is_none() && shows(usual, height, sample) {
        return Some((usual, height));
    }
    load(boot);
    let height = drawable(height);
    shows(boot, height, sample).then_some((*boot, height))
}

/// A font of the boot menu, for this process only. The number of fonts loaded.
fn load(boot: &str) -> i32 {
    unsafe { AddFontResourceExW(&HSTRING::from(format!(r"{}\Boot\Fonts\{boot}.ttf", util::windir())), FR_PRIVATE, None) }
}

// ------------------------------------------------------------------ the window

fn title_in(lang: &str) -> String {
    let key = tk!("机灵 RigWise {version}，救援模式");
    crate::i18n::lookup(lang, key).unwrap_or(key).replace("{version}", env!("CARGO_PKG_VERSION"))
}

/// Shows the window and comes back when it is closed.
pub fn run() -> windows::core::Result<()> {
    let _ = unsafe { SetProcessDPIAware() };
    let (sw, sh) = as_there().unwrap_or_else(|| unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) });
    // the recovery environment doesn't scale: on a 4K screen its letters would be tiny
    let wanted = (sh / 58).clamp(15, 40);
    let sample = || [tr!("查出来的问题"), tr!("只看不改：检查不会动这台电脑上的任何东西。"), tr!("看不到电脑里的硬盘")].concat();
    let (face, size) = face_for(crate::i18n::current(), wanted, &sample()).unwrap_or_else(|| {
        log(&format!("rescue: no font for {}, English instead", crate::i18n::current()));
        crate::i18n::apply("en");
        ("Tahoma", wanted)
    });
    log(&format!("rescue: screen {sw} x {sh}, {face}, {size} pixels"));
    unsafe {
        let (w, h) = ((size * 66).min(sw * 96 / 100), (size * 48).min(sh * 90 / 100));
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module.into(),
            lpszClassName: w!("RigWiseRescue"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(module.into()), PCWSTR(32512 as _)).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            ..Default::default()
        };
        RegisterClassW(&class);
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(on_dialog), lpszClassName: w!("RigWiseRescueBox"), ..class });
        state(|s| (s.font, s.unit) = (font(face, size), size));
        // Windows writes the title in its own font, which has no such signs where the boot menu's are needed
        let title = if FONTS.iter().any(|f| f.2 == face) { title_in("en") } else { title_in(crate::i18n::current()) };
        let title = HSTRING::from(title);
        // a test window stays off the screen of whoever works at the PC
        let hidden = hidden();
        let (x, y, more) = if hidden { (-20000, 0, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) } else { ((sw - w) / 2, (sh - h) / 2, WINDOW_EX_STYLE(0)) };
        let me = CreateWindowExW(more, class.lpszClassName, &title, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, w, h, None, None, Some(module.into()), None)?;
        let _ = ShowWindow(me, if hidden { SW_SHOWNOACTIVATE } else { SW_SHOW });
        check(me);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            // Tab, Enter and the arrow keys go from control to control: there may be no mouse
            if !IsDialogMessageW(me, &m).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    Ok(())
}

fn make(me: HWND) {
    let font = state(|s| s.font);
    let button = WS_CHILD | WS_TABSTOP;
    let list = WS_CHILD | WS_TABSTOP | WS_VSCROLL | WS_BORDER | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32);
    let read = WS_CHILD | WS_TABSTOP | WS_VSCROLL | WS_BORDER | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32);
    let head = format!("{}\r\n{}  https://{}", tr!("只看不改：检查不会动这台电脑上的任何东西。"), tr!("作者：{author}", author = util::AUTHOR), util::HOME);
    let all: [(usize, PCWSTR, String, WINDOW_STYLE); 13] = [
        (HEAD, w!("STATIC"), head, WS_CHILD),
        (TEXT, w!("EDIT"), String::new(), read),
        (LABEL_WHAT, w!("STATIC"), tr!("要复制的文件夹（点一下选中，再点一下取消）："), WS_CHILD),
        (WHAT, w!("LISTBOX"), String::new(), list | WINDOW_STYLE(LBS_MULTIPLESEL as u32)),
        (LABEL_WHERE, w!("STATIC"), tr!("复制到："), WS_CHILD),
        (WHERE, w!("LISTBOX"), String::new(), list),
        (STATUS, w!("STATIC"), String::new(), WS_CHILD),
        (REPORT, w!("BUTTON"), tr!("存一份报告"), button),
        (COPY, w!("BUTTON"), tr!("复制文件…"), button),
        (AGAIN, w!("BUTTON"), tr!("重新检查"), button),
        (START, w!("BUTTON"), tr!("开始复制"), button),
        (BACK, w!("BUTTON"), tr!("返回"), button),
        (CLOSE, w!("BUTTON"), tr!("关闭"), button),
    ];
    for (id, class, text, style) in all {
        let made = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(text), style, 0, 0, 10, 10, Some(me), Some(HMENU(id as *mut _)), None, None) };
        if let Ok(c) = made {
            unsafe {
                SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                // an EDIT takes 32 KB otherwise
                if id == TEXT {
                    SendMessageW(c, EM_SETLIMITTEXT, Some(WPARAM(4 << 20)), None);
                }
            }
        }
    }
    show(me);
}

fn item(me: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(Some(me), id as i32) }.unwrap_or_default()
}

fn say(me: HWND, id: usize, text: &str) {
    let _ = unsafe { SetWindowTextW(item(me, id), &HSTRING::from(text)) };
}

/// Which controls are there, and which can be used.
fn show(me: HWND) {
    let (page, busy, drives) = state(|s| (s.page, s.busy, s.seen.as_ref().is_some_and(|x| x.admin && !x.drives.is_empty())));
    let here = |id: usize| match id {
        HEAD | STATUS | CLOSE => true,
        TEXT | REPORT | COPY | AGAIN => page == Page::Result,
        _ => page == Page::Copy,
    };
    let seen = state(|s| s.seen.is_some());
    for id in [HEAD, TEXT, LABEL_WHAT, WHAT, LABEL_WHERE, WHERE, STATUS, REPORT, COPY, AGAIN, START, BACK, CLOSE] {
        let c = item(me, id);
        let on = match id {
            REPORT => !busy && seen,
            COPY => !busy && drives,
            AGAIN | WHAT | WHERE | BACK => !busy,
            // while files are copied this button stops it
            START => true,
            _ => true,
        };
        unsafe {
            let _ = ShowWindow(c, if here(id) { SW_SHOWNA } else { SW_HIDE });
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(c, on);
        }
    }
    say(me, START, &if busy { tr!("停止") } else { tr!("开始复制") });
    lay_out(me);
}

fn lay_out(me: HWND) {
    let (u, page) = state(|s| (s.unit, s.page));
    let mut r = RECT::default();
    if unsafe { GetClientRect(me, &mut r) }.is_err() || r.right == 0 {
        return;
    }
    let (gap, line) = (u * 2 / 3, u * 3 / 2);
    let (w, h) = (r.right - 2 * gap, r.bottom);
    let put = |id: usize, x: i32, y: i32, w: i32, h: i32| {
        let _ = unsafe { MoveWindow(item(me, id), x, y, w.max(1), h.max(1), true) };
    };
    let tall = line + gap;
    let top = gap + 2 * line + gap;
    let foot = h - gap - tall;
    let status = foot - gap - 2 * line;
    put(HEAD, gap, gap, w, 2 * line);
    put(STATUS, gap, status, w, 2 * line);
    let room = status - gap - top;
    put(TEXT, gap, top, w, room);
    // most of it for the folders
    let places = (room / 4).max(3 * line);
    let folders = room - places - 2 * line - gap;
    put(LABEL_WHAT, gap, top, w, line);
    put(WHAT, gap, top + line, w, folders);
    put(LABEL_WHERE, gap, top + line + folders + gap, w, line);
    put(WHERE, gap, top + 2 * line + folders + gap, w, places);
    let mut x = gap;
    for id in if page == Page::Result { [REPORT, COPY, AGAIN] } else { [START, BACK, 0] } {
        if id != 0 {
            let wide = width(me, id) + 2 * u;
            put(id, x, foot, wide, tall);
            x += wide + gap;
        }
    }
    let wide = width(me, CLOSE) + 2 * u;
    put(CLOSE, r.right - gap - wide, foot, wide, tall);
}

fn width(me: HWND, id: usize) -> i32 {
    unsafe {
        let c = item(me, id);
        let mut b = [0u16; 128];
        let n = GetWindowTextW(c, &mut b).max(0) as usize;
        let dc = GetDC(Some(c));
        let old = SelectObject(dc, state(|s| s.font).into());
        let mut s = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &b[..n], &mut s);
        SelectObject(dc, old);
        ReleaseDC(Some(c), dc);
        s.cx
    }
}

unsafe extern "system" fn on_message(me: HWND, kind: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match kind {
        WM_CREATE => make(me),
        WM_SIZE => lay_out(me),
        // text on white, like the rest of the window
        WM_CTLCOLORSTATIC => unsafe {
            SetBkColor(HDC(a.0 as *mut _), COLORREF(GetSysColor(COLOR_WINDOW)));
            return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
        },
        WM_COMMAND => {
            let (id, what) = (a.0 & 0xFFFF, a.0 >> 16 & 0xFFFF);
            match id {
                // IsDialogMessageW: the Esc key
                2 | CLOSE if what == 0 => leave(me),
                AGAIN if what == 0 => check(me),
                REPORT if what == 0 => report(me),
                COPY if what == 0 => open_copy(me),
                BACK if what == 0 => {
                    state(|s| s.page = Page::Result);
                    say(me, STATUS, "");
                    show(me);
                }
                START if what == 0 => start_copy(me),
                WHAT if what == LBN_SELCHANGE as usize => count(me),
                _ => return unsafe { DefWindowProcW(me, kind, a, b) },
            }
        }
        STEP => {
            let text = unsafe { Box::from_raw(b.0 as *mut String) };
            if state(|s| s.busy) {
                say(me, STATUS, &text);
            }
        }
        DONE => arrived(me, *unsafe { Box::from_raw(b.0 as *mut Done) }),
        WM_CLOSE => leave(me),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(me, kind, a, b) },
    }
    LRESULT(0)
}

fn hidden() -> bool {
    cfg!(debug_assertions) && std::env::var_os("RIGWISE_DEBUG_HIDDEN").is_some()
}

fn tell(me: HWND, text: &str) {
    dialog(me, text, &[(YES, tr!("确定"))]);
}

fn ask(me: HWND, text: &str) -> bool {
    dialog(me, text, &[(YES, tr!("是")), (NO, tr!("否"))]) == YES
}

/// A window like Windows' own message box, but in this window's font. Comes back with the button's number; Esc and
/// the X are `NO`.
fn dialog(me: HWND, text: &str, buttons: &[(usize, String)]) -> usize {
    // two can be open at once: files are done while the question is there whether to stop. So each has its own answer
    let answer = Cell::new(0usize);
    let (u, font) = state(|s| (s.unit, s.font));
    let (gap, tall) = (u, u * 3 / 2 + u * 2 / 3);
    unsafe {
        let mut over = RECT::default();
        let _ = GetWindowRect(me, &mut over);
        let mut r = RECT { right: (u * 36).min((over.right - over.left) * 9 / 10), ..Default::default() };
        let dc = GetDC(Some(me));
        let old = SelectObject(dc, font.into());
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(dc, &mut wide, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(Some(me), dc);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        // room for the buttons under a short text; a little more than measured, a static text breaks its lines itself
        let (w, h) = (r.right.max(u * 16) + u / 2, r.bottom + u / 4);
        let mut all = RECT { left: 0, top: 0, right: w + 2 * gap, bottom: h + tall + 3 * gap };
        let _ = AdjustWindowRectEx(&mut all, style, false, WS_EX_DLGMODALFRAME);
        let (aw, ah) = (all.right - all.left, all.bottom - all.top);
        let (x, y) = ((over.left + over.right - aw) / 2, (over.top + over.bottom - ah) / 2);
        let module = GetModuleHandleW(None).ok().map(Into::into);
        let more = if hidden() { WS_EX_DLGMODALFRAME | WS_EX_NOACTIVATE } else { WS_EX_DLGMODALFRAME };
        let Ok(it) = CreateWindowExW(more, w!("RigWiseRescueBox"), w!("RigWise"), style, x, y, aw, ah, Some(me), None, module, None) else { return NO };
        SetWindowLongPtrW(it, GWLP_USERDATA, &answer as *const Cell<usize> as isize);
        let part = |class: PCWSTR, text: &str, style: WINDOW_STYLE, id: usize, x: i32, y: i32, w: i32, h: i32| {
            let c = CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(text), WS_CHILD | WS_VISIBLE | style, x, y, w, h, Some(it), Some(HMENU(id as *mut _)), None, None).unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(0)));
        };
        // SS_NOPREFIX: a folder may have an & in its name
        part(w!("STATIC"), text, WINDOW_STYLE(0x80), SAID, gap, gap, w, h);
        let each = u * 6;
        for (i, (id, text)) in buttons.iter().enumerate() {
            let left = gap + w - (buttons.len() - i) as i32 * (each + gap) + gap;
            part(w!("BUTTON"), text, WS_TABSTOP | WINDOW_STYLE(if i == 0 { BS_DEFPUSHBUTTON } else { BS_PUSHBUTTON } as u32), *id, left, h + 2 * gap, each, tall);
        }
        let was_off = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(me, false).as_bool();
        let _ = ShowWindow(it, if hidden() { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !hidden() {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(item(it, buttons[0].0)));
        }
        let mut m = MSG::default();
        while answer.get() == 0 && IsWindow(Some(it)).as_bool() {
            if !GetMessageW(&mut m, None, 0, 0).as_bool() {
                // the program ends: the loop below this one has to hear of it too
                PostQuitMessage(m.wParam.0 as i32);
                break;
            }
            if !IsDialogMessageW(it, &m).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        // before the box goes, else another program's window comes to the front
        if !was_off {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(me, true);
        }
        let _ = DestroyWindow(it);
    }
    if answer.get() == 0 { NO } else { answer.get() }
}

unsafe extern "system" fn on_dialog(it: HWND, kind: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    let said = match kind {
        WM_COMMAND if a.0 >> 16 & 0xFFFF == 0 && matches!(a.0 & 0xFFFF, YES | NO) => a.0 & 0xFFFF,
        WM_CLOSE => NO,
        WM_CTLCOLORSTATIC => return unsafe { on_message(it, kind, a, b) },
        _ => return unsafe { DefWindowProcW(it, kind, a, b) },
    };
    // `dialog` waits until the box is gone, so its answer is still there
    if let Some(answer) = unsafe { (GetWindowLongPtrW(it, GWLP_USERDATA) as *const Cell<usize>).as_ref() } {
        answer.set(said);
    }
    LRESULT(0)
}

fn leave(me: HWND) {
    let copying = state(|s| s.busy && s.files.is_some());
    if copying && !ask(me, &tr!("还在复制文件。停下来并关闭吗？")) {
        return;
    }
    state(|s| s.stop.store(true, Ordering::Relaxed));
    crate::undelete::cancel();
    let _ = unsafe { DestroyWindow(me) };
}

/// Runs `job` on a thread of its own; its answer comes back as a message.
fn work(me: HWND, job: impl FnOnce(&dyn Fn(String), &AtomicBool) -> Done + Send + 'static) {
    let (hand, stop) = (Hand(me.0 as isize), Arc::new(AtomicBool::new(false)));
    state(|s| {
        s.busy = true;
        s.stop = stop.clone();
    });
    show(me);
    std::thread::spawn(move || {
        let done = job(&|t| hand.post(STEP, t), &stop);
        hand.post(DONE, done);
    });
}

fn check(me: HWND) {
    state(|s| (s.seen, s.files, s.page) = (None, None, Page::Result));
    say(me, TEXT, "");
    work(me, |step, _| Done::Seen(Box::new(rescue::look(&mut |t| step(t)))));
}

fn arrived(me: HWND, d: Done) {
    state(|s| s.busy = false);
    match d {
        Done::Seen(s) => {
            say(me, TEXT, &rescue::text(&s).replace('\n', "\r\n"));
            say(me, STATUS, &tr!("检查完了。"));
            state(|x| x.seen = Some(*s));
        }
        Done::Files(f) => {
            let list = item(me, WHAT);
            for x in &f.folders {
                add(list, &format!("{}    {}", f.name(x), tr!("{n} 个文件，{size}", n = x.files.len(), size = fmt_size(x.size))));
            }
            say(me, STATUS, &if f.unread.is_empty() && f.folders.is_empty() { tr!("没找到可以复制的文件。") } else { f.unread.join("  ") });
            state(|s| s.files = Some(Arc::new(f)));
        }
        Done::Copied(r) => {
            let text = r.unwrap_or_else(|e| e);
            say(me, STATUS, text.lines().next().unwrap_or_default());
            show(me);
            fill_places(me);
            tell(me, &text);
            return;
        }
    }
    show(me);
}

fn add(list: HWND, text: &str) {
    let text = HSTRING::from(text);
    unsafe { SendMessageW(list, LB_ADDSTRING, None, Some(LPARAM(text.as_ptr() as isize))) };
}

fn report(me: HWND) {
    let said = state(|s| s.seen.as_ref().map(rescue::save));
    match said {
        Some(Ok(p)) => say(me, STATUS, &tr!("报告存好了：{path}", path = p)),
        Some(Err(e)) => say(me, STATUS, &e),
        None => {}
    }
}

fn open_copy(me: HWND) {
    let Some(seen) = state(|s| s.seen.clone()) else { return };
    state(|s| s.page = Page::Copy);
    fill_places(me);
    if state(|s| s.files.is_some()) {
        say(me, STATUS, "");
        return show(me);
    }
    unsafe { SendMessageW(item(me, WHAT), LB_RESETCONTENT, None, None) };
    work(me, move |step, stop| {
        let mut last = std::time::Instant::now();
        step(tr!("正在看有哪些文件…"));
        Done::Files(rescue::files(&seen, &mut |drive, done, all| {
            if last.elapsed().as_millis() > 400 {
                last = std::time::Instant::now();
                step(tr!("正在看 {drive} 上有哪些文件（{p}%）…", drive, p = done * 100 / all.max(1)));
            }
            !stop.load(Ordering::Relaxed)
        }))
    });
}

fn fill_places(me: HWND) {
    let Some(to) = state(|s| s.seen.as_ref().map(rescue::targets)) else { return };
    let list = item(me, WHERE);
    unsafe { SendMessageW(list, LB_RESETCONTENT, None, None) };
    for (d, same) in &to {
        let name = [d.letter.as_str(), d.label.as_str()].join(" ").trim().to_string();
        let free = fmt_size(d.free);
        add(list, &format!("{name}    {}", if *same { tr!("剩 {free}，和 Windows 在同一块硬盘上", free) } else { tr!("剩 {free}", free) }));
    }
    if to.is_empty() {
        add(list, &tr!("没有可以存的盘。插上移动硬盘或者大一点的 U 盘，再点“返回”和“复制文件…”。"));
    } else {
        unsafe { SendMessageW(list, LB_SETCURSEL, Some(WPARAM(0)), None) };
    }
    state(|s| s.to = to);
}

fn picked(me: HWND) -> Vec<usize> {
    let list = item(me, WHAT);
    unsafe {
        let n = SendMessageW(list, LB_GETSELCOUNT, None, None).0.max(0) as usize;
        let mut b = vec![0i32; n];
        SendMessageW(list, LB_GETSELITEMS, Some(WPARAM(n)), Some(LPARAM(b.as_mut_ptr() as isize)));
        b.into_iter().map(|i| i as usize).collect()
    }
}

/// (files, bytes) in the folders that are picked.
fn sum(me: HWND) -> (usize, u64) {
    let ids = picked(me);
    state(|s| s.files.as_ref().map(|f| ids.iter().filter_map(|i| f.folders.get(*i)).fold((0, 0), |a, x| (a.0 + x.files.len(), a.1 + x.size))).unwrap_or_default())
}

fn count(me: HWND) {
    let (n, size) = sum(me);
    say(me, STATUS, &if n == 0 { String::new() } else { tr!("选了 {n} 个文件，{size}", n, size = fmt_size(size)) });
}

fn start_copy(me: HWND) {
    if state(|s| s.busy) {
        state(|s| s.stop.store(true, Ordering::Relaxed));
        crate::undelete::cancel();
        return say(me, STATUS, &tr!("正在停下…"));
    }
    let (folders, (n, size)) = (picked(me), sum(me));
    if n == 0 {
        return say(me, STATUS, &tr!("先在上面选至少一个文件夹。"));
    }
    let at = unsafe { SendMessageW(item(me, WHERE), LB_GETCURSEL, None, None) }.0;
    let Some(letter) = state(|s| usize::try_from(at).ok().and_then(|i| s.to.get(i)).map(|d| d.0.letter.clone())) else {
        return say(me, STATUS, &tr!("先选一个要存到的盘。"));
    };
    if !ask(me, &tr!("把 {n} 个文件（{size}）复制到 {drive}？原来的文件不会动。", n, size = fmt_size(size), drive = letter)) {
        return;
    }
    let Some(files) = state(|s| s.files.clone()) else { return };
    work(me, move |step, stop| {
        let mut last = std::time::Instant::now();
        Done::Copied(rescue::copy(&files, &folders, &letter, &mut |i, all, done, need| {
            if last.elapsed().as_millis() > 400 {
                last = std::time::Instant::now();
                step(tr!("正在复制第 {n} / {total} 个文件（{done} / {all}）…", n = i, total = all, done = fmt_size(done), all = fmt_size(need)));
            }
            !stop.load(Ordering::Relaxed)
        }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything the rescue mode can say, in each language, with nothing but the fonts of the recovery environment.
    #[test]
    fn the_recovery_environment_has_the_letters() {
        let sources = [include_str!("rescue.rs"), include_str!("rescue_ui.rs"), include_str!("disk.rs"), include_str!("undelete.rs")];
        let keys: Vec<String> = sources.iter().flat_map(|s| s.split("\n#[cfg(test)]").next().unwrap().split("tr!(\"").skip(1)).filter_map(|s| Some(s.split('"').next()?.replace(r"\\", r"\"))).collect();
        assert!(keys.len() > 250);
        for (lang, _, _) in crate::i18n::LANGS {
            let face = FONTS.iter().find(|f| f.0 == *lang).map_or("Tahoma", |f| f.2);
            if face != "Tahoma" && load(face) == 0 {
                continue;
            }
            let mut signs: Vec<char> = keys.iter().flat_map(|k| crate::i18n::lookup(lang, k).map_or(k.as_str(), |s| s).chars()).chain("■→°/0123456789".chars()).filter(|c| !c.is_control()).collect();
            signs.sort();
            signs.dedup();
            let signs: String = signs.iter().collect();
            let gone = missing(face, &signs).unwrap_or_else(|| panic!("no font {face}"));
            assert_eq!(gone, "", "{lang} in {face}");
            // having a sign isn't enough: the boot menu's fonts draw nothing in most heights
            for height in if face == "Tahoma" { vec![15, 18, 24, 37, 40] } else { PICTURES.to_vec() } {
                assert_eq!(blank(face, height, &signs), "", "{lang} in {face}, {height} pixels");
            }
        }
    }

    /// Whatever the screen: the boot menu's fonts are used in a height they can be drawn in, and only there.
    #[test]
    fn boot_fonts_are_drawn() {
        assert_eq!([0, 15, 18, 24, 26, 28, 37, 40].map(drawable), [24, 24, 24, 24, 24, 30, 30, 30]);
        for (lang, _, boot) in FONTS {
            if load(boot) == 0 {
                continue;
            }
            let sample = crate::i18n::lookup(lang, "没找到可以复制的文件。").unwrap_or("没找到可以复制的文件。");
            for screen in [600, 768, 900, 1080, 1200, 1440, 1600, 2160, 4320] {
                assert!(shows(boot, drawable((screen / 58).clamp(15, 40)), sample), "{lang}, a screen {screen} pixels high");
            }
            // 1080 and 2160 pixels, as 0.11.1 did it
            assert!(!shows(boot, 18, sample) && !shows(boot, 37, sample), "{lang}: this Windows' {boot} has more than two heights");
        }
    }
}
