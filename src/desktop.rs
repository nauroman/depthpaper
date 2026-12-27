//! Windows side of the wallpaper: a window behind the desktop icons, a tray menu,
//! and checks for whether the desktop is visible at all.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use anyhow::{Context, Result, bail};
pub use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSDisconnected, WTSFreeMemory, WTSINFOEX_LEVEL1_W, WTSINFOEXW,
    WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCSTR, PCWSTR, PWSTR, w};

use crate::again;
use crate::card;
use crate::options;
use crate::progress;
use crate::words::say;

#[derive(Clone, Copy, Debug, Default)]
pub struct Monitor {
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
    /// Physical size of the visible area.
    pub mm: [f32; 2],
}

impl Monitor {
    pub fn w(&self) -> i32 {
        self.rect.right - self.rect.left
    }
    pub fn h(&self) -> i32 {
        self.rect.bottom - self.rect.top
    }
    pub fn pixels(&self) -> (usize, usize) {
        (self.w() as usize, self.h() as usize)
    }
}

/// Tells Windows how to treat this program. By default it moves programs without an active
/// window to its slow, economical cores, which multiplies the time to analyse a picture.
pub fn economical(on: bool) {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const _,
            size_of_val(&state) as u32,
        );
    }
}

/// Real pixels instead of scaled ones. Must run before any window is created.
pub fn use_real_pixels() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// All monitors, primary first, then left to right.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        unsafe {
            let mut i = MONITORINFOEXW::default();
            i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(m, &mut i.monitorInfo).as_bool() {
                let name = PCWSTR(i.szDevice.as_ptr());
                let dc = CreateDCW(name, name, PCWSTR::null(), None);
                let mm = [GetDeviceCaps(Some(dc), HORZSIZE) as f32, GetDeviceCaps(Some(dc), VERTSIZE) as f32];
                let _ = DeleteDC(dc);
                (*(out.0 as *mut Vec<Monitor>)).push(Monitor {
                    rect: i.monitorInfo.rcMonitor,
                    work: i.monitorInfo.rcWork,
                    primary: i.monitorInfo.dwFlags & 1 != 0,
                    mm,
                });
            }
        }
        true.into()
    }
    let mut v: Vec<Monitor> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|m| (!m.primary, m.rect.left));
    for m in &mut v {
        // Some displays do not report a size; assume a common pixel density.
        if m.mm[0] < 100.0 || m.mm[1] < 60.0 {
            m.mm = [m.w() as f32 * 0.2, m.h() as f32 * 0.2];
        }
    }
    v
}

/// Whether these are no real monitors: when all of them are switched off or unplugged,
/// Windows pretends to have a single small one until they come back.
pub fn switched_off(monitors: &[RECT]) -> bool {
    match monitors {
        [] => true,
        [r] => r.right - r.left <= 1024 && r.bottom - r.top <= 768,
        _ => false,
    }
}

/// Date and time for the log.
pub fn time() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Wallpaper file of one monitor; Windows can show a different picture on each.
pub fn wallpaper(m: &Monitor) -> Option<std::path::PathBuf> {
    own_wallpaper(m).or_else(common_wallpaper)
}

fn own_wallpaper(m: &Monitor) -> Option<std::path::PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let d: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).ok()?;
        for i in 0..d.GetMonitorDevicePathCount().ok()? {
            let Ok(id) = d.GetMonitorDevicePathAt(i) else { continue };
            let mut file = None;
            if d.GetMonitorRECT(PCWSTR(id.0)).is_ok_and(|r| r == m.rect) {
                if let Ok(name) = d.GetWallpaper(PCWSTR(id.0)) {
                    file = name.to_string().ok().map(std::path::PathBuf::from).filter(|p| p.is_file());
                    CoTaskMemFree(Some(name.0 as *const _));
                }
            }
            CoTaskMemFree(Some(id.0 as *const _));
            if file.is_some() {
                return file;
            }
        }
        None
    }
}

