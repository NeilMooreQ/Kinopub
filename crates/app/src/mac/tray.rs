//! macOS has no tray: the app lives in the Dock. The window's close button
//! hides the window (a film is paused, its place kept, as in the TV app);
//! the Dock's icon brings it back; ⌘Q (the app menu's «Quit», the Dock's)
//! ends the app through the same way out as Windows' «Выход», so the place
//! in a film is kept.
use crate::{App, with_app};
use objc2::{
    MainThreadMarker,
    runtime::{AnyClass, AnyObject, Bool, Imp, Sel},
    sel,
};
use objc2_app_kit::NSApplication;
use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

/// The window is hidden (closed; the app still in the Dock).
static HIDDEN: AtomicBool = AtomicBool::new(false);

/// After the current event (Slint is not entered from inside AppKit's call).
fn later(f: fn(&Rc<App>)) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

/// The app's answers to the Dock and to ⌘Q (on the UI thread, once the
/// window is made: winit's delegate exists by then).
pub fn install(hidden: bool) {
    HIDDEN.store(hidden, Ordering::Relaxed);
    let Some(mtm) = MainThreadMarker::new() else { return };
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

/// The close button: the window hidden, a film paused (its place kept).
pub fn hide(app: &Rc<App>) {
    // In picture in picture the film goes on in its corner.
    if !crate::pip::active() {
        crate::player::before_hide(app);
        if crate::player::playing(app) {
            crate::player::pause(app);
        }
    }
    HIDDEN.store(true, Ordering::Relaxed);
    crate::eco::apply(app);
}

/// ⌘Q: the place kept, the app ends.
pub fn quit(app: &Rc<App>) {
    crate::player::before_hide(app);
    let _ = slint::quit_event_loop();
}

/// Quiet updates are Windows' only.
pub fn restart_if_idle(_app: &Rc<App>, _just_started: bool) {}
