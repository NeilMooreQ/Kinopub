//! The window on macOS: the title bar see-through and the pages under it,
//! the system's own three buttons over their top left corner (the UI leaves
//! them room: `mac` in app.slint). Full screen is the quick kind (no Space of
//! its own, no animation: picture in picture goes straight from it), picture
//! in picture a window without the buttons, over the others (Slint's
//! `always-on-top`), kept to the video's shape while resized.
//!
//! Rects are in pixels with the top left of the main screen at (0, 0), y
//! down, as on Windows: AppKit's points (y up from the main screen's bottom)
//! times the window's scale.
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSScreen, NSView, NSWindow, NSWindowButton};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::Duration,
};

/// A rect as (left, top, right, bottom).
type Sides = (i32, i32, i32, i32);

/// Full screen now.
static FULL: AtomicBool = AtomicBool::new(false);
/// Picture in picture: the shape the window keeps while resized (width /
/// height as f32 bits; 0: any).
static SHAPE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static WINDOW: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    /// The usual window's frame (points) before full screen or picture in picture.
    static NORMAL: Cell<Option<NSRect>> = const { Cell::new(None) };
    /// Picture in picture resized: settled once the resizing stops.
    static SETTLE: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Before the first window: Slint's winit backend, its windows made with a
/// see-through title bar over the pages.
pub fn select_backend() -> Result<(), slint::PlatformError> {
    use winit::platform::macos::WindowAttributesExtMacOS;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(|a| a.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true))
        .select()
}

fn mtm() -> Option<MainThreadMarker> {
    MainThreadMarker::new()
}

fn ns_window() -> Option<Retained<NSWindow>> {
    WINDOW.with(|w| w.borrow().clone())
}

fn winit_window<T>(f: impl FnOnce(&winit::window::Window) -> T) -> Option<T> {
    crate::with_app_ret(|app| app.ui.upgrade().and_then(|ui| slint::ComponentHandle::window(&ui).with_winit_window(f))).flatten()
}

/// Once the window exists (false until then).
pub fn install(window: &slint::Window) -> bool {
    if ns_window().is_some() {
        return true;
    }
    let found = window.with_winit_window(|w| {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::AppKit(h) = w.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: winit's NSView, alive with the window.
        let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
        view.window()
    });
    let Some(Some(nsw)) = found else { return false };
    WINDOW.with(|w| *w.borrow_mut() = Some(nsw));
    window.on_winit_window_event(|_, e| {
        use winit::event::{ElementState, MouseButton, WindowEvent};
        match e {
            WindowEvent::Focused(yes) => crate::eco::active(*yes),
            WindowEvent::CursorEntered { .. } => pointer_in(true),
            WindowEvent::CursorLeft { .. } => pointer_in(false),
            // The mouse's side buttons: back and forward.
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Back, .. } => go(false),
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Forward, .. } => go(true),
            // Picture in picture resized by the viewer: back to a side once
            // the resizing stops (AppKit tells no end of it).
            WindowEvent::Resized(_) if SHAPE.load(Ordering::Relaxed) != 0 => settle_later(),
            WindowEvent::ScaleFactorChanged { .. } if SHAPE.load(Ordering::Relaxed) != 0 => {
                slint::Timer::single_shot(Duration::ZERO, || crate::with_app(crate::pip::rescaled));
            }
            _ => {}
        }
        EventResult::Propagate
    });
    true
}

fn settle_later() {
    SETTLE.with(|s| {
        let mut s = s.borrow_mut();
        let t = s.get_or_insert_with(slint::Timer::default);
        t.start(slint::TimerMode::SingleShot, Duration::from_millis(300), || crate::with_app(crate::pip::dropped));
    });
}

/// Back or forward, after this event.
fn go(forward: bool) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        crate::with_app(|app| if forward { crate::nav::forward(app) } else { crate::nav::back(app) });
    });
}