/// The wallpaper Windows reports for the desktop as a whole.
fn common_wallpaper() -> Option<std::path::PathBuf> {
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let n = buf.iter().position(|c| *c == 0)?;
    let p = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    p.is_file().then_some(p)
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

// ---------------------------------------------------------------- window

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Recenter,
    /// Chosen in the settings window.
    Taste(options::Taste),
    /// Follow the head with the camera, or the mouse.
    UseCamera(bool),
    /// Explorer restarted and our window was destroyed with it.
    Reattach,
    Quit,
}

static COMMANDS: OnceLock<Mutex<mpsc::Sender<Command>>> = OnceLock::new();
static TRAY_OWNER: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static MOUSE_MODE: AtomicBool = AtomicBool::new(false);
static STATE: AtomicU8 = AtomicU8::new(State::Preparing as u8);
/// How far the photo is that is being prepared, in percent; `NO_WORK`: none is.
static PERCENT: AtomicU8 = AtomicU8::new(NO_WORK);
const NO_WORK: u8 = u8::MAX;
/// Windows closes the program: for an update from the Store or because the user signs out.
static CLOSED: AtomicBool = AtomicBool::new(false);
/// Windows has blanked the screens to save energy.
static SCREENS_OFF: AtomicBool = AtomicBool::new(false);

const TRAY: u32 = WM_APP + 1;
/// Posted by `quit_running` from another process.
const QUIT: u32 = again::QUIT;
/// Posted by a second copy that found this one running.
const HELLO: u32 = WM_APP + 3;
/// The cards on the desktop have changed.
const CARDS: u32 = WM_APP + 4;
const VIEW_CLASS: PCWSTR = w!("DepthPaper.view");

const WEBSITE: PCWSTR = w!("https://nauroman.github.io/depthpaper/");
const PRIVACY: PCWSTR = w!("https://nauroman.github.io/depthpaper/privacy.html");
const WALLPAPERS: PCWSTR = w!("ms-settings:personalization-background");
const CAMERA_ACCESS: PCWSTR = w!("ms-settings:privacy-webcam");
const STARTUP_APPS: PCWSTR = w!("ms-settings:startupapps");

pub fn set_mouse_mode(on: bool) {
    MOUSE_MODE.store(on, Ordering::Relaxed);
}

/// What the program is doing, for the tray icon and its menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Preparing,
    Camera,
    Mouse,
    /// Should use the camera, but there is none.
    NoCamera,
    /// Windows does not let the program use the camera.
    CameraBlocked,
    /// Nobody sees the desktop.
    Resting,
    /// The desktop shows a plain colour.
    NoPicture,
    /// Other programs need the computer.
    SteppedBack,
}

impl State {
    const ALL: [State; 8] = [
        State::Preparing,
        State::Camera,
        State::Mouse,
        State::NoCamera,
        State::CameraBlocked,
        State::Resting,
        State::NoPicture,
        State::SteppedBack,
    ];

    fn now() -> Self {
        Self::ALL[STATE.load(Ordering::Relaxed) as usize]
    }

    fn text(self) -> String {
        let percent = PERCENT.load(Ordering::Relaxed);
        if percent != NO_WORK {
            return format!("{}, {percent} %", State::Preparing.name());
        }
        self.name().into()
    }

    fn name(self) -> &'static str {
        match self {
            State::Preparing => say("preparing your picture", "готовлю картинку"),
            State::Camera => say("following your head", "следую за головой"),
            State::Mouse => say("following the mouse", "следую за мышью"),
            State::NoCamera => say("no camera, following the mouse", "нет камеры, следую за мышью"),
            State::CameraBlocked => say("camera not allowed, following the mouse", "камера запрещена, следую за мышью"),
            State::Resting => say("resting, the desktop is covered", "отдыхаю, рабочий стол закрыт"),
            State::SteppedBack => say("paused, the PC is busy", "пауза, компьютер занят"),
            State::NoPicture => say("choose a photo as wallpaper", "выберите фотографию для обоев"),
        }
    }
}

