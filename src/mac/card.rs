//! A small card on the desktop that tells how far the preparation of a photo is, one per monitor
//! that waits for its picture, or why the picture stands still. It lies above the desktop icons and below every other window, and
//! clicks go through it. It lives on the main thread.

use std::cell::RefCell;
use std::sync::Mutex;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType, NSColor, NSFont, NSFontWeightSemibold,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScreen, NSTextField, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use objc2_foundation::{NSString, ns_string};

use crate::desktop::{self, Monitor};
use crate::progress::Note;

// In points.
const WIDTH: f64 = 380.0;
const HEIGHT: f64 = 92.0;
const EDGE: f64 = 20.0;
/// Above the Dock.
const LIFT: f64 = 40.0;
/// Where the two lines stand, from the bottom, and how much lower without the bar.
const TITLE: f64 = 58.0;
const LINE: f64 = 37.0;
const LOWER: f64 = 12.0;

/// What each monitor should show.
static WANTED: Mutex<Vec<(Monitor, Note)>> = Mutex::new(Vec::new());

/// Shows these cards and takes all others away. May be called often: only changes cost something.
pub fn show(cards: Vec<(Monitor, Note)>) {
    let mut wanted = WANTED.lock().unwrap();
    let same = wanted.len() == cards.len() && wanted.iter().zip(&cards).all(|(a, b)| a.0.id == b.0.id && a.1 == b.1);
    if !same {
        *wanted = cards;
        DispatchQueue::main().exec_async(|| refresh(MainThreadMarker::new().expect("the main thread")));
    }
}

struct Card {
    monitor: u32,
    window: Retained<NSWindow>,
    title: Retained<NSTextField>,
    line: Retained<NSTextField>,
    bar: Retained<NSProgressIndicator>,
}

thread_local! {
    static CARDS: RefCell<Vec<Card>> = const { RefCell::new(Vec::new()) };
}

/// Brings the windows in line with what is wanted.
fn refresh(mtm: MainThreadMarker) {
    let wanted = WANTED.lock().unwrap().clone();
    let (mut keep, gone): (Vec<Card>, Vec<Card>) =
        CARDS.take().into_iter().partition(|c| wanted.iter().any(|w| w.0.id == c.monitor));
    gone.iter().for_each(|c| c.window.orderOut(None));
    for (m, note) in wanted {
        let at = match keep.iter().position(|c| c.monitor == m.id) {
            Some(i) => i,
            None => {
                let Some(c) = Card::new(mtm, &m) else { continue };
                keep.push(c);
                keep.len() - 1
            }
        };
        keep[at].tell(&note);
        keep[at].window.orderFrontRegardless();
    }
    CARDS.set(keep);
}

impl Card {
    /// `None`: the monitor has gone.
    fn new(mtm: MainThreadMarker, m: &Monitor) -> Option<Self> {
        let free = NSScreen::screens(mtm).iter().find(|s| desktop::display_id(s) == Some(m.id))?.visibleFrame();
        let size = CGSize { width: WIDTH, height: HEIGHT };
        // Cocoa counts from the bottom.
        let corner = CGPoint { x: (free.origin.x + (free.size.width - WIDTH) / 2.0).round(), y: free.origin.y + LIFT };
        // SAFETY: closing does not release the window, so it stays valid.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect { origin: corner, size },
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        window.setTitle(ns_string!("DepthPaper"));
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setLevel(CGWindowLevelForKey(CGWindowLevelKey::DesktopIconWindowLevelKey) as isize + 1);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setIgnoresMouseEvents(true);
        window.setCanHide(false);
        // White on dark, whatever the photo behind it looks like.
        window.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());

        let page = NSVisualEffectView::initWithFrame(
            NSVisualEffectView::alloc(mtm),
            CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size },
        );
        page.setMaterial(NSVisualEffectMaterial::HUDWindow);
        page.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        page.setState(NSVisualEffectState::Active);
        page.setWantsLayer(true);
        if let Some(layer) = page.layer() {
            layer.setCornerRadius(14.0);
            layer.setMasksToBounds(true);
        }
        let row = |bottom: f64, height: f64| CGRect {
            origin: CGPoint { x: EDGE, y: bottom },
            size: CGSize { width: WIDTH - 2.0 * EDGE, height },
        };
        let text = |bottom: f64, height: f64, font: &NSFont, colour: &NSColor| {
            let t = NSTextField::labelWithString(ns_string!(""), mtm);
            t.setFont(Some(font));
            t.setTextColor(Some(colour));
            t.setFrame(row(bottom, height));
            page.addSubview(&t);
            t
        };
        let title = text(TITLE, 20.0, &NSFont::systemFontOfSize_weight(14.0, unsafe { NSFontWeightSemibold }), &NSColor::labelColor());
        let line = text(LINE, 18.0, &NSFont::systemFontOfSize(12.0), &NSColor::secondaryLabelColor());
        let bar = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), row(14.0, 14.0));
        bar.setStyle(NSProgressIndicatorStyle::Bar);
        bar.setIndeterminate(false);
        bar.setMaxValue(100.0);
        page.addSubview(&bar);
        window.setContentView(Some(&page));
        Some(Self { monitor: m.id, window, title, line, bar })
    }

    fn tell(&self, note: &Note) {
        self.title.setStringValue(&NSString::from_str(note.title));
        self.line.setStringValue(&NSString::from_str(&note.line));
        self.bar.setHidden(note.percent.is_none());
        self.bar.setDoubleValue(note.percent.unwrap_or(0) as f64);
        let lower = if note.percent.is_none() { LOWER } else { 0.0 };
        self.title.setFrameOrigin(CGPoint { x: EDGE, y: TITLE - lower });
        self.line.setFrameOrigin(CGPoint { x: EDGE, y: LINE - lower });
    }
}