/// The pointer came over the window or left it: told to the pages.
fn pointer_in(yes: bool) {
    static IN: AtomicBool = AtomicBool::new(true);
    if IN.swap(yes, Ordering::Relaxed) != yes {
        slint::Timer::single_shot(Duration::ZERO, move || {
            crate::with_app(|app| {
                if let Some(ui) = app.ui.upgrade() {
                    ui.set_pointer_in(yes);
                }
            })
        });
    }
}

/// The scale of the screen the window is on (1.0 for a plain screen, 2.0 Retina).
pub fn window_scale() -> Option<f32> {
    ns_window().map(|w| w.backingScaleFactor() as f32)
}

/// The main screen's scale: known before the window is up.
pub fn system_scale() -> f32 {
    mtm().and_then(NSScreen::mainScreen).map_or(1., |s| s.backingScaleFactor() as f32)
}

fn k() -> f64 {
    window_scale().map_or_else(|| f64::from(system_scale()), f64::from)
}

/// The main screen's height, points (AppKit's y turns around it).
fn main_height() -> f64 {
    mtm().and_then(|m| NSScreen::screens(m).firstObject()).map_or(0., |s| s.frame().size.height)
}

/// AppKit's rect (points, y up) as (left, top, width, height) px, y down.
fn to_px(r: NSRect, k: f64, h: f64) -> (i32, i32, i32, i32) {
    let top = h - (r.origin.y + r.size.height);
    ((r.origin.x * k).round() as i32, (top * k).round() as i32, (r.size.width * k).round() as i32, (r.size.height * k).round() as i32)
}

fn from_px(x: i32, y: i32, w: i32, hh: i32, k: f64, h: f64) -> NSRect {
    let (x, y, w, hh) = (f64::from(x) / k, f64::from(y) / k, f64::from(w) / k, f64::from(hh) / k);
    NSRect::new(NSPoint::new(x, h - y - hh), NSSize::new(w, hh))
}

fn sides(r: (i32, i32, i32, i32)) -> Sides {
    (r.0, r.1, r.0 + r.2, r.1 + r.3)
}

/// The window's outer rect (left, top, width, height), px.
pub fn rect() -> Option<(i32, i32, i32, i32)> {
    ns_window().map(|w| to_px(w.frame(), k(), main_height()))
}

/// The content's size, px (checks).
pub fn client() -> Option<(i32, i32)> {
    let w = ns_window()?;
    let r = w.contentView()?.bounds();
    let k = k();
    Some(((r.size.width * k).round() as i32, (r.size.height * k).round() as i32))
}

/// The window's outer rect, px, exactly.
pub fn place(x: i32, y: i32, w: i32, h: i32) {
    let Some(nsw) = ns_window() else { return };
    nsw.setFrame_display(from_px(x, y, w, h, k(), main_height()), true);
}

/// As if the viewer resized the window to this rect (checks).
pub fn resized_to(x: i32, y: i32, w: i32, h: i32) {
    place(x, y, w, h);
    if SHAPE.load(Ordering::Relaxed) != 0 {
        settle_later();
    }
}

/// The screen nearest `point` (px): its usable part (no menu bar, no Dock)
/// and all of it, as sides.
pub fn screen(point: (i32, i32)) -> Option<(Sides, Sides)> {
    let m = mtm()?;
    let (k, h) = (k(), main_height());
    let screens = NSScreen::screens(m);
    let mut best: Option<(i64, Sides, Sides)> = None;
    for s in screens.iter() {
        let full = sides(to_px(s.frame(), k, h));
        let work = sides(to_px(s.visibleFrame(), k, h));
        let dx = i64::from((full.0 - point.0).max(0).max(point.0 - full.2));
        let dy = i64::from((full.1 - point.1).max(0).max(point.1 - full.3));
        let d = dx * dx + dy * dy;
        if best.as_ref().is_none_or(|b| d < b.0) {
            best = Some((d, work, full));
        }
    }
    best.map(|(_, w, f)| (w, f))
}