/// Tells the tray icon what is going on.
pub fn set_state(state: State) {
    let percent = progress::now().map_or(NO_WORK, |p| p.percent);
    let news = PERCENT.swap(percent, Ordering::Relaxed) != percent;
    if STATE.swap(state as u8, Ordering::Relaxed) != state as u8 || news {
        let t = TRAY_OWNER.load(Ordering::Relaxed);
        if t != 0 {
            unsafe {
                tray_icon(HWND(t as *mut _), NIM_MODIFY);
            }
        }
    }
}

/// Whether Windows, not the user, ended the program.
pub fn closed_by_windows() -> bool {
    CLOSED.load(Ordering::Relaxed)
}

fn tray_class() -> HSTRING {
    HSTRING::from(again::TRAY_CLASS)
}

pub fn send(c: Command) {
    if let Some(tx) = COMMANDS.get() {
        let _ = tx.lock().unwrap().send(c);
    }
}

unsafe extern "system" fn view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_NCHITTEST if GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CHILD.0 != 0 => {
                LRESULT(HTTRANSPARENT as isize)
            }
            WM_KEYDOWN if wp.0 == 0x1B => {
                send(Command::Quit);
                LRESULT(0)
            }
            WM_CLOSE => {
                send(Command::Quit);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

unsafe extern "system" fn tray_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            TRAY if matches!(lp.0 as u32, WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU) => {
                menu(h);
                LRESULT(0)
            }
            QUIT => {
                send(Command::Quit);
                LRESULT(0)
            }
            HELLO => {
                notify(say(
                    "DepthPaper is already running. Click this icon near the clock for its menu.",
                    "DepthPaper уже работает. Меню открывается щелчком по этому значку возле часов.",
                ));
                LRESULT(0)
            }
            CARDS => {
                card::refresh();
                LRESULT(0)
            }
            // The answer to WM_QUERYENDSESSION is yes by default.
            WM_ENDSESSION if wp.0 != 0 => {
                CLOSED.store(true, Ordering::Relaxed);
                send(Command::Quit);
                LRESULT(0)
            }
            WM_CLOSE => {
                CLOSED.store(true, Ordering::Relaxed);
                send(Command::Quit);
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                follow_theme();
                DefWindowProcW(h, msg, wp, lp)
            }
            WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
                let s = &*(lp.0 as *const POWERBROADCAST_SETTING);
                if s.PowerSetting == GUID_SESSION_DISPLAY_STATUS {
                    // 0 = off, 1 = on, 2 = dimmed.
                    SCREENS_OFF.store(s.Data[0] == 0, Ordering::Relaxed);
                }
                LRESULT(1)
            }
            m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
                let _ = tray_icon(h, NIM_ADD);
                send(Command::Reattach);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

/// Lets menus follow the dark or light mode of Windows. Windows offers this to desktop programs
/// only by number; where it is missing, menus stay light.
fn follow_theme() {
    unsafe {
        let Ok(theme) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        let by_number = |n: usize| GetProcAddress(theme, PCSTR(n as *const u8));
        let (Some(mode), Some(refresh), Some(flush)) = (by_number(135), by_number(104), by_number(136)) else { return };
        let mode: extern "system" fn(i32) -> i32 = std::mem::transmute(mode);
        let refresh: extern "system" fn() = std::mem::transmute(refresh);
        let flush: extern "system" fn() = std::mem::transmute(flush);
        refresh();
        mode(1);
        flush();
    }
}

fn open_page(address: PCWSTR) {
    unsafe {
        ShellExecuteW(None, w!("open"), address, None, None, SW_SHOWNORMAL);
    }
}

