//! macOS side of the wallpaper: a window between the wallpaper and the desktop icons, and
//! checks for whether the desktop is visible at all. The menu bar icon is in menu.rs.
//!
//! macOS wants everything about windows and menus done on the main thread. The program itself
//! runs on another one (see `menu::under_main_loop`) and hands such work over with `run_on_main`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use dispatch2::run_on_main;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowOcclusionState, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayIsAsleep, CGDisplayIsBuiltin, CGDisplayScreenSize, CGError, CGEvent, CGGetActiveDisplayList,
    CGRectMakeWithDictionaryRepresentation, CGSessionCopyCurrentDictionary, CGWindowLevelForKey, CGWindowLevelKey,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{NSActivityOptions, NSArray, NSDictionary, NSNumber, NSProcessInfo, NSString, ns_string};
use objc2_quartz_core::CAMetalLayer;

use crate::again::RELAUNCHED;
use crate::{photo, place};

pub use crate::menu::{Command, State, notify, set_mouse_mode, set_state, start_with_windows};

/// Place on the desktop in points, y down, as in Windows.
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<CGRect> for RECT {
    fn from(r: CGRect) -> Self {
        let v = |v: f64| v.round() as i32;
        Self {
            left: v(r.origin.x),
            top: v(r.origin.y),
            right: v(r.origin.x + r.size.width),
            bottom: v(r.origin.y + r.size.height),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Monitor {
    pub rect: RECT,
    /// Without the menu bar and the Dock.
    pub work: RECT,
    pub primary: bool,
    /// Physical size of the visible area.
    pub mm: [f32; 2],
    /// Pixels per point.
    pub scale: f32,
    /// The display of the MacBook or iMac itself, which has the camera above it.
    pub builtin: bool,
    pub id: u32,
}

impl Monitor {
    pub fn w(&self) -> i32 {
        self.rect.right - self.rect.left
    }
    pub fn h(&self) -> i32 {
        self.rect.bottom - self.rect.top
    }
    pub fn pixels(&self) -> (usize, usize) {
        let px = |v: i32| (v as f32 * self.scale.max(1.0)).round() as usize;
        (px(self.w()), px(self.h()))
    }
}

/// Tells macOS how to treat this program. By default it slows programs without a visible window
/// of their own down ("App Nap"). The computer and its screens may still go to sleep.
pub fn economical(on: bool) {
    static AWAKE: OnceLock<()> = OnceLock::new();
    if !on {
        AWAKE.get_or_init(|| {
            let how = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical;
            let token = NSProcessInfo::processInfo()
                .beginActivityWithOptions_reason(how, ns_string!("The wallpaper follows the viewer's head"));
            // It lasts as long as the program.
            std::mem::forget(token);
        });
    }
}

/// The calling thread draws or follows the head: it belongs on the fast cores.
pub fn urgent() {
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

pub fn fast_cores() -> usize {
    let (mut n, mut size) = (0i32, size_of::<i32>());
    let r = unsafe {
        libc::sysctlbyname(c"hw.perflevel0.physicalcpu".as_ptr(), (&mut n as *mut i32).cast(), &mut size, std::ptr::null_mut(), 0)
    };
    if r == 0 && n > 0 { n as usize } else { 4 }
}

/// Windows needs this; macOS always tells the scale.
pub fn use_real_pixels() {}

pub fn display_id(s: &NSScreen) -> Option<u32> {
    let id = s.deviceDescription().objectForKey(ns_string!("NSScreenNumber"))?;
    Some(id.downcast_ref::<NSNumber>()?.unsignedIntValue())
}

/// The monitor at `rect` without the menu bar and the Dock.
fn free_part(s: &NSScreen, rect: &RECT) -> RECT {
    // Cocoa counts from the bottom, everything else here from the top.
    let (all, free) = (s.frame(), s.visibleFrame());
    let top = rect.top as f64 + (all.origin.y + all.size.height) - (free.origin.y + free.size.height);
    let left = rect.left as f64 + free.origin.x - all.origin.x;
    CGRect { origin: CGPoint { x: left, y: top }, size: free.size }.into()
}

/// All monitors, primary first, then left to right.
pub fn monitors() -> Vec<Monitor> {
    let mut v: Vec<Monitor> = run_on_main(|mtm| {
        let monitor = |s: &NSScreen| -> Option<Monitor> {
            let id = display_id(s)?;
            let rect = RECT::from(CGDisplayBounds(id));
            let mm = CGDisplayScreenSize(id);
            Some(Monitor {
                rect,
                work: free_part(s, &rect),
                primary: rect.left == 0 && rect.top == 0,
                mm: [mm.width as f32, mm.height as f32],
                scale: s.backingScaleFactor() as f32,
                builtin: CGDisplayIsBuiltin(id),
                id,
            })
        };
        NSScreen::screens(mtm).iter().filter_map(|s| monitor(&s)).collect()
    });
    v.sort_by_key(|m| (!m.primary, m.rect.left));
    for m in &mut v {
        m.mm = real_size(m.mm, m.w() as f32, m.h() as f32);
    }
    v
}

/// The size a display reports, corrected: some report none, and one turned by 90 degrees may
/// report itself as if it were not.
fn real_size(mm: [f32; 2], w: f32, h: f32) -> [f32; 2] {
    if mm[0] < 100.0 || mm[1] < 60.0 {
        return [w * 0.23, h * 0.23];
    }
    if (mm[0] > mm[1]) != (w > h) { [mm[1], mm[0]] } else { mm }
}

/// Whether these are no real monitors.
pub fn switched_off(monitors: &[RECT]) -> bool {
    monitors.is_empty()
}

/// Date and time for the log.
pub fn time() -> String {
    unsafe {
        let (now, mut t) = (libc::time(std::ptr::null_mut()), std::mem::zeroed::<libc::tm>());
        libc::localtime_r(&now, &mut t);
        format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec
        )
    }
}

/// Wallpaper file of one monitor. For moving wallpapers macOS names a still picture.
pub fn wallpaper(m: &Monitor) -> Option<PathBuf> {
    let id = m.id;
    let own = run_on_main(move |mtm| {
        let screens = NSScreen::screens(mtm);
        let screen = screens.iter().find(|s| display_id(s) == Some(id))?;
        let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&screen)?;
        Some(PathBuf::from(url.path()?.to_string()))
    });
    // One of the wallpapers macOS brings along may be a film or drawn by a program; then its
    // standard picture stands in. The user's own picture is never replaced by another one.
    let from_macos = own.as_ref().is_none_or(|p| p.starts_with("/System") || p.starts_with("/Library"));
    own.filter(|p| photo::readable(p)).or_else(|| {
        let standard = PathBuf::from("/System/Library/CoreServices/DefaultDesktop.heic");
        (from_macos && photo::readable(&standard)).then_some(standard)
    })
}

pub fn cursor() -> (i32, i32) {
    let p = CGEvent::location(CGEvent::new(None).as_deref());
    (p.x as i32, p.y as i32)
}

// ---------------------------------------------------------------- window

/// A window and its Metal layer. Both stay until the process ends, so the addresses may travel
/// between threads.
#[derive(Clone, Copy, Debug)]
pub struct View {
    window: usize,
    layer: usize,
    px: (u32, u32),
}

impl View {
    pub fn alive(self) -> bool {
        true
    }

    /// Size of the drawing area in pixels.
    pub fn pixels(self) -> Result<(u32, u32)> {
        Ok(self.px)
    }

    pub fn target(self) -> Result<wgpu::SurfaceTargetUnsafe> {
        Ok(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(self.layer as *mut c_void))
    }

    fn window(&self, _: MainThreadMarker) -> &NSWindow {
        // SAFETY: made by `create_view` and never released; used on the main thread only.
        unsafe { &*(self.window as *const NSWindow) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Between the wallpaper and the icons.
    Raised,
    /// Ordinary window for testing.
    Window,
}

pub struct Host {
    /// One window per monitor, in the order given to `start`.
    pub views: Vec<View>,
    pub place: Place,
    pub commands: mpsc::Receiver<Command>,
}

/// The windows on the desktop with the monitors they are on.
static VIEWS: Mutex<Vec<(RECT, View)>> = Mutex::new(Vec::new());

pub fn is_there() -> bool {
    !monitors().is_empty()
}

fn create_view(mtm: MainThreadMarker, m: &Monitor, wallpaper: bool) -> Result<View> {
    let screens = NSScreen::screens(mtm);
    let screen = screens.iter().find(|s| display_id(s) == Some(m.id)).context("the monitor has gone")?;
    let mut frame = screen.frame();
    if !wallpaper {
        let (w, h) = (frame.size.width, frame.size.height);
        frame.origin.x += w / 6.0;
        frame.origin.y += h / 6.0;
        frame.size = CGSize { width: (w * 2.0 / 3.0).round(), height: (h * 2.0 / 3.0).round() };
    }
    let style = if wallpaper { NSWindowStyleMask::Borderless } else { NSWindowStyleMask::Titled };
    let window = unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        w.setReleasedWhenClosed(false);
        w
    };
    window.setTitle(ns_string!("DepthPaper"));
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    if wallpaper {
        // Right above the normal wallpaper and below the icons, on every Space, unmoved by
        // Mission Control and untouched by clicks and "Hide Others".
        // The icons are twenty levels higher.
        window.setLevel(CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize + 1);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setIgnoresMouseEvents(true);
        window.setHasShadow(false);
        window.setCanHide(false);
    }

    let area = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: frame.size };
    let view = NSView::initWithFrame(NSView::alloc(mtm), area);
    view.setWantsLayer(true);
    let scale = screen.backingScaleFactor();
    let layer = CAMetalLayer::new();
    layer.setFrame(area);
    layer.setContentsScale(scale);
    layer.setOpaque(true);
    // Inside the view's own layer: from there wgpu finds the window and does not wait for a
    // frame while it is covered.
    view.layer().context("no layer to draw into")?.addSublayer(&layer);
    window.setContentView(Some(&view));

    let px = |v: f64| (v * scale).round() as u32;
    Ok(View {
        window: Retained::into_raw(window) as usize,
        layer: Retained::into_raw(layer) as usize,
        px: (px(frame.size.width), px(frame.size.height)),
    })
}

/// Creates the windows. They appear with `show`, when the first frame is ready.
pub fn start(monitors: Vec<Monitor>, wallpaper: bool) -> Result<Host> {
    hold()?;
    let commands = crate::menu::listen();
    let views = {
        let monitors = monitors.clone();
        run_on_main(move |mtm| monitors.iter().map(|m| create_view(mtm, m, wallpaper)).collect::<Result<Vec<_>>>())?
    };
    ensure!(!views.is_empty(), "no monitor");
    if wallpaper {
        *VIEWS.lock().unwrap() = monitors.iter().map(|m| m.rect).zip(views.iter().copied()).collect();
    }
    Ok(Host { views, place: if wallpaper { Place::Raised } else { Place::Window }, commands })
}

/// Shows the window without taking the keyboard focus. Called when the first frame is ready.
pub fn show(v: View) {
    run_on_main(move |mtm| v.window(mtm).orderFrontRegardless());
}

/// Explorer reorders its layers; macOS keeps a window where it belongs.
pub fn keep_in_place(_: &[View], _: &[Monitor]) {}

/// Takes the windows away, so that the normal wallpaper is back at once.
pub fn stop() {
    let views = std::mem::take(&mut *VIEWS.lock().unwrap());
    run_on_main(move |mtm| views.iter().for_each(|v| v.1.window(mtm).orderOut(None)));
}

// ---------------------------------------------------------------- one copy only

/// Locked by the running copy; holds its process number.
fn lock_file() -> PathBuf {
    place::cache().join("running")
}

static HELD: OnceLock<std::fs::File> = OnceLock::new();

fn hold() -> Result<()> {
    if HELD.get().is_none() {
        let path = lock_file();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let f = std::fs::File::options().create(true).write(true).truncate(false).open(&path)?;
        f.try_lock().context("DepthPaper is already running")?;
        f.set_len(0)?;
        std::io::Write::write_all(&mut &f, std::process::id().to_string().as_bytes())?;
        let _ = HELD.set(f);
    }
    Ok(())
}

pub fn is_running() -> bool {
    let Ok(f) = std::fs::File::open(lock_file()) else { return false };
    HELD.get().is_none() && matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

/// Asks a running copy to exit. Returns whether there was one.
pub fn quit_running() -> bool {
    let id = std::fs::read_to_string(lock_file()).ok().and_then(|s| s.trim().parse::<i32>().ok());
    match id {
        Some(id) if id > 1 && is_running() => unsafe { libc::kill(id, libc::SIGTERM) == 0 },
        _ => false,
    }
}

/// Opening the program once more goes to the running copy without a second one; see
/// `applicationShouldHandleReopen` in menu.rs. This is only about copies in other folders.
pub fn greet_running() -> bool {
    is_running()
}

/// Set for a copy that replaces a failed one: how many have failed in a row.
pub const FAILURES: &str = "DEPTHPAPER_FAILURES";

/// Starts a new copy of the program, which waits until this one has gone.
pub fn start_copy(why: &str, failures: u32) -> Result<()> {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    // A new version that waits for a quiet moment takes this one: Sparkle ends this copy and
    // opens the new version.
    if crate::updater::install_now() {
        std::thread::sleep(Duration::from_secs(15));
        return Ok(());
    }
    let started = open_copy(why, failures);
    if started.is_err() {
        DONE.store(false, Ordering::Relaxed);
    }
    started
}

fn open_copy(why: &str, failures: u32) -> Result<()> {
    let args = std::env::args_os().skip(1);
    let (why, failures) = (format!("{RELAUNCHED}={why}"), format!("{FAILURES}={failures}"));
    match place::bundle() {
        Some(app) => {
            let mut open = std::process::Command::new("/usr/bin/open");
            open.args(["-n", "--env", &why, "--env", &failures]).arg(app).arg("--args").args(args);
            ensure!(open.status()?.success(), "macOS did not start DepthPaper again");
        }
        None => {
            let set = |v: &str| v.split_once('=').map(|(a, b)| (a.to_owned(), b.to_owned()));
            std::process::Command::new(std::env::current_exe()?).args(args).envs(set(&why)).envs(set(&failures)).spawn()?;
        }
    }
    Ok(())
}

static TAKES_LONGER: AtomicBool = AtomicBool::new(false);

/// Calls off `end_within`: everything has ended, and only the pause before the next start is left.
pub fn no_hurry() {
    TAKES_LONGER.store(true, Ordering::Relaxed);
}

/// Ends the process after a while, whatever its threads are waiting for: a thread that draws on
/// a monitor that has gone may wait forever.
pub fn end_within(limit: Duration, restart: bool) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        if TAKES_LONGER.load(Ordering::Relaxed) {
            return;
        }
        eprintln!("{} not finished in time, ending anyway", time());
        if restart && let Err(e) = start_copy("the desktop changed", 0) {
            eprintln!("{e:#}");
        }
        crate::menu::leave(0);
    });
}

