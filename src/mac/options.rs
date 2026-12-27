//! The settings window: how far the picture moves with the head, how deep it is, how softly it
//! moves, whether all monitors share one photo, and whether to pause while the Mac is busy.
//! Every change shows on the desktop at once, so there is nothing to confirm. It is made when it
//! is first opened and then only hidden and shown again.

use std::sync::{Mutex, OnceLock};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBackingStoreType, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSFont,
    NSLayoutAttribute, NSScreen, NSSlider, NSStackView, NSStackViewGravity, NSTextField, NSUserInterfaceLayoutOrientation, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSEdgeInsets, NSObject, NSObjectProtocol, NSString, ns_string};

use crate::menu::{self, Command};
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
/// The sliders move in steps of ten percent.
const STEP: u32 = 10;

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
static PANEL: OnceLock<MainThreadBound<Panel>> = OnceLock::new();

/// Width of everything in the window, in points.
const WIDE: f64 = 394.0;

fn now() -> Status {
    *NOW.lock().unwrap()
}

fn update(change: impl FnOnce(&mut Status)) {
    let changed = {
        let mut now = NOW.lock().unwrap();
        let before = *now;
        change(&mut now);
        *now != before
    };
    if changed && PANEL.get().is_some() {
        DispatchQueue::main().exec_async(|| {
            let mtm = MainThreadMarker::new().expect("the main thread");
            if let Some(p) = PANEL.get() {
                p.get(mtm).refresh();
            }
        });
    }
}

/// Called once at the start.
pub fn begin(taste: Taste, usual: Taste, monitors: usize) {
    update(|s| (s.taste, s.usual, s.monitors) = (taste, usual, monitors));
}

/// Whether the picture pauses while other programs keep the computer busy.
pub fn pauses() -> bool {
    NOW.lock().unwrap().taste.step_back
}

/// The same tick as in the window, chosen in the icon's menu.
pub fn set_pauses(on: bool) {
    update(|s| s.taste.step_back = on);
    let taste = NOW.lock().unwrap().taste;
    menu::send(Command::Taste(taste));
}

pub fn set_state(mouse: bool, preparing: bool, paused: bool) {
    update(|s| (s.mouse, s.preparing, s.paused) = (mouse, preparing, paused));
}

struct Panel {
    window: Retained<NSWindow>,
    shift_text: Retained<NSTextField>,
    shift: Retained<NSSlider>,
    depth_text: Retained<NSTextField>,
    depth: Retained<NSSlider>,
    smooth_text: Retained<NSTextField>,
    smooth: Retained<NSSlider>,
    one_scene: Retained<NSButton>,
    step_back: Retained<NSButton>,
    note: Retained<NSTextField>,
    /// The controls do not keep it alive themselves.
    _target: Retained<Target>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DepthPaperOptions"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(changed:))]
        fn changed(&self, _: &AnyObject) {
            if let Some(p) = PANEL.get() {
                p.get(self.mtm()).changed();
            }
        }

        #[unsafe(method(defaults:))]
        fn defaults(&self, _: &AnyObject) {
            let usual = now().usual;
            update(|s| s.taste = usual);
            menu::send(Command::Taste(usual));
        }

        #[unsafe(method(done:))]
        fn done(&self, _: &AnyObject) {
            if let Some(p) = PANEL.get() {
                p.get(self.mtm()).window.close();
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }
}

/// Opens the window near the menu bar icon, or brings it to the front.
pub fn open(mtm: MainThreadMarker) {
    let panel = PANEL.get_or_init(|| MainThreadBound::new(Panel::new(mtm), mtm)).get(mtm);
    panel.refresh();
    NSApplication::sharedApplication(mtm).activate();
    panel.window.makeKeyAndOrderFront(None);
}

impl Panel {
    fn new(mtm: MainThreadMarker) -> Self {
        let target = Target::new(mtm);
        let text = || {
            let t = NSTextField::labelWithString(ns_string!(""), mtm);
            t.widthAnchor().constraintEqualToConstant(WIDE).setActive(true);
            t
        };
        // SAFETY for these three: the methods of `Target` take the control that was used.
        let slider = |most: u32, name: &str| {
            let s = unsafe {
                NSSlider::sliderWithValue_minValue_maxValue_target_action(0.0, 0.0, most as f64, Some(&target), Some(sel!(changed:)), mtm)
            };
            s.setNumberOfTickMarks((most / STEP + 1) as isize);
            s.setAllowsTickMarkValuesOnly(true);
            s.setAccessibilityLabel(Some(&NSString::from_str(name)));
            s.widthAnchor().constraintEqualToConstant(WIDE).setActive(true);
            s
        };
        let tick = |text: &str| unsafe {
            NSButton::checkboxWithTitle_target_action(&NSString::from_str(text), Some(&target), Some(sel!(changed:)), mtm)
        };
        let button = |text: &str, action| unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(text), Some(&target), Some(action), mtm)
        };

        let (shift_text, depth_text, smooth_text, note) = (text(), text(), text(), text());
        let (shift, depth) = (slider(MOST_SHIFT, shift_name()), slider(MOST_DEPTH, depth_name()));
        let smooth = slider(MOST_SMOOTH, smooth_name());
        let one_scene = tick(say("One photo across all monitors", "Одно фото на все мониторы"));
        one_scene.setHidden(now().monitors < 2);
        let step_back = tick(say("Pause while other programs keep the Mac busy", "Пауза, когда компьютер сильно загружен"));
        let defaults = button(say("Defaults", "По умолчанию"), sel!(defaults:));
        let close = button(say("Close", "Закрыть"), sel!(done:));
        // Esc.
        close.setKeyEquivalent(ns_string!("\u{1b}"));

