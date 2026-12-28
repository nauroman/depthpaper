//! The menu bar icon with its menu and messages, and the main thread it lives on.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use dispatch2::{DispatchQueue, DispatchTime, MainThreadBound, run_on_main};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSCellImagePosition, NSControlStateValueOff,
    NSControlStateValueOn, NSImage, NSMenu, NSMenuDelegate, NSMenuItem, NSModalResponseOK, NSOpenPanel, NSPopover, NSPopoverBehavior,
    NSScreen, NSStatusBar, NSStatusItem, NSTextField, NSVariableStatusItemLength, NSView, NSViewController, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSRectEdge, NSSize, NSString, NSURL, ns_string};
use objc2_uniform_type_identifiers::UTTypeImage;

use crate::words::say;
use crate::{autostart, desktop, fetch, options, place, progress, updater};

const WEBSITE: &str = "https://nauroman.github.io/depthpaper/";
const PRIVACY: &str = "https://nauroman.github.io/depthpaper/privacy.html";
const WALLPAPERS: &str = "x-apple.systempreferences:com.apple.Wallpaper-Settings.extension";
const CAMERA_ACCESS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Recenter,
    /// From the settings window.
    Taste(options::Taste),
    /// Follow the head with the camera, or the mouse.
    UseCamera(bool),
    /// Only Windows needs this, when Explorer has restarted.
    #[allow(dead_code)]
    Reattach,
    Quit,
}

static COMMANDS: Mutex<Option<mpsc::Sender<Command>>> = Mutex::new(None);
static MOUSE_MODE: AtomicBool = AtomicBool::new(false);
static STATE: AtomicU8 = AtomicU8::new(State::Preparing as u8);
/// How far the photo is that is being prepared, in percent; `NO_WORK`: none is.
static PERCENT: AtomicU8 = AtomicU8::new(NO_WORK);
const NO_WORK: u8 = u8::MAX;

/// From now on the menu sends its commands here.
pub fn listen() -> mpsc::Receiver<Command> {
    let (tx, rx) = mpsc::channel();
    *COMMANDS.lock().unwrap() = Some(tx);
    rx
}

pub fn send(c: Command) -> bool {
    COMMANDS.lock().unwrap().as_ref().is_some_and(|tx| tx.send(c).is_ok())
}

pub fn set_mouse_mode(on: bool) {
    MOUSE_MODE.store(on, Ordering::Relaxed);
}

/// What the program is doing, for the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Preparing,
    Camera,
    Mouse,
    /// Should use the camera, but there is none.
    NoCamera,
    /// macOS does not let the program use the camera.
    CameraBlocked,
    /// Nobody sees the desktop.
    Resting,
    /// Other programs keep the Mac busy.
    SteppedBack,
    /// No picture can be found.
    NoPicture,
}

impl State {
    const ALL: [State; 8] = [
        State::Preparing,
        State::Camera,
        State::Mouse,
        State::NoCamera,
        State::CameraBlocked,
        State::Resting,
        State::SteppedBack,
        State::NoPicture,
    ];

    fn now() -> Self {
        Self::ALL[STATE.load(Ordering::Relaxed) as usize]
    }

    fn text(self) -> String {
        if let (State::Preparing, Some(p)) = (self, fetch::percent()) {
            return format!("{} {p} %", say("downloading the neural networks,", "загружаю нейросети,"));
        }
        let preparing = say("preparing your picture", "готовлю картинку");
        let percent = PERCENT.load(Ordering::Relaxed);
        if percent != NO_WORK {
            return format!("{preparing}, {percent} %");
        }
        match self {
            State::Preparing => preparing,
            State::Camera => say("following your head", "следую за головой"),
            State::Mouse => say("following the mouse", "следую за мышью"),
            State::NoCamera => say("no camera, following the mouse", "нет камеры, следую за мышью"),
            State::CameraBlocked => say("camera not allowed, following the mouse", "камера запрещена, следую за мышью"),
            State::Resting => say("resting, the desktop is covered", "отдыхаю, рабочий стол закрыт"),
            State::SteppedBack => say("paused, the Mac is busy", "пауза, компьютер занят"),
            State::NoPicture => say("choose a photo as wallpaper", "выберите фотографию для обоев"),
        }
        .into()
    }
}

