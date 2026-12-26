//! The settings window: how far the picture moves with the head, how deep it is, how softly it
//! moves, whether all monitors share one photo, and whether to pause while the PC is busy. Every
//! change shows on the desktop at once, so there is nothing to confirm. It lives on the window
//! thread, like the tray icon that opens it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::desktop::{self, Command};
use crate::words::say;

/// How the user likes the picture. Shift, depth and smoothness in percent, see `app::Settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taste {
    pub shift: u32,
    pub depth: u32,
    pub smooth: u32,
    pub one_scene: bool,
    /// Pause while other programs keep the computer busy.
    pub step_back: bool,
}

const MOST_SHIFT: u32 = 100;
const MOST_SMOOTH: u32 = 100;
pub const MOST_DEPTH: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    taste: Taste,
    /// What the button "Defaults" brings back.
    usual: Taste,
    /// The picture follows the mouse: then the shift does not matter.
    mouse: bool,
    monitors: usize,
    /// A scene is being prepared.
    preparing: bool,
    /// The picture stands still, because the computer is busy.
    paused: bool,
}

const NOTHING: Taste = Taste { shift: 0, depth: 0, smooth: 0, one_scene: false, step_back: false };
static NOW: Mutex<Status> = Mutex::new(Status { taste: NOTHING, usual: NOTHING, mouse: false, monitors: 1, preparing: false, paused: false });
static WINDOW: AtomicIsize = AtomicIsize::new(0);

const CLASS: PCWSTR = w!("DepthPaper.settings");
const REFRESH: u32 = WM_APP + 1;
/// Not in the Windows metadata: the position of a slider.
const TBM_GETPOS: u32 = WM_USER;

const SHIFT_TEXT: i32 = 10;
const SHIFT: i32 = 11;
const DEPTH_TEXT: i32 = 12;
const DEPTH: i32 = 13;
const ONE_SCENE: i32 = 14;
const STEP_BACK: i32 = 15;
const NOTE: i32 = 16;
const DEFAULTS: i32 = 17;
const SMOOTH_TEXT: i32 = 18;
const SMOOTH: i32 = 19;
/// Esc sends this number, Enter the other one.
const CLOSE: i32 = IDCANCEL.0;
const ENTER: i32 = IDOK.0;

const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0);
const WIDTH: i32 = 430;

fn update(change: impl FnOnce(&mut Status)) {
    let mut now = NOW.lock().unwrap();
    let before = *now;
    change(&mut now);
    let window = WINDOW.load(Ordering::Relaxed);
    if *now != before && window != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(window as *mut _)), REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

/// Called once at the start.
pub fn begin(taste: Taste, usual: Taste, monitors: usize) {
    update(|s| (s.taste, s.usual, s.monitors) = (taste, usual, monitors));
}

/// The taste was changed somewhere else, such as in the menu.
pub fn set_taste(taste: Taste) {
    update(|s| s.taste = taste);
}

pub fn set_state(mouse: bool, preparing: bool, paused: bool) {
    update(|s| (s.mouse, s.preparing, s.paused) = (mouse, preparing, paused));
}

/// Keyboard use of the window: Tab, arrows, Esc. Returns whether the message was for it.
pub fn takes(msg: &MSG) -> bool {
    let window = WINDOW.load(Ordering::Relaxed);
    window != 0 && unsafe { IsDialogMessageW(HWND(window as *mut _), msg).as_bool() }
}

/// Where everything is, in units of 1/96 inch: number, left, top, width, height. And the
/// height of the window.
fn places(monitors: usize) -> (Vec<(i32, [i32; 4])>, i32) {
    let (left, wide) = (18, WIDTH - 36);
    let mut all = vec![
        (SHIFT_TEXT, [left, 16, wide, 20]),
        (SHIFT, [left - 8, 38, wide + 16, 32]),
        (DEPTH_TEXT, [left, 84, wide, 20]),
        (DEPTH, [left - 8, 106, wide + 16, 32]),
        (SMOOTH_TEXT, [left, 152, wide, 20]),
        (SMOOTH, [left - 8, 174, wide + 16, 32]),
    ];
    let mut y = 218;
    if monitors > 1 {
        all.push((ONE_SCENE, [left, y, wide, 22]));
        y += 28;
    }
    all.push((STEP_BACK, [left, y, wide, 22]));
    y += 32;
    all.push((NOTE, [left, y, wide, 20]));
    y += 32;
    all.push((DEFAULTS, [WIDTH - 18 - 100 - 10 - 124, y, 124, 30]));
    all.push((CLOSE, [WIDTH - 18 - 100, y, 100, 30]));
    (all, y + 30 + 18)
}