unsafe fn menu(h: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
            let _ = AppendMenuW(m, MF_STRING | flags, id, &HSTRING::from(text));
        };
        let line = || {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        };
        let ticked = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let (state, mouse) = (State::now(), MOUSE_MODE.load(Ordering::Relaxed));
        let (with_windows, pauses) = (crate::autostart::is_on(), options::pauses());

        add(0, &format!("DepthPaper  \u{b7}  {}", state.text()), MF_GRAYED);
        line();
        add(1, say("Follow My Head (Camera)", "Следить за головой (камера)"), ticked(!mouse));
        add(2, say("Follow the Mouse", "Следовать за мышью"), ticked(mouse));
        if state == State::CameraBlocked {
            add(3, say("Allow the Camera\u{2026}", "Разрешить камеру\u{2026}"), MENU_ITEM_FLAGS(0));
        }
        let centre = if mouse || state != State::Camera { MF_GRAYED } else { MENU_ITEM_FLAGS(0) };
        add(4, say("I'm Sitting in the Centre Now", "Сейчас я сижу по центру"), centre);
        line();
        add(6, say("Pause While the PC Is Busy", "Пауза, когда компьютер загружен"), ticked(pauses));
        add(5, say("Settings\u{2026}", "Настройки\u{2026}"), MENU_ITEM_FLAGS(0));
        add(7, say("Change Wallpaper\u{2026}", "Сменить обои\u{2026}"), MENU_ITEM_FLAGS(0));
        line();
        add(8, say("Open at Sign-in", "Открывать при входе в Windows"), ticked(with_windows));
        add(9, say("Privacy Policy\u{2026}", "Конфиденциальность\u{2026}"), MENU_ITEM_FLAGS(0));
        let about = say("About DepthPaper", "О программе DepthPaper");
        add(10, &format!("{about} {}\u{2026}", env!("CARGO_PKG_VERSION")), MENU_ITEM_FLAGS(0));
        line();
        add(11, say("Quit DepthPaper", "Выйти из DepthPaper"), MENU_ITEM_FLAGS(0));

        let (x, y) = cursor();
        // Without this the menu would not close on a click elsewhere.
        let _ = SetForegroundWindow(h);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, h, None);
        let _ = DestroyMenu(m);
        match id.0 {
            1 => send(Command::UseCamera(true)),
            2 => send(Command::UseCamera(false)),
            3 => open_page(CAMERA_ACCESS),
            4 => send(Command::Recenter),
            5 => options::open(),
            6 => options::set_pauses(!pauses),
            7 => open_page(WALLPAPERS),
            8 => start_with_windows(!with_windows),
            9 => open_page(PRIVACY),
            10 => open_page(WEBSITE),
            11 => send(Command::Quit),
            _ => {}
        }
    }
}

/// Changes the start at sign-in and tells the user when it did not work.
pub fn start_with_windows(on: bool) {
    match crate::autostart::set(on) {
        Ok(true) => {}
        // Switched off in the Windows settings; only the user can switch it on again there.
        Ok(false) => open_page(STARTUP_APPS),
        Err(e) => {
            eprintln!("start at sign-in: {e:#}");
            notify(say(
                "Windows did not let DepthPaper change whether it opens at sign-in.",
                "Windows не разрешила изменить запуск при входе.",
            ));
        }
    }
}

/// The keycap from the program file, resource 1, in the size of the notification area.
pub fn icon() -> HICON {
    unsafe {
        let program: Option<HINSTANCE> = GetModuleHandleW(None).ok().map(Into::into);
        let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        match LoadImageW(program, PCWSTR(1 as *const u16), IMAGE_ICON, w, h, LR_SHARED) {
            Ok(i) => HICON(i.0),
            Err(_) => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        }
    }
}

unsafe fn tray_icon(h: HWND, what: NOTIFY_ICON_MESSAGE) -> bool {
    unsafe {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: h,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: icon(),
            ..Default::default()
        };
        let tip = format!("DepthPaper \u{2014} {}", State::now().text());
        let room = d.szTip.len() - 1;
        for (d, s) in d.szTip.iter_mut().take(room).zip(tip.encode_utf16()) {
            *d = s;
        }
        Shell_NotifyIconW(what, &d).as_bool()
    }
}