/// Tells the menu bar icon what is going on. While a photo is being prepared, the percentage
/// stands next to the icon, where it can be seen also when windows cover the desktop.
pub fn set_state(state: State) {
    let percent = progress::now().map_or(NO_WORK, |p| p.percent);
    let news = PERCENT.swap(percent, Ordering::Relaxed) != percent;
    if STATE.swap(state as u8, Ordering::Relaxed) != state as u8 || news {
        DispatchQueue::main().exec_async(|| {
            let mtm = MainThreadMarker::new().expect("the main thread");
            if let Some(button) = UI.get().and_then(|ui| ui.get(mtm).item.button(mtm)) {
                button.setToolTip(Some(&NSString::from_str(&format!("DepthPaper \u{2014} {}", State::now().text()))));
                if button.image().is_some() {
                    let percent = Some(PERCENT.load(Ordering::Relaxed)).filter(|p| *p != NO_WORK);
                    button.setTitle(&NSString::from_str(&percent.map_or(String::new(), |p| format!("{p} %"))));
                }
            }
        });
    }
}

// ---------------------------------------------------------------- main thread

struct Ui {
    item: Retained<NSStatusItem>,
    message: RefCell<Option<Retained<NSPopover>>>,
}

static UI: OnceLock<MainThreadBound<Ui>> = OnceLock::new();

type Work = Box<dyn FnOnce() -> Result<()> + Send>;

struct Ivars {
    work: Cell<Option<Work>>,
    /// Start again after a failure.
    look_after: bool,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DepthPaperDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            self.begin();
        }

        /// The user opened the program although it is running.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopened(&self, _: &NSApplication, _: bool) -> bool {
            notify(say(
                "DepthPaper is already running. Click this icon for its menu.",
                "DepthPaper уже работает. Меню открывается щелчком по этому значку.",
            ));
            false
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn ending(&self, _: &NSNotification) {
            // Sparkle hears of the end as well. After that macOS calls `exit`, and the function
            // added last runs first.
            extern "C" fn now() {
                leave(0);
            }
            unsafe { libc::atexit(now) };
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn opening(&self, menu: &NSMenu) {
            self.fill(menu);
        }
    }

    impl Delegate {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            chosen(self.mtm(), item.tag());
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker, work: Work, look_after: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { work: Cell::new(Some(work)), look_after });
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }

    fn begin(&self) {
        let Some(work) = self.ivars().work.take() else { return };
        let mtm = self.mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            match icon() {
                Some(i) => {
                    button.setImage(Some(&i));
                    button.setImagePosition(NSCellImagePosition::ImageLeft);
                }
                None => button.setTitle(ns_string!("DP")),
            }
            button.setAccessibilityLabel(Some(ns_string!("DepthPaper")));
        }
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        item.setMenu(Some(&menu));
        let _ = UI.set(MainThreadBound::new(Ui { item, message: RefCell::new(None) }, mtm));
        updater::start(mtm);

        let look_after = self.ivars().look_after;
        let started = Instant::now();
        let thread = std::thread::Builder::new().name("wallpaper".into()).spawn(move || {
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            let good = match ended {
                Ok(Ok(())) => true,
                Ok(Err(e)) => {
                    eprintln!("{} failed: {e:#}", desktop::time());
                    false
                }
                Err(_) => false,
            };
            if !good && look_after {
                try_again(started.elapsed());
            }
            finish(if good { 0 } else { 1 });
        });
        if let Err(e) = thread {
            eprintln!("{e}");
            leave(1);
        }
    }

    fn fill(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();
        let add = |id: isize, text: &str, enabled: bool, ticked: bool| {
            let key = match id {
                13 => ns_string!("q"),
                14 => ns_string!(","),
                _ => ns_string!(""),
            };
            // SAFETY: the action takes the menu item, as `choose` expects.
            let i = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(text),
                    Some(sel!(choose:)),
                    key,
                )
            };
            i.setTag(id);
            i.setEnabled(enabled);
            i.setState(if ticked { NSControlStateValueOn } else { NSControlStateValueOff });
            // SAFETY: the delegate lives as long as the program.
            unsafe { i.setTarget(Some(self)) };
            menu.addItem(&i);
        };
        let line = || menu.addItem(&NSMenuItem::separatorItem(mtm));
        let (state, mouse) = (State::now(), MOUSE_MODE.load(Ordering::Relaxed));

        add(0, &format!("DepthPaper  \u{b7}  {}", state.text()), false, false);
        line();
        add(1, say("Follow My Head (Camera)", "Следить за головой (камера)"), true, !mouse);
        add(2, say("Follow the Mouse", "Следовать за мышью"), true, mouse);
        if state == State::CameraBlocked {
            add(3, say("Allow the Camera\u{2026}", "Разрешить камеру\u{2026}"), true, false);
        }
        add(4, say("I'm Sitting in the Centre Now", "Сейчас я сижу по центру"), !mouse && state == State::Camera, false);
        line();
        add(6, say("Pause While the Mac Is Busy", "Пауза, когда компьютер загружен"), true, options::pauses());
        add(14, say("Settings\u{2026}", "Настройки\u{2026}"), true, false);
        add(7, say("Choose a Picture\u{2026}", "Выбрать фотографию\u{2026}"), true, false);
        add(8, say("Wallpaper Settings\u{2026}", "Настройки обоев\u{2026}"), true, false);
        line();
        if place::bundle().is_some() {
            add(9, say("Open at Login", "Открывать при входе"), true, autostart::is_on());
        }
        if updater::available(mtm) {
            add(10, say("Check for Updates\u{2026}", "Проверить обновления\u{2026}"), true, false);
        }
        add(11, say("Privacy Policy\u{2026}", "Конфиденциальность\u{2026}"), true, false);
        let about = say("About DepthPaper", "О программе DepthPaper");
        add(12, &format!("{about} {}\u{2026}", env!("CARGO_PKG_VERSION")), true, false);
        line();
        add(13, say("Quit DepthPaper", "Выйти из DepthPaper"), true, false);
    }
}

