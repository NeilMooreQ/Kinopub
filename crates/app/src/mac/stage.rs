//! The player's picture under native glass (prototype, KINOPUB_GLASS=1,
//! macOS 26 and later). While a film plays the window is three layers: the
//! video in a layer of its own at the bottom (mpv's frames from the drawing
//! thread of `pip`), the system's Liquid Glass over it where the player's
//! controls are, and Slint's page on top, see-through but for the controls.
//! The glass follows the user's settings (light or dark, «Reduce
//! transparency», clear or tinted) by itself.
//!
//! The native views live in the window's frame view, under Slint's.
//! Now: the glass under the seek bar only.
use crate::App;
use slint::ComponentHandle;
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_app_kit::{NSView, NSWindowOrderingMode};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

/// The seek bar's pill (player.slint `seek-box`): from the sides and the
/// bottom, its height, logical px (points).
const SEEK_SIDE: f64 = 24.;
const SEEK_BOTTOM: f64 = 22.;
const SEEK_HEIGHT: f64 = 40.;

struct Stage {
    /// Black, under everything; holds the video and the glass.
    root: Retained<NSView>,
    /// The video's layer (an AVSampleBufferDisplayLayer).
    layer: Retained<AnyObject>,
    /// Glass under the seek bar.
    seek: Retained<NSView>,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// The video goes to the stage's layer.
    static ON: Cell<bool> = const { Cell::new(false) };
    /// The page is see-through (after the stage's first frame).
    static SEE: Cell<bool> = const { Cell::new(false) };
    /// The player's controls show.
    static SHOWN: Cell<bool> = const { Cell::new(true) };
}

/// The prototype asked for, and the system has Liquid Glass.
pub fn enabled() -> bool {
    std::env::var_os("KINOPUB_GLASS").is_some() && AnyClass::get(c"NSGlassEffectView").is_some()
}

/// Once the window is up: the stage follows the player from now on.
pub fn install() {
    if !enabled() || TIMER.with(|t| t.borrow().is_some()) {
        return;
    }
    let t = slint::Timer::default();
    t.start(slint::TimerMode::Repeated, Duration::from_millis(50), || crate::with_app(tick));
    TIMER.with(|s| *s.borrow_mut() = Some(t));
}

/// A film plays in the window (not in picture in picture).
fn wanted(app: &Rc<App>) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    ui.get_screen() == 3 && crate::player::playing(app) && !crate::pip::active() && !crate::tray::hidden()
}

fn tick(app: &Rc<App>) {
    let want = wanted(app);
    if want && !ON.get() {
        on(app);
    } else if !want && ON.get() {
        off(app);
    }
    if !ON.get() {
        return;
    }
    layout();
    // See-through once the layer has a picture (else a black moment).
    if !SEE.get()
        && crate::pip::frames() > 1
        && let Some(ui) = app.ui.upgrade()
    {
        SEE.set(true);
        ui.set_see_through(true);
    }
}

/// PiP is over: the frames come here again (false: no stage now).
pub fn take_over(app: &Rc<App>) -> bool {
    if !enabled() || !wanted(app) {
        return false;
    }
    let target = STAGE.with(|s| s.borrow().as_ref().map(|st| crate::pip::Shared::layer(&st.layer)));
    match target {
        Some(t) if ON.get() => crate::pip::claim(app, t),
        _ => false,
    }
}

fn on(app: &Rc<App>) {
    if STAGE.with(|s| s.borrow().is_none()) {
        match make() {
            Some(st) => STAGE.with(|s| *s.borrow_mut() = Some(st)),
            None => return,
        }
    }
    let Some(w) = crate::chrome::ns_window() else { return };
    let Some(content) = w.contentView() else { return };
    let Some(frame) = (unsafe { content.superview() }) else { return };
    let Some(target) = STAGE.with(|s| {
        s.borrow().as_ref().map(|st| {
            if unsafe { st.root.superview() }.is_none() {
                frame.addSubview_positioned_relativeTo(&st.root, NSWindowOrderingMode::Below, Some(&content));
            }
            st.root.setHidden(false);
            crate::pip::Shared::layer(&st.layer)
        })
    }) else {
        return;
    };
    if !crate::pip::claim(app, target) {
        return; // the thread is just ending: next tick
    }
    ON.set(true);
    layout();
}

fn off(app: &Rc<App>) {
    ON.set(false);
    SEE.set(false);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_see_through(false);
        ui.window().request_redraw();
    }
    if !crate::pip::active() {
        crate::pip::release();
    }
    STAGE.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            st.root.setHidden(true);
            let _: () = unsafe { objc2::msg_send![&*st.layer, flushAndRemoveImage] };
        }
    });
}

/// The player's controls came or went: the glass with them (AppKit's
/// default animation is 0.25 s, as Slint's fade).
pub fn controls(shown: bool) {
    if SHOWN.replace(shown) == shown {
        return;
    }
    STAGE.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            let a: Retained<AnyObject> = unsafe { objc2::msg_send![&*st.seek, animator] };
            let _: () = unsafe { objc2::msg_send![&*a, setAlphaValue: if shown { 1f64 } else { 0f64 }] };
        }
    });
}

/// The stage over the window's content, the glass where the bar is.
fn layout() {
    let Some(w) = crate::chrome::ns_window() else { return };
    let Some(content) = w.contentView() else { return };
    STAGE.with(|s| {
        let s = s.borrow();
        let Some(st) = s.as_ref() else { return };
        let f = content.frame();
        if st.root.frame() != f {
            st.root.setFrame(f);
        }
        let b = NSRect::new(NSPoint::new(0., 0.), f.size);
        let _: () = unsafe { objc2::msg_send![&*st.layer, setFrame: b] };
        let seek = NSRect::new(NSPoint::new(SEEK_SIDE, SEEK_BOTTOM), NSSize::new((f.size.width - 2. * SEEK_SIDE).max(0.), SEEK_HEIGHT));
        if st.seek.frame() != seek {
            st.seek.setFrame(seek);
        }
    });
}

fn make() -> Option<Stage> {
    let mtm = MainThreadMarker::new()?;
    let glass_class = AnyClass::get(c"NSGlassEffectView")?;
    let layer_class = AnyClass::get(c"AVSampleBufferDisplayLayer")?;
    let root = NSView::new(mtm);
    root.setWantsLayer(true);
    let layer: Retained<AnyObject> = unsafe { objc2::msg_send![layer_class, new] };
    unsafe {
        let root_layer: Option<Retained<AnyObject>> = objc2::msg_send![&*root, layer];
        let root_layer = root_layer?;
        let black: *const CGColor = CGColorGetConstantColor(kCGColorBlack);
        let _: () = objc2::msg_send![&*root_layer, setBackgroundColor: black];
        let _: () = objc2::msg_send![&*root_layer, addSublayer: &*layer];
    }
    let seek: Retained<NSView> = unsafe { objc2::msg_send![glass_class, new] };
    unsafe {
        let _: () = objc2::msg_send![&*seek, setCornerRadius: SEEK_HEIGHT / 2.];
    }
    seek.setAlphaValue(if SHOWN.get() { 1. } else { 0. });
    root.addSubview(&seek);
    Some(Stage { root, layer, seek })
}

use std::ffi::c_void;

#[repr(C)]
struct CGColor {
    _p: [u8; 0],
}
unsafe impl objc2::RefEncode for CGColor {
    const ENCODING_REF: objc2::Encoding = objc2::Encoding::Pointer(&objc2::Encoding::Struct("CGColor", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorBlack: *const c_void;
    fn CGColorGetConstantColor(name: *const c_void) -> *const CGColor;
}