/// Opens the window near the clock, or brings it to the front. Only for the window thread.
pub fn open() {
    if let Err(e) = unsafe { show() } {
        eprintln!("settings window: {e}");
    }
}

unsafe fn show() -> windows::core::Result<()> {
    unsafe {
        let window = WINDOW.load(Ordering::Relaxed);
        if window != 0 {
            let h = HWND(window as *mut _);
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            return Ok(());
        }
        let program: HINSTANCE = GetModuleHandleW(None)?.into();
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_STANDARD_CLASSES,
        });
        // The second time Windows says that it knows the class already.
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: program,
            hIcon: desktop::large_icon(),
            hIconSm: desktop::icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut _),
            lpszClassName: CLASS,
            ..Default::default()
        });

        let monitors = NOW.lock().unwrap().monitors;
        let (x, y) = desktop::cursor();
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut same) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        let scaled = |v: i32| v * dpi as i32 / 96;
        let mut r = RECT { left: 0, top: 0, right: scaled(WIDTH), bottom: scaled(places(monitors).1) };
        AdjustWindowRectExForDpi(&mut r, STYLE, false, WINDOW_EX_STYLE(0), dpi)?;
        let (wide, high) = (r.right - r.left, r.bottom - r.top);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            &HSTRING::from(say("DepthPaper Settings", "Настройки DepthPaper")),
            STYLE,
            info.rcWork.right - wide - scaled(16),
            info.rcWork.bottom - high - scaled(16),
            wide,
            high,
            None,
            None,
            Some(program),
            None,
        )?;
        WINDOW.store(h.0 as isize, Ordering::Relaxed);

        // In the order of the Tab key. A text right before a slider also names it for screen readers.
        let slider = WINDOW_STYLE(TBS_HORZ | TBS_AUTOTICKS) | WS_TABSTOP;
        let button = WINDOW_STYLE(BS_PUSHBUTTON as u32) | WS_TABSTOP;
        let tick = WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP;
        let plain = WINDOW_STYLE(0);
        for (id, class, text, style) in [
            (SHIFT_TEXT, w!("STATIC"), "", plain),
            (SHIFT, TRACKBAR_CLASSW, "", slider),
            (DEPTH_TEXT, w!("STATIC"), "", plain),
            (DEPTH, TRACKBAR_CLASSW, "", slider),
            (SMOOTH_TEXT, w!("STATIC"), "", plain),
            (SMOOTH, TRACKBAR_CLASSW, "", slider),
            (ONE_SCENE, w!("BUTTON"), say("One photo across all monitors", "Одно фото на все мониторы"), tick),
            (STEP_BACK, w!("BUTTON"), say("Pause while other programs keep the PC busy", "Пауза, когда компьютер сильно загружен"), tick),
            (NOTE, w!("STATIC"), "", plain),
            (DEFAULTS, w!("BUTTON"), say("Defaults", "По умолчанию"), button),
            (CLOSE, w!("BUTTON"), say("Close", "Закрыть"), button),
        ] {
            if id == ONE_SCENE && monitors < 2 {
                continue;
            }
            let number = Some(HMENU(id as isize as *mut _));
            CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(text), style | WS_CHILD | WS_VISIBLE, 0, 0, 0, 0, Some(h), number, Some(program), None)?;
        }
        for (id, most) in [(SHIFT, MOST_SHIFT), (DEPTH, MOST_DEPTH), (SMOOTH, MOST_SMOOTH)] {
            tell(h, id, TBM_SETRANGE, 0, (most << 16) as isize);
            tell(h, id, TBM_SETTICFREQ, most as usize / 10, 0);
            tell(h, id, TBM_SETPAGESIZE, 0, 10);
        }
        arrange(h);
        refresh(h);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
        if let Ok(first) = GetDlgItem(Some(h), if NOW.lock().unwrap().mouse { DEPTH } else { SHIFT }) {
            let _ = SetFocus(Some(first));
        }
        Ok(())
    }
}

unsafe fn tell(h: HWND, id: i32, message: u32, w: usize, l: isize) -> isize {
    unsafe { SendDlgItemMessageW(h, id, message, WPARAM(w), LPARAM(l)).0 }
}