fn chosen(mtm: MainThreadMarker, id: isize) {
    match id {
        1 => _ = send(Command::UseCamera(true)),
        2 => _ = send(Command::UseCamera(false)),
        3 => open_page(CAMERA_ACCESS),
        4 => _ = send(Command::Recenter),
        6 => options::set_pauses(!options::pauses()),
        7 => choose_picture(mtm),
        8 => open_page(WALLPAPERS),
        9 => start_with_windows(!autostart::is_on()),
        10 => updater::check(mtm),
        11 => open_page(PRIVACY),
        12 => open_page(WEBSITE),
        13 => {
            // Before the wallpaper runs there is nobody to answer; and it may take too long.
            if send(Command::Quit) {
                desktop::end_within(Duration::from_secs(4), false);
            } else {
                NSApplication::sharedApplication(mtm).terminate(None);
            }
        }
        14 => options::open(mtm),
        _ => {}
    }
}

/// The drawing for the menu bar; macOS colours it.
fn icon() -> Option<Retained<NSImage>> {
    let file = match place::bundle() {
        Some(b) => b.join("Contents/Resources/DepthPaperMenuTemplate.svg"),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/DepthPaperMenuTemplate.svg"),
    };
    let i = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(file.to_str()?))?;
    i.setSize(NSSize { width: 18.0, height: 18.0 });
    i.setTemplate(true);
    Some(i)
}

fn open_page(address: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// Makes a photo the wallpaper of all monitors. The program then notices the new wallpaper as
/// it does any other, and the photo stays when the program ends.
fn choose_picture(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).activate();
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypeImage }]));
    panel.setMessage(Some(&NSString::from_str(say(
        "Choose a picture for the desktop. Photos with something near and something far look best.",
        "Выберите фотографию для рабочего стола. Лучше всего смотрятся снимки, где есть и близкое, и далёкое.",
    ))));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(url) = panel.URLs().firstObject() else { return };
    for screen in NSScreen::screens(mtm).iter() {
        // SAFETY: no options, so there is nothing of a wrong type in them.
        let set = unsafe {
            NSWorkspace::sharedWorkspace().setDesktopImageURL_forScreen_options_error(&url, &screen, &NSDictionary::new())
        };
        if let Err(e) = set {
            eprintln!("the wallpaper was not changed: {}", e.localizedDescription());
        }
    }
}

/// Changes the start at login and tells the user when it did not work.
pub fn start_with_windows(on: bool) {
    match autostart::set(on) {
        Ok(true) => {}
        // Only the user can allow it, in System Settings.
        Ok(false) => autostart::open_settings(),
        Err(e) => {
            eprintln!("open at login: {e:#}");
            notify(say(
                "macOS did not let DepthPaper change whether it opens at login.",
                "macOS не разрешила изменить запуск при входе.",
            ));
        }
    }
}

/// Shows a short message under the menu bar icon.
pub fn notify(text: &str) {
    let text = text.to_owned();
    DispatchQueue::main().exec_async(move || message(text, 20));
}

/// Whether the icon is up in the menu bar. Right after the start macOS has not put it there yet,
/// and a message would come out of a corner of the screen.
fn in_menu_bar(button: &NSView) -> bool {
    let Some(window) = button.window() else { return false };
    let Some(screen) = window.screen() else { return false };
    let (icon, all) = (window.frame(), screen.frame());
    icon.origin.y > all.origin.y + all.size.height / 2.0
}