/// Sends everything this program prints into a file, from now until it ends.
pub fn messages_to(file: std::fs::File) -> Result<()> {
    use std::os::fd::AsRawFd;
    for to in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        ensure!(unsafe { libc::dup2(file.as_raw_fd(), to) } == to, std::io::Error::last_os_error());
    }
    Ok(())
}

// ---------------------------------------------------------------- does anybody see it?

/// Why nobody can see the desktop, whatever is on it.
pub fn unseen() -> Option<&'static str> {
    if screens_off() {
        return Some("the screens are off");
    }
    let session = CGSessionCopyCurrentDictionary()?;
    // SAFETY: the two dictionary types are the same to macOS.
    let session: &NSDictionary<NSString> = unsafe { &*(&*session as *const _ as *const _) };
    let flag = |k: &NSString| session.objectForKey(k).and_then(|v| Some(v.downcast_ref::<NSNumber>()?.boolValue()));
    if flag(ns_string!("CGSSessionScreenIsLocked")) == Some(true) {
        Some("the computer is locked")
    } else if flag(ns_string!("kCGSSessionOnConsoleKey")) == Some(false) {
        Some("another user has the screens")
    } else {
        None
    }
}

fn screens_off() -> bool {
    let (mut ids, mut n) = ([0u32; 16], 0u32);
    let r = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) };
    r == CGError::Success && n > 0 && ids[..n as usize].iter().all(|id| CGDisplayIsAsleep(*id))
}

