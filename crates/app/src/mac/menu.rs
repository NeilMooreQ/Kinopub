//! The page's small menus («⋯», an episode's right click, the seasons) as
//! the system's own: AppKit's menu, with its glass, its symbols and its
//! keyboard, as everywhere on the Mac. The page asks through `Menus.pop`
//! and gets the line chosen (or -1) once the menu closes.
//!
//! The menu tracks the pointer in a loop of its own, inside the page's
//! click: winit keeps what comes meanwhile for after (its handler is busy),
//! and the page is not drawn until then (as under any menu).
use objc2::{
    MainThreadMarker, sel,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ClassBuilder, Sel},
};
use objc2_app_kit::{NSControlStateValueOn, NSImage, NSMenu, NSMenuItem};
use objc2_foundation::{NSPoint, NSString};
use std::cell::{Cell, RefCell};

thread_local! {
    /// The line picked in the menu shown (-1: none).
    static PICKED: Cell<isize> = const { Cell::new(-1) };
    /// The items' target: an object of a small class with `pick:`.
    static TARGET: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

extern "C-unwind" fn pick(_: *mut AnyObject, _: Sel, item: *mut AnyObject) {
    if let Some(item) = unsafe { item.as_ref() } {
        let tag: isize = unsafe { objc2::msg_send![item, tag] };
        PICKED.set(tag);
    }
}

fn target() -> Option<Retained<AnyObject>> {
    TARGET.with(|t| {
        if t.borrow().is_none() {
            let class = match AnyClass::get(c"KinopubMenuTarget") {
                Some(c) => c,
                None => {
                    let mut b = ClassBuilder::new(c"KinopubMenuTarget", AnyClass::get(c"NSObject")?)?;
                    // SAFETY: `pick:` takes the sender (an NSMenuItem), returns nothing.
                    unsafe {
                        b.add_method(sel!(pick:), pick as extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject));
                    }
                    b.register()
                }
            };
            let object: Retained<AnyObject> = unsafe { objc2::msg_send![class, new] };
            *t.borrow_mut() = Some(object);
        }
        t.borrow().clone()
    })
}

/// The menu at (x, y) of the window (the page's numbers, y down); with
/// `anchor` its checked line, if any, sits at that point (as a pop-up
/// button's), else the menu drops down from it. The index of the line
/// picked, or -1.
pub fn pop(entries: &[crate::MenuEntry], x: f32, y: f32, anchor: bool) -> i32 {
    let Some(mtm) = MainThreadMarker::new() else { return -1 };
    let Some(target) = target() else { return -1 };
    let Some(view) = crate::chrome::ns_window().and_then(|w| w.contentView()) else { return -1 };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let mut at = None;
    for (i, e) in entries.iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc::<NSMenuItem>(),
                &NSString::from_str(e.label.as_str()),
                Some(sel!(pick:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(&target)) };
        item.setTag(i as isize);
        if !e.symbol.is_empty()
            && let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(e.symbol.as_str()),
                None,
            )
        {
            item.setImage(Some(&image));
        }
        if e.checked {
            item.setState(NSControlStateValueOn);
            if anchor {
                at.get_or_insert_with(|| item.clone());
            }
        }
        menu.addItem(&item);
    }
    let h = view.frame().size.height;
    let (x, y) = (f64::from(x), f64::from(y));
    let point = NSPoint::new(x, if view.isFlipped() { y } else { h - y });
    PICKED.set(-1);
    menu.popUpMenuPositioningItem_atLocation_inView(at.as_deref(), point, Some(&view));
    let picked = PICKED.replace(-1) as i32;
    if std::env::var_os("KINOPUB_MENU_LOG").is_some() {
        eprintln!("menu: {} lines at {x} {y}, picked {picked}", entries.len());
    }
    picked
}
