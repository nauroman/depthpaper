//! A small card on the desktop that tells how far the preparation of a photo is, one per monitor
//! that waits for its picture, or why the picture stands still. It lies in the wallpaper's layer, behind the icons, so it bothers
//! nobody and is there as soon as the desktop is. It lives on the window thread.

use std::cell::RefCell;
use std::sync::Mutex;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::desktop::{self, Monitor};
use crate::progress::Note;

const CLASS: PCWSTR = w!("DepthPaper.card");

// In units of 1/96 inch.
const WIDTH: i32 = 380;
const HEIGHT: i32 = 92;
const EDGE: i32 = 20;
/// Above the taskbar.
const LIFT: i32 = 48;
/// Without the bar the text stands this much lower, in the middle.
const LOWER: i32 = 12;

const BACK: COLORREF = COLORREF(0x202020);
const TEXT: COLORREF = COLORREF(0xFFFFFF);
const FAINT: COLORREF = COLORREF(0xC8C8C8);
const GROOVE: COLORREF = COLORREF(0x505050);
/// The blue of Windows on dark ground; the order is blue, green, red.
const BAR: COLORREF = COLORREF(0xFFCD60);

/// What each monitor should show.
static WANTED: Mutex<Vec<(Monitor, Note)>> = Mutex::new(Vec::new());

/// Shows these cards and takes all others away. May be called often: only changes cost something.
pub fn show(cards: Vec<(Monitor, Note)>) {
    let mut wanted = WANTED.lock().unwrap();
    let same = wanted.len() == cards.len() && wanted.iter().zip(&cards).all(|(a, b)| a.0.rect == b.0.rect && a.1 == b.1);
    if !same {
        *wanted = cards;
        drop(wanted);
        desktop::refresh_cards();
    }
}

struct Card {
    window: HWND,
    area: RECT,
    dpi: i32,
    note: Note,
}

thread_local! {
    static CARDS: RefCell<Vec<Card>> = const { RefCell::new(Vec::new()) };
}

/// Brings the windows in line with what is wanted. On the window thread.
pub fn refresh() {
    let wanted = WANTED.lock().unwrap().clone();
    // Taken out meanwhile: Windows calls `proc` from within these functions.
    let before = CARDS.take();
    let (mut keep, mut gone): (Vec<Card>, Vec<Card>) =
        before.into_iter().partition(|c| unsafe { IsWindow(Some(c.window)).as_bool() } && wanted.iter().any(|w| w.0.rect == c.area));
    for c in gone.drain(..) {
        unsafe { _ = DestroyWindow(c.window) };
    }
    let mut changed = vec![];
    for (m, note) in wanted {
        match keep.iter_mut().find(|c| c.area == m.rect) {
            Some(c) if c.note == note => {}
            Some(c) => {
                c.note = note;
                changed.push(c.window);
            }
            None => match unsafe { create(&m, note) } {
                Ok(c) => {
                    changed.push(c.window);
                    keep.push(c);
                }
                Err(e) => eprintln!("no card on the desktop: {e:#}"),
            },
        }
    }
    CARDS.set(keep);
    for w in changed {
        unsafe {
            let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(w), None, false);
        }
    }
}

unsafe fn create(m: &Monitor, note: Note) -> anyhow::Result<Card> {
    unsafe {
        let program: HINSTANCE = GetModuleHandleW(None)?.into();
        // The second time Windows says that it knows the class already.
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: program,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        let (mut dpi, mut same) = (96, 96);
        let _ = GetDpiForMonitor(MonitorFromRect(&m.rect, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        let dpi = dpi as i32;
        let px = |v: i32| v * dpi / 96;
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let place = RECT {
            left: (m.work.left + m.work.right - w) / 2,
            top: m.work.bottom - px(LIFT) - h,
            right: (m.work.left + m.work.right - w) / 2 + w,
            bottom: m.work.bottom - px(LIFT),
        };
        let window = desktop::child_of_the_desktop(CLASS, &place, program)?;
        // Windows owns the region from now on.
        SetWindowRgn(window, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, px(16), px(16))), false);
        Ok(Card { window, area: m.rect, dpi, note })
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut p);
                CARDS.with_borrow(|all| {
                    if let Some(c) = all.iter().find(|c| c.window == h) {
                        paint(dc, c);
                    }
                });
                let _ = EndPaint(h, &p);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

/// Paints into memory first: otherwise it would flicker at every percent.
unsafe fn paint(screen: HDC, c: &Card) {
    unsafe {
        let px = |v: i32| v * c.dpi / 96;
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let dc = CreateCompatibleDC(Some(screen));
        let picture = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, picture.into());

        let fill = |r: RECT, colour: COLORREF| {
            let brush = CreateSolidBrush(colour);
            FillRect(dc, &r, brush);
            let _ = DeleteObject(brush.into());
        };
        fill(RECT { left: 0, top: 0, right: w, bottom: h }, BACK);
        SetBkMode(dc, TRANSPARENT);
        let write = |text: &str, top: i32, size: i32, weight: FONT_WEIGHT, colour: COLORREF| {
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let before = SelectObject(dc, font.into());
            SetTextColor(dc, colour);
            let mut text: Vec<u16> = HSTRING::from(text).to_vec();
            let mut r = RECT { left: px(EDGE), top: px(top), right: w - px(EDGE), bottom: px(top + 2 * size) };
            DrawTextW(dc, &mut text, &mut r, DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(dc, before);
            let _ = DeleteObject(font.into());
        };
        let lower = if c.note.percent.is_none() { LOWER } else { 0 };
        write(&c.note.title, 13 + lower, 15, FW_SEMIBOLD, TEXT);
        write(&c.note.line, 38 + lower, 13, FW_NORMAL, FAINT);
        if let Some(percent) = c.note.percent {
            let bar = RECT { left: px(EDGE), top: px(68), right: w - px(EDGE), bottom: px(72) };
            fill(bar, GROOVE);
            fill(RECT { right: bar.left + (bar.right - bar.left) * percent as i32 / 100, ..bar }, BAR);
        }

        let _ = BitBlt(screen, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old);
        let _ = DeleteObject(picture.into());
        let _ = DeleteDC(dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::Busy;
    use crate::progress::{Progress, paused};
    use std::time::Duration;

    /// To look at: `cargo test cards_on_the_desktop -- --ignored`.
    #[test]
    #[ignore = "shows cards on the desktop for some seconds"]
    fn cards_on_the_desktop() {
        desktop::use_real_pixels();
        let monitors = desktop::monitors();
        let host = desktop::start(monitors.clone(), true).unwrap();
        for i in 0..40u8 {
            let p = Progress { percent: 20 + i, left: Some(200.0 - 4.0 * i as f32) };
            show(monitors.iter().map(|m| (*m, p.note())).collect());
            std::thread::sleep(Duration::from_millis(250));
        }
        for by in [Busy::Processor, Busy::Graphics] {
            show(monitors.iter().map(|m| (*m, paused(by))).collect());
            std::thread::sleep(Duration::from_secs(5));
        }
        show(vec![]);
        std::thread::sleep(Duration::from_millis(500));
        assert!(WANTED.lock().unwrap().is_empty());
        drop(host);
        desktop::stop();
    }
}