/// True when nobody can see the wallpaper on this monitor because of other windows.
pub fn covered(m: &Monitor) -> bool {
    let view = VIEWS.lock().unwrap().iter().find(|v| v.0 == m.rect).map(|v| v.1);
    let (id, rect) = (m.id, m.rect);
    let (out_of_sight, work) = run_on_main(move |mtm| {
        // macOS knows best, for example when a program has the whole screen.
        let out_of_sight = view.is_some_and(|v| {
            let w = v.window(mtm);
            w.isVisible() && !w.occlusionState().contains(NSWindowOcclusionState::Visible)
        });
        // The Dock may have come, gone or moved since the start.
        let screen = NSScreen::screens(mtm).iter().find(|s| display_id(s) == Some(id));
        (out_of_sight, screen.map(|s| free_part(&s, &rect)))
    });
    // The menu bar and the Dock let the wallpaper shine through, so for macOS it stays visible
    // behind a window that fills everything between them.
    out_of_sight || filled(&work.unwrap_or(m.work))
}

fn filled(area: &RECT) -> bool {
    let which = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(all) = CGWindowListCopyWindowInfo(which, 0) else { return false };
    // SAFETY: an array of dictionaries with text keys, as documented.
    let all: &NSArray<NSDictionary<NSString>> = unsafe { &*(&*all as *const _ as *const _) };
    let own = std::process::id() as i64;
    objc2::rc::autoreleasepool(|_| {
        all.iter().any(|w| {
            let value = |k: &'static objc2_core_foundation::CFString| {
                let k: &NSString = k.as_ref();
                w.objectForKey(k)
            };
            let number = |k| value(k).and_then(|v| Some(v.downcast_ref::<NSNumber>()?.doubleValue()));
            let normal = unsafe {
                number(kCGWindowLayer) == Some(0.0)
                    && number(kCGWindowAlpha).is_none_or(|a| a > 0.95)
                    && number(kCGWindowOwnerPID) != Some(own as f64)
            };
            if !normal {
                return false;
            }
            let Some(bounds) = value(unsafe { kCGWindowBounds }) else { return false };
            let mut r = CGRect::default();
            let good = unsafe { CGRectMakeWithDictionaryRepresentation(Some(&*(&*bounds as *const _ as *const _)), &mut r) };
            good && covers(&r.into(), area)
        })
    })
}

