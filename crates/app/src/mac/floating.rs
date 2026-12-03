//! The pages' floating controls on Liquid Glass (macOS 26 and later; off
//! with KINOPUB_GLASS=0). The page keeps its controls (their places, the
//! pointer, clicks, the keyboard) but draws nothing of them; it tells their
//! places and states (`Bar.chips`). The glass goes over the page in the
//! window, under each control, so it bends what scrolls under it; a
//! see-through window of Slint's own over the window (`Floating`, a child
//! window that lets the pointer through) draws the labels and the icons on
//! the glass.
//!
//! Now: the home bar (the tabs, «Настройки»), a title's back button.
use crate::{App, Chip, Floating};
use objc2::{rc::Retained, runtime::AnyClass};
use objc2_app_kit::{NSColor, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use slint::{ComponentHandle, Model, VecModel, winit_030::WinitWindowAccessor};
use std::{cell::RefCell, rc::Rc, time::Duration};

struct Layer {
    ui: Floating,
    window: Retained<NSWindow>,
    /// The glass, in the app's window over its page; one per glass chip.
    panes: Vec<Retained<NSView>>,
    /// The chips the layer draws now.
    shown: Vec<Chip>,
}

thread_local! {
    static LAYER: RefCell<Option<Layer>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// Shown, its window not made yet.
    static PENDING: RefCell<Option<Floating>> = const { RefCell::new(None) };
}

/// Once the app's window is up: the layer made, the page told to float its
/// bar (if there is glass at all).
pub fn install() {
    if !crate::stage::enabled() || PENDING.with(|p| p.borrow().is_some()) || LAYER.with(|l| l.borrow().is_some()) {
        return;
    }
    let ui = match Floating::new() {
        Ok(ui) => ui,
        Err(e) => return eprintln!("floating: {e}"),
    };
    if let Err(e) = ui.show() {
        return eprintln!("floating: {e}");
    }
    PENDING.with(|p| *p.borrow_mut() = Some(ui));
    // winit makes the window on its next turn.
    let t = slint::Timer::default();
    t.start(slint::TimerMode::Repeated, Duration::from_millis(16), || {
        if LAYER.with(|l| l.borrow().is_some()) {
            crate::with_app(tick);
        } else {
            settle();
        }
    });
    TIMER.with(|s| *s.borrow_mut() = Some(t));
}

/// The layer's window exists: made a see-through child of the app's.
fn settle() {
    let Some(main) = crate::chrome::ns_window() else { return };
    let found = PENDING.with(|p| {
        p.borrow().as_ref().and_then(|ui| {
            ui.window().with_winit_window(|w| {
                use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
                let RawWindowHandle::AppKit(h) = w.window_handle().ok()?.as_raw() else { return None };
                // SAFETY: winit's NSView, alive with the window.
                let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
                view.window()
            })
        })
    });
    let Some(Some(window)) = found else { return };
    let Some(ui) = PENDING.with(|p| p.borrow_mut().take()) else { return };
    window.setStyleMask(NSWindowStyleMask::Borderless);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setIgnoresMouseEvents(true);
    window.setExcludedFromWindowsMenu(true);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::Transient | NSWindowCollectionBehavior::IgnoresCycle | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setFrame_display(main.frame(), false);
    unsafe { main.addChildWindow_ordered(&window, NSWindowOrderingMode::Above) };
    // (Shown, it took the keyboard: back to the app's window.)
    main.makeKeyAndOrderFront(None);
    LAYER.with(|l| *l.borrow_mut() = Some(Layer { ui, window, panes: Vec::new(), shown: Vec::new() }));
    crate::with_app(|app| {
        if let Some(ui) = app.ui.upgrade() {
            ui.set_native_bar(true);
        }
    });
}

/// The home page or a title's is what the window shows (no sheet over it).
fn wanted(app: &Rc<App>, main: &NSWindow) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    main.isVisible() && !main.isMiniaturized() && !crate::tray::hidden() && matches!(ui.get_screen(), 1 | 2) && !ui.get_settings_open() && !ui.get_relay_open()
}

fn tick(app: &Rc<App>) {
    let Some(main) = crate::chrome::ns_window() else { return };
    let Some(ui) = app.ui.upgrade() else { return };
    let want = wanted(app, &main);
    let chips: Vec<Chip> = match (want, ui.get_screen()) {
        (true, 1) => ui.global::<crate::Bar>().get_home().iter().collect(),
        (true, 2) => ui.global::<crate::Bar>().get_detail().iter().collect(),
        _ => Vec::new(),
    };
    LAYER.with(|l| {
        let mut l = l.borrow_mut();
        let Some(layer) = l.as_mut() else { return };
        // Over the window, its size.
        if want {
            if layer.window.parentWindow().is_none() {
                unsafe { main.addChildWindow_ordered(&layer.window, NSWindowOrderingMode::Above) };
            }
            let f = main.frame();
            if layer.window.frame() != f {
                layer.window.setFrame_display(f, true);
            }
        }
        if chips != layer.shown {
            layer.ui.set_chips(Rc::new(VecModel::from(chips.clone())).into());
            layer.shown = chips.clone();
        }
        glass(layer, &main, &chips);
    });
}

/// A pane of glass under each glass chip, over the page.
fn glass(layer: &mut Layer, main: &NSWindow, chips: &[Chip]) {
    let Some(content) = main.contentView() else { return };
    let Some(frame) = (unsafe { content.superview() }) else { return };
    let height = content.frame().size.height;
    let wanted: Vec<&Chip> = chips.iter().filter(|c| c.glass).collect();
    while layer.panes.len() < wanted.len() {
        let Some(class) = AnyClass::get(c"NSGlassEffectView") else { return };
        let pane: Retained<NSView> = unsafe { objc2::msg_send![class, new] };
        frame.addSubview_positioned_relativeTo(&pane, NSWindowOrderingMode::Above, Some(&content));
        layer.panes.push(pane);
    }
    for (i, pane) in layer.panes.iter().enumerate() {
        let Some(c) = wanted.get(i).filter(|c| c.w > 0. && c.h > 0. && c.a > 0.01) else {
            pane.setHidden(true);
            continue;
        };
        // (The page's y runs down, AppKit's up.)
        let (x, y, w, h) = (c.x as f64, c.y as f64, c.w as f64, c.h as f64);
        let r = NSRect::new(NSPoint::new(x, height - y - h), NSSize::new(w, h));
        if pane.frame() != r {
            pane.setFrame(r);
            let _: () = unsafe { objc2::msg_send![&**pane, setCornerRadius: c.r as f64] };
        }
        if (pane.alphaValue() - c.a as f64).abs() > 0.001 {
            pane.setAlphaValue(c.a as f64);
        }
        pane.setHidden(false);
    }
}
