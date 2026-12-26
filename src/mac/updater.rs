//! Updates of the DepthPaper downloaded from GitHub, by Sparkle, as in ArrowKeys, Ambitype and
//! HotkeyAI. Once a day it reads the list of versions published with the newest release
//! (SUFeedURL in Info.plist), which must carry the update key's signature. A newer version is
//! downloaded in the background, checked against the update key and for an intact Developer ID
//! signature, and installed once nobody has used the Mac for a while, or at quit. Nothing about
//! the user is sent: only the request for that list and the download.
//!
//! Only a release build has a feed (packaging/mac/build.sh adds it to Developer ID builds); all
//! others never update themselves. Sparkle is loaded when the program runs, so building needs
//! nothing of it.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

use block2::{Block, RcBlock};
use dispatch2::{MainThreadBound, run_on_main};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
use objc2_foundation::{NSBundle, NSObject, NSString, NSTimer, ns_string};

/// Nobody typed or moved the mouse for this long: then nobody watches the wallpaper restart.
const IDLE: f64 = 5.0 * 60.0;

struct Ivars {
    install: RefCell<Option<RcBlock<dyn Fn()>>>,
    waiting: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop. The method below is
    // one of Sparkle's SPUUpdaterDelegate, with its types.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DepthPaperUpdates"]
    #[ivars = Ivars]
    struct Updates;

    unsafe impl NSObjectProtocol for Updates {}

    impl Updates {
        /// A downloaded update would wait for DepthPaper to quit, which it rarely does: install
        /// it as soon as the user is away instead. Sparkle then starts the new version.
        #[unsafe(method(updater:willInstallUpdateOnQuit:immediateInstallationBlock:))]
        fn downloaded(&self, _updater: &AnyObject, _item: &AnyObject, install: &Block<dyn Fn()>) -> Bool {
            *self.ivars().install.borrow_mut() = Some(install.copy());
            if !self.ivars().waiting.replace(true) {
                // SAFETY: the timer runs on the main thread, where this object lives for good.
                let this: &'static Self = unsafe { &*(self as *const Self) };
                let look = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
                    let idle = CGEventSource::seconds_since_last_event_type(
                        CGEventSourceStateID::CombinedSessionState,
                        // Any kind of input.
                        CGEventType(u32::MAX),
                    );
                    if idle >= IDLE && let Some(install) = this.ivars().install.take() {
                        unsafe { timer.as_ref() }.invalidate();
                        this.ivars().waiting.set(false);
                        install.call(());
                    }
                });
                unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(60.0, true, &look) };
            }
            Bool::YES
        }
    }
);

struct Sparkle {
    controller: Retained<AnyObject>,
    /// Sparkle does not keep it alive.
    updates: Retained<Updates>,
}

static SPARKLE: OnceLock<MainThreadBound<Sparkle>> = OnceLock::new();

/// Looks for updates from now on, if this build has them.
pub fn start(mtm: MainThreadMarker) {
    if SPARKLE.get().is_none() && let Some(s) = open(mtm) {
        let _ = SPARKLE.set(MainThreadBound::new(s, mtm));
    }
}

fn open(mtm: MainThreadMarker) -> Option<Sparkle> {
    let own = NSBundle::mainBundle();
    own.objectForInfoDictionaryKey(ns_string!("SUFeedURL"))?;
    let framework = format!("{}/Sparkle.framework", own.privateFrameworksPath()?);
    let loaded = NSBundle::bundleWithPath(&NSString::from_str(&framework)).is_some_and(|b| unsafe { b.load() });
    let Some(class) = AnyClass::get(c"SPUStandardUpdaterController").filter(|_| loaded) else {
        eprintln!("updates: Sparkle does not load");
        return None;
    };
    let updates = Updates::alloc(mtm).set_ivars(Ivars { install: RefCell::new(None), waiting: Cell::new(false) });
    // SAFETY: NSObject's init, and Sparkle's documented initializer with its types.
    unsafe {
        let updates: Retained<Updates> = msg_send![super(updates), init];
        let room: objc2::rc::Allocated<AnyObject> = msg_send![class, alloc];
        let controller: Option<Retained<AnyObject>> = msg_send![
            room,
            initWithStartingUpdater: true,
            updaterDelegate: &*updates,
            userDriverDelegate: Option::<&AnyObject>::None
        ];
        Some(Sparkle { controller: controller?, updates })
    }
}

/// Installs an update that is ready and only waits for the user to be away. Returns whether there
/// is one. Without this, a copy that starts itself again would leave the update behind.
pub fn install_now() -> bool {
    run_on_main(|mtm| {
        let Some(s) = SPARKLE.get().map(|s| s.get(mtm)) else { return false };
        let install = s.updates.ivars().install.take();
        if let Some(i) = &install {
            i.call(());
        }
        install.is_some()
    })
}

/// This build updates itself, and the menu offers it.
pub fn available(_: MainThreadMarker) -> bool {
    SPARKLE.get().is_some()
}

/// Sparkle's own windows answer, so DepthPaper comes forward first; it has no Dock icon.
pub fn check(mtm: MainThreadMarker) {
    if let Some(s) = SPARKLE.get() {
        NSApplication::sharedApplication(mtm).activate();
        // SAFETY: a documented action of the controller.
        unsafe { msg_send![&*s.get(mtm).controller, checkForUpdates: Option::<&AnyObject>::None] }
    }
}