fn covers(w: &RECT, area: &RECT) -> bool {
    let slack = 8;
    w.left <= area.left + slack && w.top <= area.top + slack && w.right >= area.right - slack && w.bottom >= area.bottom - slack
}

/// Whether the system, not the user, ended the program: macOS does not tell.
pub fn closed_by_windows() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_window_over_everything_covers() {
        let area = RECT { left: 0, top: 25, right: 1512, bottom: 910 };
        let w = |left, top, right, bottom| covers(&RECT { left, top, right, bottom }, &area);
        assert!(w(0, 25, 1512, 910) && w(0, 0, 1512, 982) && w(4, 30, 1508, 906));
        assert!(!w(0, 25, 756, 910) && !w(40, 60, 1512, 910));
    }

    #[test]
    fn a_display_without_a_size_gets_a_likely_one() {
        assert_eq!(real_size([302.0, 196.0], 1512.0, 982.0), [302.0, 196.0]);
        assert_eq!(real_size([597.0, 336.0], 1440.0, 2560.0), [336.0, 597.0]);
        let v = real_size([0.0, 0.0], 1920.0, 1080.0);
        assert!((v[0] - 441.6).abs() < 0.1 && (v[1] - 248.4).abs() < 0.1);
    }

    #[test]
    fn the_time_looks_like_one() {
        let t = time();
        assert!(t.len() == 19 && t.starts_with("20"), "{t}");
    }
}
