//! The window on macOS: the title bar see-through and the pages under it,
//! the system's own three buttons over their top left corner, set lower by
//! an empty toolbar (the «unified» bar of Music or Safari) so they sit on
//! the line of the pages' top bar. Where they end and their middle's height
//! go to the UI (`lights-right`, `lights-mid`): the tabs, «назад» and the
//! player's controls line up with them. In the player they come and go with
//! the controls. Full screen is the system's own (the green button's).
//!
//! Rects are in pixels with the top left of the main screen at (0, 0), y
//! down, as on Windows: AppKit's points (y up from the main screen's bottom)
//! times the window's scale.
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{NSApplication, NSScreen, NSTitlebarSeparatorStyle, NSToolbar, NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowToolbarStyle};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Full screen now.
static FULL: AtomicBool = AtomicBool::new(false);

thread_local! {
    static WINDOW: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    static TOOLBAR: RefCell<Option<Retained<NSToolbar>>> = const { RefCell::new(None) };
    static LIGHTS: Cell<bool> = const { Cell::new(true) };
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

pub(crate) fn ns_window() -> Option<Retained<NSWindow>> {
    WINDOW.with(|w| w.borrow().clone())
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
    let Some(mtm) = mtm() else { return false };
    // The buttons lower, on the bar's line: an empty, see-through toolbar.
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("kinopub"));
    nsw.setToolbar(Some(&toolbar));
    nsw.setToolbarStyle(NSWindowToolbarStyle::Unified);
    nsw.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    TOOLBAR.with(|t| *t.borrow_mut() = Some(toolbar));
    WINDOW.with(|w| *w.borrow_mut() = Some(nsw));
    slint::Timer::single_shot(Duration::ZERO, measure);
    crate::stage::install();
    // (After this event: a window made inside winit's own call.)
    slint::Timer::single_shot(Duration::from_millis(50), crate::floating::install);
    crate::with_app(|app| {
        if let Some(ui) = app.ui.upgrade() {
            ui.on_lights_shown(lights);
        }
    });
    window.on_winit_window_event(|w, e| {
        use winit::event::{ElementState, MouseButton, WindowEvent};
        crate::window_input(e, w.scale_factor());
        match e {
            WindowEvent::Focused(yes) => crate::eco::active(*yes),
            WindowEvent::Occluded(hidden) => crate::eco::active(!*hidden),
            WindowEvent::Resized(_) => sync_full(),
            WindowEvent::CursorEntered { .. } => pointer_in(true),
            WindowEvent::CursorLeft { .. } => pointer_in(false),
            // The mouse's side buttons: back and forward.
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Back, .. } => go(false),
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Forward, .. } => go(true),
            _ => {}
        }
        EventResult::Propagate
    });
    true
}

/// Where the system's buttons are, told to the UI: where they end (from
/// the window's left) and the height of their middle, logical px.
fn measure() {
    let Some(w) = ns_window() else { return };
    // (In full screen the buttons are elsewhere, over the screen's top.)
    if is_full(&w) {
        return;
    }
    let Some(zoom) = w.standardWindowButton(NSWindowButton::ZoomButton) else { return };
    let Some(content) = w.contentView() else { return };
    let r = zoom.convertRect_toView(zoom.bounds(), None);
    let height = content.bounds().size.height;
    let (right, mid) = (r.origin.x + r.size.width, height - (r.origin.y + r.size.height / 2.));
    if !(right > 0. && mid > 0.) {
        return;
    }
    crate::with_app(|app| {
        if let Some(ui) = app.ui.upgrade() {
            ui.set_lights_right(right as f32);
            ui.set_lights_mid(mid as f32);
        }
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

/// The three buttons shown, or hidden (full screen, or the player's
/// controls gone).
fn buttons() {
    let Some(w) = ns_window() else { return };
    let hidden = !LIGHTS.get();
    for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = w.standardWindowButton(b) {
            b.setHidden(hidden);
        }
    }
}

/// The player's controls came or went: the buttons with them.
pub fn lights(shown: bool) {
    crate::stage::controls(shown);
    if LIGHTS.replace(shown) != shown {
        buttons();
    }
}

/// No buttons: the system's full screen hides them by itself.
pub fn set_bare(_bare: bool) {}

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

/// The window's outer rect (left, top, width, height), px (checks).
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

/// The window's outer rect, px, exactly (checks).
pub fn place(x: i32, y: i32, w: i32, h: i32) {
    let Some(nsw) = ns_window() else { return };
    nsw.setFrame_display(from_px(x, y, w, h, k(), main_height()), true);
}

/// As if the viewer resized the window to this rect (checks).
pub fn resized_to(x: i32, y: i32, w: i32, h: i32) {
    place(x, y, w, h);
}

/// The window in front (from the Dock, a second start, picture in picture).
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

/// Full screen (or back): the system's own, as the green button's (a Space
/// of its own). The window keeps its frame view (the video's layer and the
/// glass are in it). What it is now comes from the window (`sync_full`):
/// the green button and Esc go there too.
pub fn full_screen(on: bool, _restore: bool) {
    let Some(w) = ns_window() else { return };
    if is_full(&w) != on {
        if on {
            // (Else full screen keeps the toolbar's strip over the top.)
            w.setToolbar(None);
        }
        w.toggleFullScreen(None);
    }
}

fn is_full(w: &NSWindow) -> bool {
    w.styleMask().contains(NSWindowStyleMask::FullScreen)
}

/// The window went into full screen or out (its size changed): the UI told.
fn sync_full() {
    let Some(w) = ns_window() else { return };
    let full = is_full(&w);
    if FULL.swap(full, Ordering::Relaxed) == full {
        return;
    }
    if full {
        w.setToolbar(None);
    } else {
        // The see-through bar and the toolbar again: the buttons on the
        // pages' line.
        w.setTitlebarAppearsTransparent(true);
        TOOLBAR.with(|t| w.setToolbar(t.borrow().as_deref()));
        w.setToolbarStyle(NSWindowToolbarStyle::Unified);
    }
    slint::Timer::single_shot(Duration::ZERO, move || {
        crate::with_app(|app| {
            if let Some(ui) = app.ui.upgrade() {
                ui.set_player_fullscreen(full);
            }
        });
        measure();
    });
}

/// The page's bar pressed: the window follows the pointer.
pub fn drag(window: &slint::Window) {
    window.with_winit_window(|w| {
        let _ = w.drag_window();
    });
}

/// The bar double-clicked: as the system's title bars (Desktop & Dock ›
/// «Double-click a window's title bar to»): zoom, minimize, or nothing.
pub fn toggle_maximized(_window: &slint::Window) {
    let Some(w) = ns_window() else { return };
    let action = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str("AppleActionOnDoubleClick")).map(|s| s.to_string());
    match action.as_deref() {
        Some("Minimize") => w.miniaturize(None),
        Some("None") => {}
        _ => w.zoom(None),
    }
}