/// Window handle that may travel between threads.
#[derive(Clone, Copy, Debug)]
pub struct View(pub isize);

impl View {
    pub fn hwnd(self) -> HWND {
        HWND(self.0 as *mut _)
    }
    pub fn alive(self) -> bool {
        unsafe { IsWindow(Some(self.hwnd())).as_bool() }
    }
    /// Size of the drawing area.
    pub fn pixels(self) -> Result<(u32, u32)> {
        let mut r = RECT::default();
        unsafe { GetClientRect(self.hwnd(), &mut r)? };
        Ok((r.right as u32, r.bottom as u32))
    }
    pub fn target(self) -> Result<wgpu::SurfaceTargetUnsafe> {
        let id = std::num::NonZeroIsize::new(self.0).context("no window")?;
        Ok(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(raw_window_handle::WindowsDisplayHandle::new().into()),
            raw_window_handle: raw_window_handle::Win32WindowHandle::new(id).into(),
        })
    }
}

/// How the window was placed. Useful in logs when a Windows update changes the desktop again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Windows 11 24H2 and later: child of Progman, between icons and wallpaper.
    Raised,
    /// Earlier versions: child of the WorkerW window behind the icons.
    Classic,
    /// Ordinary window for testing.
    Window,
}

struct Desktop {
    parent: HWND,
    /// Window with the icons; ours stays below it.
    icons: Option<HWND>,
    /// Window that draws the normal wallpaper; ours goes right above it.
    paper: Option<HWND>,
    place: Place,
}

fn find_desktop() -> Result<Desktop> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).context("the Windows desktop is not running")?;
        // Asks Explorer to split the desktop into icon and wallpaper layers.
        let mut r = 0usize;
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, Some(&mut r));

        if let Ok(icons) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) {
            let ex = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32;
            if ex & WS_EX_NOREDIRECTIONBITMAP.0 != 0 {
                let paper = FindWindowExW(Some(progman), None, w!("WorkerW"), None).ok();
                return Ok(Desktop { parent: progman, icons: Some(icons), paper, place: Place::Raised });
            }
        }
        // The wallpaper layer is the WorkerW that follows the top-level window with the icons.
        let mut top = None;
        while let Ok(h) = FindWindowExW(None, top, None, None) {
            if FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_ok() {
                if let Ok(worker) = FindWindowExW(None, Some(h), w!("WorkerW"), None) {
                    return Ok(Desktop { parent: worker, icons: None, paper: None, place: Place::Classic });
                }
            }
            top = Some(h);
        }
        bail!("cannot find the layer behind the desktop icons");
    }
}

/// Whether Explorer has built the desktop and the taskbar. Right after signing in it has not.
pub fn is_there() -> bool {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None).is_ok() && find_desktop().is_ok() }
}

/// Sends everything this program prints into a file, from now until it ends.
pub fn messages_to(file: std::fs::File) -> Result<()> {
    use std::os::windows::io::IntoRawHandle;
    use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    let h = HANDLE(file.into_raw_handle());
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, h)?;
        SetStdHandle(STD_ERROR_HANDLE, h)?;
    }
    Ok(())
}

/// Moves our window right above the normal wallpaper. Other windows are never moved:
/// programs such as Bing Wallpaper keep their own widgets between wallpaper and icons.
unsafe fn put_behind_icons(h: HWND, m: &Monitor, d: &Desktop) -> Result<()> {
    unsafe {
        let mut at = [POINT { x: m.rect.left, y: m.rect.top }];
        MapWindowPoints(None, Some(d.parent), &mut at);
        let mut above = d.paper.and_then(|p| GetWindow(p, GW_HWNDPREV).ok());
        if above == Some(h) {
            above = GetWindow(h, GW_HWNDPREV).ok();
        }
        let after = match d.place {
            Place::Raised => above.or(d.icons).unwrap_or(HWND_BOTTOM),
            _ => HWND_BOTTOM,
        };
        SetWindowPos(h, Some(after), at[0].x, at[0].y, m.w(), m.h(), SWP_NOACTIVATE)?;
        Ok(())
    }
}

