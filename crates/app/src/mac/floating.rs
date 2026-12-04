//! The pages' floating controls on Liquid Glass (macOS 26 and later; off
//! with KINOPUB_GLASS=0). The page keeps its controls (their places, the
//! pointer, clicks, the keyboard) but draws nothing of them; it tells their
//! places and states (`Bar.chips`). The glass goes over the page in the
//! window, under each control, so it bends what scrolls under it; a
//! see-through window of Slint's own over the window (`Floating`, a child
//! window that lets the pointer through) draws the labels and the icons on
//! the glass.
//!
//! The page's own buttons that scroll with it (the banner's «Смотреть», a
//! title's row) have their faces native on their glass (SF Symbols, the
//! system's text): the glass and its face move as one, put where the page
//! is drawn just before each frame (`before_frame`), so they keep up with
//! the scroll.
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
    panes: Vec<Pane>,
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
        glass(app, layer, &main, &chips);
    });
}

/// Just before the window draws a frame: the glass on the page's buttons
/// where they are in it (the scroll as it is drawn, not a moment ago).
pub fn before_frame(app: &Rc<App>) {
    let Some(main) = crate::chrome::ns_window() else { return };
    LAYER.with(|l| {
        if let Ok(mut l) = l.try_borrow_mut()
            && let Some(layer) = l.as_mut()
        {
            let chips = layer.shown.clone();
            glass(app, layer, &main, &chips);
        }
    });
}

/// A glass pane: the pointer over it, or its face (a native symbol and
/// label) when it is a button of its own.
struct Pane {
    view: Retained<NSView>,
    /// What its face shows now (symbol, label, main action).
    face: (String, String, bool),
    /// Its tint now (main action, the pointer over it).
    tint: (bool, bool),
}

/// The scroll of the page shown (the chips that scroll move with it).
fn scroll(app: &Rc<App>) -> f64 {
    let Some(ui) = app.ui.upgrade() else { return 0. };
    f64::from(if ui.get_screen() == 2 { ui.get_detail_scroll() } else { ui.get_home_scroll() })
}

/// The bar's line: a page's button scrolled up to it goes (the bar's own
/// glass is there).
const UNDER_BAR: f64 = 58.;

/// A pane of glass under each glass chip, over the page.
fn glass(app: &Rc<App>, layer: &mut Layer, main: &NSWindow, chips: &[Chip]) {
    let Some(content) = main.contentView() else { return };
    let Some(frame) = (unsafe { content.superview() }) else { return };
    let height = content.frame().size.height;
    let scroll = scroll(app);
    let wanted: Vec<&Chip> = chips.iter().filter(|c| c.glass).collect();
    while layer.panes.len() < wanted.len() {
        let Some(class) = AnyClass::get(c"NSGlassEffectView") else { return };
        let view: Retained<NSView> = unsafe { objc2::msg_send![class, new] };
        frame.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, Some(&content));
        layer.panes.push(Pane { view, face: Default::default(), tint: (false, false) });
    }
    for (i, pane) in layer.panes.iter_mut().enumerate() {
        let view = &pane.view;
        // (A new frame view, the window's style changed: in it again.)
        if unsafe { view.superview() }.is_none_or(|s| s != frame) {
            view.removeFromSuperview();
            frame.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, Some(&content));
        }
        let Some(c) = wanted.get(i).filter(|c| c.w > 0. && c.h > 0. && c.a > 0.01) else {
            view.setHidden(true);
            continue;
        };
        let y = f64::from(c.y) + if c.scrolls { scroll } else { 0. };
        if c.scrolls && y < UNDER_BAR {
            view.setHidden(true);
            continue;
        }
        // (The page's y runs down, AppKit's up.)
        let (x, w, h) = (f64::from(c.x), f64::from(c.w), f64::from(c.h));
        let r = NSRect::new(NSPoint::new(x, height - y - h), NSSize::new(w, h));
        if view.frame() != r {
            view.setFrame(r);
            let _: () = unsafe { objc2::msg_send![&**view, setCornerRadius: f64::from(c.r)] };
        }
        if (view.alphaValue() - f64::from(c.a)).abs() > 0.001 {
            view.setAlphaValue(f64::from(c.a));
        }
        let face = (c.symbol.to_string(), if c.symbol.is_empty() { String::new() } else { c.label.to_string() }, c.prominent);
        if pane.face != face {
            let _: () = unsafe { objc2::msg_send![&**view, setContentView: face_view(&face.0, &face.1, face.2).as_deref()] };
            pane.face = face;
        }
        let tint = (c.prominent, c.hover);
        if pane.tint != tint {
            let a = match tint {
                (true, true) => 0.34,
                (true, false) => 0.22,
                (false, true) => 0.14,
                (false, false) => 0.,
            };
            let color = (a > 0.).then(|| NSColor::colorWithWhite_alpha(1., a));
            let _: () = unsafe { objc2::msg_send![&**view, setTintColor: color.as_deref()] };
            pane.tint = tint;
        }
        view.setHidden(false);
    }
}

/// A button's face on its glass: the symbol and the label, in the middle,
/// white (none: nothing).
fn face_view(symbol: &str, label: &str, prominent: bool) -> Option<Retained<NSView>> {
    use objc2_app_kit::{NSFont, NSFontWeightBold, NSFontWeightSemibold, NSImage, NSImageSymbolConfiguration, NSImageView, NSLayoutAttribute, NSStackView, NSTextField, NSUserInterfaceLayoutOrientation};
    use objc2_foundation::NSString;
    if symbol.is_empty() {
        return None;
    }
    let mtm = objc2::MainThreadMarker::new()?;
    let weight = unsafe { if prominent { NSFontWeightBold } else { NSFontWeightSemibold } };
    let white = NSColor::whiteColor();
    let mut parts: Vec<Retained<NSView>> = Vec::new();
    let size = if label.is_empty() { 17. } else { 14. };
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(symbol), None) {
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight);
        let image = image.imageWithSymbolConfiguration(&config).unwrap_or(image);
        let iv = NSImageView::imageViewWithImage(&image, mtm);
        iv.setContentTintColor(Some(&white));
        parts.push(Retained::into_super(Retained::into_super(iv)));
    }
    if !label.is_empty() {
        let tf = NSTextField::labelWithString(&NSString::from_str(label), mtm);
        tf.setFont(Some(&NSFont::systemFontOfSize_weight(15., weight)));
        tf.setTextColor(Some(&white));
        parts.push(Retained::into_super(Retained::into_super(tf)));
    }
    let refs: Vec<&NSView> = parts.iter().map(|p| &**p).collect();
    let stack = NSStackView::stackViewWithViews(&objc2_foundation::NSArray::from_slice(&refs), mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setSpacing(9.);
    stack.setAlignment(NSLayoutAttribute::CenterY);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    let holder = NSView::new(mtm);
    holder.addSubview(&stack);
    stack.centerXAnchor().constraintEqualToAnchor(&holder.centerXAnchor()).setActive(true);
    stack.centerYAnchor().constraintEqualToAnchor(&holder.centerYAnchor()).setActive(true);
    Some(holder)
}