/// `patience`: how often to wait another quarter of a second for the icon.
fn message(text: String, patience: u32) {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let Some(ui) = UI.get().map(|ui| ui.get(mtm)) else { return };
    let Some(button) = ui.item.button(mtm) else { return };
    if patience > 0 && !in_menu_bar(&button) {
        if let Ok(when) = DispatchTime::try_from(Duration::from_millis(250)) {
            let _ = DispatchQueue::main().after(when, move || message(text, patience - 1));
        }
        return;
    }
    if let Some(old) = ui.message.take() {
        old.close();
    }
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(&text), mtm);
    label.setPreferredMaxLayoutWidth(280.0);
    label.setSelectable(false);
    // The height belongs to the width that the label really gets: in a slightly narrower one the
    // text may need another line, which would be cut off.
    let needed = |width: f64| label.sizeThatFits(CGSize { width, height: 10_000.0 });
    let w = needed(280.0).width.ceil().min(280.0);
    let (h, edge) = (needed(w).height.ceil(), 14.0);
    label.setFrame(CGRect { origin: CGPoint { x: edge, y: edge }, size: CGSize { width: w, height: h } });
    let size = CGSize { width: w + 2.0 * edge, height: h + 2.0 * edge };
    let page = NSView::initWithFrame(NSView::alloc(mtm), CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size });
    page.addSubview(&label);
    let content = NSViewController::new(mtm);
    content.setView(&page);
    let popover = NSPopover::new(mtm);
    popover.setContentViewController(Some(&content));
    popover.setContentSize(size);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.showRelativeToRect_ofView_preferredEdge(button.bounds(), &button, NSRectEdge::MinY);
    let shown = MainThreadBound::new(popover.clone(), mtm);
    *ui.message.borrow_mut() = Some(popover);
    if let Ok(when) = DispatchTime::try_from(Duration::from_secs(12)) {
        let _ = DispatchQueue::main().after(when, move || {
            shown.get(MainThreadMarker::new().expect("the main thread")).close();
        });
    }
}

/// Gives the main thread to macOS, which needs it for windows and menus, and does the work on
/// another one. Ends the process when the work is done.
pub fn under_main_loop(work: impl FnOnce() -> Result<()> + Send + 'static, look_after: bool) -> ! {
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // No icon in the Dock and no menu of its own at the top.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if let Some(app) = place::bundle() {
        leave_with(app);
    }
    let delegate = Delegate::new(mtm, Box::new(work), look_after);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
    leave(0)
}

/// Moving the program to the Trash is how one removes it: then the running copy ends too. An
/// update replaces the program only after it has ended.
fn leave_with(app: std::path::PathBuf) {
    std::thread::spawn(move || {
        let mut gone = 0;
        while gone < 2 {
            std::thread::sleep(Duration::from_secs(3));
            gone = if app.exists() { 0 } else { gone + 1 };
        }
        eprintln!("{} {} has gone", desktop::time(), app.display());
        leave(0);
    });
}

/// Ends the program the way macOS expects it.
fn finish(code: i32) {
    if code == 0 {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            leave(0);
        });
        run_on_main(|mtm| NSApplication::sharedApplication(mtm).terminate(None));
    }
    leave(code)
}

/// Ends the process at once. The usual way would first take ONNX Runtime and Metal apart while
/// other threads still use them. macOS switches the camera off and removes the windows itself.
pub fn leave(code: i32) -> ! {
    unsafe { libc::_exit(code) }
}

/// Failures in a row after which it gives up.
const TRIES: u32 = 8;

/// Pause before the next start and the number of failures in a row; `None`: stay away.
fn next(ran: Duration, failures: u32) -> Option<(Duration, u32)> {
    let n = if ran > Duration::from_secs(600) { 0 } else { failures };
    (n < TRIES).then(|| (Duration::from_secs(5 << n), n + 1))
}

/// Starts the program again after a failure, as DepthPaper.exe does on Windows.
fn try_again(ran: Duration) {
    desktop::no_hurry();
    let failures = std::env::var(desktop::FAILURES).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let Some((pause, n)) = next(ran, failures) else { return };
    std::thread::sleep(pause);
    if let Err(e) = desktop::start_copy(&format!("it failed, attempt {n}"), n) {
        eprintln!("{} {e:#}", desktop::time());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_up_after_many_failures_in_a_row() {
        let s = Duration::from_secs;
        assert_eq!(next(s(5), 0), Some((s(5), 1)));
        assert_eq!(next(s(5), 3), Some((s(40), 4)));
        assert_eq!(next(s(5), TRIES), None);
        assert_eq!(next(s(3600), TRIES), Some((s(5), 1)));
    }
}