/// Shows the window without taking the keyboard focus. Called when the first frame is ready.
pub fn show(v: View) {
    unsafe {
        let _ = ShowWindow(v.hwnd(), SW_SHOWNOACTIVATE);
    }
}

/// Keeps our windows between wallpaper and icons; Explorer reorders layers on theme changes.
pub fn keep_in_place(views: &[View], monitors: &[Monitor]) {
    unsafe {
        let Ok(progman) = FindWindowW(w!("Progman"), None) else { return };
        let Ok(icons) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) else { return };
        let paper = FindWindowExW(Some(progman), None, w!("WorkerW"), None).ok();
        // Our windows must follow each other directly above the normal wallpaper.
        let (mut at, step) = match paper {
            Some(p) => (p, GW_HWNDPREV),
            None => (icons, GW_HWNDNEXT),
        };
        let mut good = vec![];
        while let Ok(h) = GetWindow(at, step) {
            if !views.iter().any(|v| v.hwnd() == h) {
                break;
            }
            good.push(h);
            at = h;
        }
        let d = Desktop { parent: progman, icons: Some(icons), paper, place: Place::Raised };
        for (v, m) in views.iter().zip(monitors) {
            if !good.contains(&v.hwnd()) {
                let _ = put_behind_icons(v.hwnd(), m, &d);
            }
        }
    }
}

/// Creates the picture window. Runs on the window thread.
fn create_view(m: &Monitor, wallpaper: bool) -> Result<(View, Place)> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        if !wallpaper {
            let (w, h) = (m.w() * 2 / 3, m.h() * 2 / 3);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                VIEW_CLASS,
                w!("DepthPaper"),
                WS_POPUP,
                m.rect.left + (m.w() - w) / 2,
                m.rect.top + (m.h() - h) / 2,
                w,
                h,
                None,
                None,
                Some(inst),
                None,
            )?;
            return Ok((View(hwnd.0 as isize), Place::Window));
        }
        let d = find_desktop()?;
        let ex = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let hwnd = CreateWindowExW(
            ex,
            VIEW_CLASS,
            w!("DepthPaper"),
            WS_CHILD,
            0,
            0,
            m.w(),
            m.h(),
            Some(d.parent),
            None,
            Some(inst),
            None,
        )
        .context("Explorer refused the wallpaper window")?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        put_behind_icons(hwnd, m, &d)?;
        Ok((View(hwnd.0 as isize), d.place))
    }
}

pub struct Host {
    /// One window per monitor, in the order given to `start`.
    pub views: Vec<View>,
    pub place: Place,
    pub commands: mpsc::Receiver<Command>,
}

/// Starts the window thread. It only pumps messages, so Explorer never waits for drawing.
pub fn start(monitors: Vec<Monitor>, wallpaper: bool) -> Result<Host> {
    let (tx, commands) = mpsc::channel();
    let _ = COMMANDS.set(Mutex::new(tx));
    let (ready, wait) = mpsc::channel();
    std::thread::Builder::new().name("window".into()).spawn(move || unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let tray_class = tray_class();
        follow_theme();
        for (name, f) in [(VIEW_CLASS, view_proc as unsafe extern "system" fn(_, _, _, _) -> _), (PCWSTR(tray_class.as_ptr()), tray_proc)] {
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(f),
                hInstance: inst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: name,
                ..Default::default()
            });
        }
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
        // A hidden top-level window: message-only windows do not receive TaskbarCreated.
        let tray = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            &tray_class,
            w!("DepthPaper"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        );
        if let Ok(t) = tray {
            TRAY_OWNER.store(t.0 as isize, Ordering::Relaxed);
            tray_icon(t, NIM_ADD);
            // Windows answers at once with the present state, then reports every change.
            if let Err(e) = RegisterPowerSettingNotification(HANDLE(t.0), &GUID_SESSION_DISPLAY_STATUS, DEVICE_NOTIFY_WINDOW_HANDLE) {
                eprintln!("Windows does not tell when the screens go off: {e}");
            }
        }
        let _ = ready.send(monitors.iter().map(|m| create_view(m, wallpaper)).collect::<Result<Vec<_>>>());
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if options::takes(&msg) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    })?;
    let views = wait.recv().context("the window thread stopped")??;
    let place = views.first().context("no monitor")?.1;
    Ok(Host { views: views.into_iter().map(|v| v.0).collect(), place, commands })
}