        let version = format!("{} {}", say("Version", "Версия"), env!("CARGO_PKG_VERSION"));
        let version = NSTextField::labelWithString(&NSString::from_str(&version), mtm);
        version.setFont(Some(&NSFont::systemFontOfSize(NSFont::smallSystemFontSize())));
        version.setTextColor(Some(&NSColor::secondaryLabelColor()));

        let buttons = NSStackView::new(mtm);
        buttons.addView_inGravity(&version, NSStackViewGravity::Leading);
        for b in [&defaults, &close] {
            buttons.addView_inGravity(b, NSStackViewGravity::Trailing);
        }
        buttons.widthAnchor().constraintEqualToConstant(WIDE).setActive(true);

        let all = NSStackView::new(mtm);
        all.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        all.setAlignment(NSLayoutAttribute::Leading);
        all.setSpacing(8.0);
        all.setEdgeInsets(NSEdgeInsets { top: 18.0, left: 20.0, bottom: 18.0, right: 20.0 });
        let rows: [(&NSView, f64); 10] = [
            (&shift_text, 4.0),
            (&shift, 18.0),
            (&depth_text, 4.0),
            (&depth, 18.0),
            (&smooth_text, 4.0),
            (&smooth, 18.0),
            (&one_scene, 8.0),
            (&step_back, 12.0),
            (&note, 12.0),
            (&buttons, 0.0),
        ];
        for (row, space) in rows {
            all.addArrangedSubview(row);
            all.setCustomSpacing_afterView(space, row);
        }

        let size = all.fittingSize();
        // SAFETY: closing only hides the window, so it stays valid.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: size.width, height: size.height } },
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            );
            w.setReleasedWhenClosed(false);
            w
        };
        window.setTitle(&NSString::from_str(say("DepthPaper Settings", "Настройки DepthPaper")));
        window.setContentView(Some(&all));
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            // Cocoa counts from the bottom.
            let (free, own) = (screen.visibleFrame(), window.frame());
            window.setFrameTopLeftPoint(CGPoint {
                x: free.origin.x + free.size.width - own.size.width - 16.0,
                y: free.origin.y + free.size.height - 16.0,
            });
        }
        Self { window, shift_text, shift, depth_text, depth, smooth_text, smooth, one_scene, step_back, note, _target: target }
    }

    /// Shows what is set.
    fn refresh(&self) {
        let s = now();
        for (slider, percent) in [(&self.shift, s.taste.shift), (&self.depth, s.taste.depth), (&self.smooth, s.taste.smooth)] {
            slider.setIntegerValue((mark(percent) * STEP) as isize);
        }
        let state = |on| if on { NSControlStateValueOn } else { NSControlStateValueOff };
        self.one_scene.setState(state(s.taste.one_scene));
        self.step_back.setState(state(s.taste.step_back));
        self.shift.setEnabled(!s.mouse);
        self.one_scene.setEnabled(!s.mouse);
        self.note.setStringValue(&NSString::from_str(if s.paused {
            say("Paused: other programs keep the Mac busy.", "Сейчас пауза: компьютер занят другими программами.")
        } else if s.preparing {
            say("Preparing the picture, this takes some minutes\u{2026}", "Готовлю картинку, это займёт несколько минут\u{2026}")
        } else if s.mouse {
            say("The picture follows the mouse, so it only turns.", "Картинка следует за мышью, поэтому только поворачивается.")
        } else {
            ""
        }));
        self.name(s.taste);
    }

    fn name(&self, t: Taste) {
        self.shift_text.setStringValue(&NSString::from_str(&format!("{}: {} %", shift_name(), t.shift)));
        self.depth_text.setStringValue(&NSString::from_str(&format!("{}: {} %", depth_name(), t.depth)));
        self.smooth_text.setStringValue(&NSString::from_str(&format!("{}: {} %", smooth_name(), t.smooth)));
    }

    /// The user has moved or ticked something.
    fn changed(&self) {
        let before = now().taste;
        let slider = |s: &NSSlider, before| value(mark(s.doubleValue().round().max(0.0) as u32), before);
        let ticked = |b: &NSButton| b.state() == NSControlStateValueOn;
        let taste = Taste {
            shift: slider(&self.shift, before.shift),
            depth: slider(&self.depth, before.depth),
            smooth: slider(&self.smooth, before.smooth),
            one_scene: ticked(&self.one_scene),
            step_back: ticked(&self.step_back),
        };
        if std::mem::replace(&mut NOW.lock().unwrap().taste, taste) != taste {
            self.name(taste);
            menu::send(Command::Taste(taste));
        }
    }
}

/// The mark of a slider that is nearest to a value.
fn mark(percent: u32) -> u32 {
    (percent + STEP / 2) / STEP
}

/// The value of a slider at this mark. A value between two marks, such as one from an earlier
/// version, stays until its own slider is moved.
fn value(at: u32, before: u32) -> u32 {
    if at == mark(before) { before } else { at * STEP }
}

fn shift_name() -> &'static str {
    say("How far the picture moves with your head", "Сдвиг картинки вслед за головой")
}

fn depth_name() -> &'static str {
    say("Depth: near things against far ones", "Объём: разница ближнего и дальнего")
}

fn smooth_name() -> &'static str {
    say("Smoothness: how softly the picture moves", "Плавность: насколько мягко движется картинка")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliders_move_in_steps_of_ten() {
        assert_eq!((mark(0), mark(14), mark(15), mark(200)), (0, 1, 2, 20));
        assert_eq!(value(3, 20), 30);
        // Another slider was moved: this value keeps what an earlier version allowed.
        assert_eq!(value(mark(37), 37), 37);
        assert_eq!(value(3, 37), 30);
    }
}