/// A screen holds `point` (px).
pub fn screen_has(point: (i32, i32)) -> bool {
    let Some(m) = mtm() else { return false };
    let (k, h) = (k(), main_height());
    NSScreen::screens(m).iter().any(|s| {
        let f = sides(to_px(s.frame(), k, h));
        point.0 >= f.0 && point.0 < f.2 && point.1 >= f.1 && point.1 < f.3
    })
}

/// The window keeps this shape (width / height) while resized; none: any.
pub fn keep_shape(aspect: Option<f32>) {
    let aspect = aspect.filter(|a| a.is_finite() && *a > 0.);
    SHAPE.store(aspect.map_or(0, f32::to_bits), Ordering::Relaxed);
    let Some(w) = ns_window() else { return };
    match aspect {
        Some(a) => w.setContentAspectRatio(NSSize::new(f64::from(a), 1.)),
        // (Increments and a shape exclude each other: this undoes the shape.)
        None => w.setContentResizeIncrements(NSSize::new(1., 1.)),
    }
}

/// No buttons (picture in picture, full screen), or back.
pub fn set_bare(bare: bool) {
    let Some(w) = ns_window() else { return };
    for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = w.standardWindowButton(b) {
            b.setHidden(bare);
        }
    }
}

/// The window in front (back from the menu bar, the Dock, a second start).
pub fn bring_forward() {
    let Some(w) = ns_window() else { return };
    if w.isMiniaturized() {
        w.deminiaturize(None);
    }
    w.makeKeyAndOrderFront(None);
    if let Some(m) = mtm() {
        #[allow(deprecated)]
        NSApplication::sharedApplication(m).activateIgnoringOtherApps(true);
    }
}

/// The window in the middle of its screen.
pub fn centre() {
    if let Some(w) = ns_window() {
        w.center();
    }
}

/// Keeps the window as it is now (if it is the usual window: nothing kept yet).
pub fn remember_normal() {
    let Some(w) = ns_window() else { return };
    if NORMAL.get().is_none() && !FULL.load(Ordering::Relaxed) {
        NORMAL.set(Some(w.frame()));
    }
}

/// The usual window again, as and where it was (in the middle of a screen
/// if that one is gone).
pub fn restore_normal() {
    let Some(r) = NORMAL.take() else { return };
    let Some(w) = ns_window() else { return };
    w.setFrame_display(r, true);
    let (x, y, ww, hh) = to_px(r, k(), main_height());
    if !screen_has((x + ww / 2, y + hh / 2)) {
        w.center();
    }
}

/// Not zoomed (picture in picture sizes the window itself).
pub fn unmaximize() {
    if let Some(w) = ns_window()
        && w.isZoomed()
    {
        w.zoom(None);
    }
}

/// Full screen (or back): the quick kind, over the menu bar and the Dock.
/// Off: `restore` puts the usual window back (else picture in picture follows).
pub fn full_screen(on: bool, restore: bool) {
    use winit::platform::macos::WindowExtMacOS;
    if FULL.load(Ordering::Relaxed) == on {
        return;
    }
    if on {
        remember_normal();
    }
    FULL.store(on, Ordering::Relaxed);
    winit_window(|w| w.set_simple_fullscreen(on));
    if !on {
        // The see-through bar again (the quick full screen sets the old one back).
        if let Some(w) = ns_window() {
            w.setTitlebarAppearsTransparent(true);
        }
        if restore {
            restore_normal();
        }
    }
}

/// The page's bar pressed: the window follows the pointer.
pub fn drag(window: &slint::Window) {
    window.with_winit_window(|w| {
        let _ = w.drag_window();
    });
}

/// The bar double-clicked: zoomed, or back (as a title bar's double click).
pub fn toggle_maximized(_window: &slint::Window) {
    if let Some(w) = ns_window() {
        w.zoom(None);
    }
}