/// Lets the window thread look at the cards again.
pub fn refresh_cards() {
    let t = TRAY_OWNER.load(Ordering::Relaxed);
    if t != 0 {
        unsafe { _ = PostMessageW(Some(HWND(t as *mut _)), CARDS, WPARAM(0), LPARAM(0)) };
    }
}

/// A window without a frame that lies above our pictures and below the icons. `at` in pixels of
/// the whole desktop.
pub unsafe fn child_of_the_desktop(class: PCWSTR, at: &RECT, program: HINSTANCE) -> Result<HWND> {
    unsafe {
        let d = find_desktop()?;
        let mut corner = [POINT { x: at.left, y: at.top }];
        MapWindowPoints(None, Some(d.parent), &mut corner);
        let ex = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let (w, h) = (at.right - at.left, at.bottom - at.top);
        let window = CreateWindowExW(ex, class, w!("DepthPaper"), WS_CHILD, corner[0].x, corner[0].y, w, h, Some(d.parent), None, Some(program), None)
            .context("Explorer refused the window")?;
        SetLayeredWindowAttributes(window, COLORREF(0), 240, LWA_ALPHA)?;
        SetWindowPos(window, Some(d.icons.unwrap_or(HWND_TOP)), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE)?;
        Ok(window)
    }
}

/// Removes the tray icon. Windows closes the picture windows together with the process.
pub fn stop() {
    let t = TRAY_OWNER.load(Ordering::Relaxed);
    if t != 0 {
        unsafe {
            tray_icon(HWND(t as *mut _), NIM_DELETE);
        }
    }
}

/// Asks a running copy to exit. Returns whether there was one.
pub fn quit_running() -> bool {
    tell_running(QUIT)
}

/// Lets a running copy show where it is, because the user has opened the program once more.
pub fn greet_running() -> bool {
    tell_running(HELLO)
}

fn tell_running(message: u32) -> bool {
    unsafe {
        match FindWindowW(&tray_class(), None) {
            Ok(h) => PostMessageW(Some(h), message, WPARAM(0), LPARAM(0)).is_ok(),
            Err(_) => false,
        }
    }
}

pub fn is_running() -> bool {
    unsafe { FindWindowW(&tray_class(), None).is_ok() }
}

/// Why nobody can see the desktop, whatever is on it. Asked again and again instead of waiting
/// for a message, because the program may well start while the computer is locked.
pub fn unseen() -> Option<&'static str> {
    if SCREENS_OFF.load(Ordering::Relaxed) {
        Some("the screens are off")
    } else if session().is_some_and(|s| locked(&s)) {
        Some("the computer is locked")
    } else {
        None
    }
}

fn locked(s: &WTSINFOEX_LEVEL1_W) -> bool {
    // Disconnected: another user has the screens.
    s.SessionFlags == WTS_SESSIONSTATE_LOCK as i32 || s.SessionState == WTSDisconnected
}

fn session() -> Option<WTSINFOEX_LEVEL1_W> {
    unsafe {
        let (mut p, mut n) = (PWSTR::null(), 0);
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut p, &mut n).ok()?;
        let i = (n as usize >= size_of::<WTSINFOEXW>()).then(|| (p.0 as *const WTSINFOEXW).read_unaligned());
        WTSFreeMemory(p.0 as *mut _);
        i.filter(|i| i.Level == 1).map(|i| i.Data.WTSInfoExLevel1)
    }
}