/// Puts everything into its place, in the size and font for the monitor the window is on.
unsafe fn arrange(h: HWND) {
    unsafe {
        let dpi = GetDpiForWindow(h);
        let scaled = |v: i32| v * dpi as i32 / 96;
        let mut m = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let known = SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, m.cbSize, Some(&mut m as *mut _ as *mut _), 0, dpi);
        let font = if known.is_ok() { CreateFontIndirectW(&m.lfMessageFont) } else { HFONT::default() };
        for (id, [x, y, wide, high]) in places(NOW.lock().unwrap().monitors).0 {
            if let Ok(c) = GetDlgItem(Some(h), id) {
                let _ = SetWindowPos(c, None, scaled(x), scaled(y), scaled(wide), scaled(high), SWP_NOZORDER | SWP_NOACTIVATE);
                tell(h, id, WM_SETFONT, font.0 as usize, 1);
            }
        }
        let old = SetWindowLongPtrW(h, GWLP_USERDATA, font.0 as isize);
        if old != 0 {
            let _ = DeleteObject(HGDIOBJ(old as *mut _));
        }
    }
}

/// Shows what is set.
unsafe fn refresh(h: HWND) {
    unsafe {
        let s = *NOW.lock().unwrap();
        tell(h, SHIFT, TBM_SETPOS, 1, s.taste.shift as isize);
        tell(h, DEPTH, TBM_SETPOS, 1, s.taste.depth as isize);
        tell(h, SMOOTH, TBM_SETPOS, 1, s.taste.smooth as isize);
        tell(h, ONE_SCENE, BM_SETCHECK, s.taste.one_scene as usize, 0);
        tell(h, STEP_BACK, BM_SETCHECK, s.taste.step_back as usize, 0);
        for id in [SHIFT_TEXT, SHIFT, ONE_SCENE] {
            if let Ok(c) = GetDlgItem(Some(h), id) {
                let _ = EnableWindow(c, !s.mouse);
            }
        }
        let note = if s.paused {
            say("Paused: other programs keep the PC busy.", "Сейчас пауза: компьютер занят другими программами.")
        } else if s.preparing {
            say("Preparing the picture, this takes about a minute\u{2026}", "Готовлю картинку, это займёт около минуты\u{2026}")
        } else if s.mouse {
            say("The picture follows the mouse, so it only turns.", "Картинка следует за мышью, поэтому только поворачивается.")
        } else {
            ""
        };
        let _ = SetDlgItemTextW(h, NOTE, &HSTRING::from(note));
        name(h, s.taste);
    }
}

unsafe fn name(h: HWND, t: Taste) {
    let shift = say("How far the picture moves with your head", "Сдвиг картинки вслед за головой");
    let depth = say("Depth: near things against far ones", "Объём: разница ближнего и дальнего");
    let smooth = say("Smoothness: how softly the picture moves", "Плавность: насколько мягко движется картинка");
    unsafe {
        let _ = SetDlgItemTextW(h, SHIFT_TEXT, &HSTRING::from(format!("{shift}: {} %", t.shift)));
        let _ = SetDlgItemTextW(h, DEPTH_TEXT, &HSTRING::from(format!("{depth}: {} %", t.depth)));
        let _ = SetDlgItemTextW(h, SMOOTH_TEXT, &HSTRING::from(format!("{smooth}: {} %", t.smooth)));
    }
}

/// The user has moved or ticked something.
unsafe fn changed(h: HWND) {
    unsafe {
        let taste = {
            let mut now = NOW.lock().unwrap();
            let one_scene = if now.monitors > 1 { tell(h, ONE_SCENE, BM_GETCHECK, 0, 0) == 1 } else { now.taste.one_scene };
            let taste = Taste {
                shift: tell(h, SHIFT, TBM_GETPOS, 0, 0) as u32,
                depth: tell(h, DEPTH, TBM_GETPOS, 0, 0) as u32,
                smooth: tell(h, SMOOTH, TBM_GETPOS, 0, 0) as u32,
                one_scene,
                step_back: tell(h, STEP_BACK, BM_GETCHECK, 0, 0) == 1,
            };
            if taste == now.taste {
                return;
            }
            now.taste = taste;
            taste
        };
        name(h, taste);
        desktop::send(Command::Taste(taste));
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HSCROLL => changed(h),
            WM_COMMAND => match (wp.0 & 0xFFFF) as i32 {
                ONE_SCENE | STEP_BACK => changed(h),
                DEFAULTS => {
                    let usual = NOW.lock().unwrap().usual;
                    set_taste(usual);
                    desktop::send(Command::Taste(usual));
                }
                CLOSE | ENTER => {
                    let _ = DestroyWindow(h);
                }
                _ => {}
            },
            REFRESH => refresh(h),
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                arrange(h);
            }
            WM_DESTROY => {
                WINDOW.store(0, Ordering::Relaxed);
                let _ = DeleteObject(HGDIOBJ(SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *mut _));
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}
