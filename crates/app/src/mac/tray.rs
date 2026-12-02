//! macOS' side of the tray: an icon in the menu bar with «Открыть Kinopub»
//! and «Выход». The window's close button hides the window (a film goes on,
//! heard and not seen); the menu bar icon or the Dock's icon brings it back;
//! «Выход» there or ⌘Q ends the app (through the same way out as on
//! Windows, so the place in a film is kept).
use crate::{App, with_app};
use objc2::{
    AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, Imp, NSObject, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSVariableStatusItemLength};
use objc2_foundation::{NSData, NSSize, NSString};
use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

/// The window is hidden (closed to the menu bar).
static HIDDEN: AtomicBool = AtomicBool::new(false);

define_class!(
    // The menu's items call these.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KinopubMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(open:))]
        fn open(&self, _sender: Option<&AnyObject>) {
            later(show);
        }

        #[unsafe(method(quit:))]
        fn quit_item(&self, _sender: Option<&AnyObject>) {
            later(quit);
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

/// After the current event (Slint is not entered from inside AppKit's call).
fn later(f: fn(&Rc<App>)) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

/// The menu bar icon and the app's answers to the Dock and to ⌘Q (on the
/// UI thread, once the window is made: winit's delegate exists by then).
pub fn install(hidden: bool) {
    HIDDEN.store(hidden, Ordering::Relaxed);
    let Some(mtm) = MainThreadMarker::new() else { return };
    let target = Target::new(mtm);
    let menu = NSMenu::new(mtm);
    let item = |title: &str, action: Sel| {
        // SAFETY: a plain menu item calling `target`'s method.
        let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), Some(action), &NSString::from_str("")) };
        // SAFETY: the target outlives the item (both kept for the run).
        unsafe { i.setTarget(Some(&target)) };
        i
    };
    menu.addItem(&item("Открыть Kinopub", sel!(open:)));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item("Выход", sel!(quit:)));
    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = status.button(mtm) {
        match icon() {
            Some(image) => button.setImage(Some(&image)),
            None => button.setTitle(&NSString::from_str("Kinopub")),
        }
        button.setToolTip(Some(&NSString::from_str("Kinopub")));
    }
    status.setMenu(Some(&menu));
    // Kept for the run.
    std::mem::forget((target, menu, status));
    answer_the_app(mtm);
}

/// The app's icon, menu bar size.
fn icon() -> Option<Retained<NSImage>> {
    static PNG: &[u8] = include_bytes!("../../icon/icon.png");
    let data = NSData::with_bytes(PNG);
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize::new(18., 18.));
    Some(image)
}

/// The Dock's icon clicked (or the app opened again): the window back.
/// ⌘Q (the app menu's «Quit», the Dock's): the app's own way out instead
/// of AppKit's exit.
fn answer_the_app(mtm: MainThreadMarker) {
    extern "C-unwind" fn reopen(_: &AnyObject, _: Sel, _: &AnyObject, _: Bool) -> Bool {
        later(show);
        Bool::NO
    }
    extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: &AnyObject) -> usize {
        later(quit);
        0 // NSTerminateCancel: the event loop ends, then main returns
    }
    let app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = app.delegate() else { return };
    let object: &AnyObject = (*delegate).as_ref();
    let class: *const AnyClass = object.class();
    let (b, id, usz) = (if cfg!(target_arch = "aarch64") { "B" } else { "c" }, "@", "Q");
    let reopen_types = format!("{b}{id}:{id}{b}\0");
    let terminate_types = format!("{usz}{id}:{id}\0");
    // SAFETY: methods added to winit's delegate class, which has neither;
    // each function's signature is the one its types string names.
    unsafe {
        objc2::ffi::class_addMethod(
            class.cast_mut(),
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, Bool) -> Bool, Imp>(reopen),
            reopen_types.as_ptr().cast(),
        );
        objc2::ffi::class_addMethod(
            class.cast_mut(),
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> usize, Imp>(should_terminate),
            terminate_types.as_ptr().cast(),
        );
    }
}

pub fn hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

/// The window back, in front.
pub fn show(app: &Rc<App>) {
    HIDDEN.store(false, Ordering::Relaxed);
    if let Some(ui) = app.ui.upgrade() {
        let _ = slint::ComponentHandle::show(&ui);
        crate::chrome::bring_forward();
    }
    crate::eco::apply(app);
}

/// The close button: hidden; a film goes on playing.
pub fn hide(app: &Rc<App>) {
    crate::player::before_hide(app);
    HIDDEN.store(true, Ordering::Relaxed);
    crate::eco::apply(app);
}

/// «Выход»: the place kept, the app ends.
pub fn quit(app: &Rc<App>) {
    crate::player::before_hide(app);
    let _ = slint::quit_event_loop();
}

/// Quiet updates are Windows' only.
pub fn restart_if_idle(_app: &Rc<App>, _just_started: bool) {}