/// True when some window covers the whole work area of the monitor, so that nobody
/// can see the wallpaper.
pub fn covered(m: &Monitor) -> bool {
    struct Search {
        area: RECT,
        found: bool,
    }
    unsafe extern "system" fn check(h: HWND, s: LPARAM) -> BOOL {
        unsafe {
            let s = &mut *(s.0 as *mut Search);
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return true.into();
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if ex & (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0) != 0 {
                return true.into();
            }
            let mut name = [0u16; 32];
            let n = GetClassNameW(h, &mut name) as usize;
            let name = String::from_utf16_lossy(&name[..n]);
            if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "DepthPaper.view") {
                return true.into();
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            if cloaked != 0 {
                return true.into();
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32)
                .is_err()
            {
                let _ = GetWindowRect(h, &mut r);
            }
            let a = s.area;
            let slack = 8;
            s.found = r.left <= a.left + slack
                && r.top <= a.top + slack
                && r.right >= a.right - slack
                && r.bottom >= a.bottom - slack;
            (!s.found).into()
        }
    }
    let mut s = Search { area: m.work, found: false };
    unsafe {
        let _ = EnumWindows(Some(check), LPARAM(&mut s as *mut _ as isize));
    }
    s.found
}

pub fn large_icon() -> HICON {
    unsafe {
        let program: Option<HINSTANCE> = GetModuleHandleW(None).ok().map(Into::into);
        let (w, h) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        LoadImageW(program, PCWSTR(1 as *const u16), IMAGE_ICON, w, h, LR_SHARED).map(|i| HICON(i.0)).unwrap_or_default()
    }
}

/// Shows a short notification from the tray icon.
pub fn notify(text: &str) {
    let t = TRAY_OWNER.load(Ordering::Relaxed);
    if t == 0 {
        return;
    }
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: HWND(t as *mut _),
        uID: 1,
        uFlags: NIF_INFO,
        // The program's own icon, large.
        dwInfoFlags: NIIF_USER | NIIF_LARGE_ICON,
        hBalloonIcon: large_icon(),
        ..Default::default()
    };
    let text = HSTRING::from(text);
    for (d, s) in d.szInfo.iter_mut().take(255).zip(text.iter()) {
        *d = *s;
    }
    for (d, s) in d.szInfoTitle.iter_mut().zip("DepthPaper".encode_utf16()) {
        *d = s;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_dark_screens_and_a_locked_computer() {
        let tell = |state: u8| {
            // As Windows sends it: the state is a number of four bytes.
            #[repr(C)]
            struct Message(windows::core::GUID, u32, [u8; 4]);
            let m = Message(GUID_SESSION_DISPLAY_STATUS, 4, [state, 0, 0, 0]);
            let (what, lp) = (WPARAM(PBT_POWERSETTINGCHANGE as usize), LPARAM(&m as *const _ as isize));
            unsafe { tray_proc(HWND::default(), WM_POWERBROADCAST, what, lp) };
            SCREENS_OFF.load(Ordering::Relaxed)
        };
        assert!(tell(0));
        assert_eq!(unseen(), Some("the screens are off"));
        assert!(!tell(2) && !tell(1));

        let s = |flags, state| locked(&WTSINFOEX_LEVEL1_W { SessionFlags: flags, SessionState: state, ..Default::default() });
        use windows::Win32::System::RemoteDesktop::WTSActive;
        // 0 = locked, 1 = in use, -1 = Windows does not know.
        assert!(s(0, WTSActive) && s(1, WTSDisconnected));
        assert!(!s(1, WTSActive) && !s(-1, WTSActive));
        let own = session().expect("Windows reports the state of this session");
        assert!(matches!(own.SessionFlags, 0 | 1), "{}", own.SessionFlags);
    }
}
