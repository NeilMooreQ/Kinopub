//! The sparing mode: nobody looks at the pages (the window is not the one in
//! use, minimized or in the tray) or a film plays (picture in picture too).
//! Then no trailers, the banner does not turn, the catalog waits and the
//! household server is asked less often. What a film needs goes on: its
//! read-ahead, the downloads, the next episode made ready, its place kept.
use crate::App;
use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

/// The window is the one in use (Windows' active window).
static ACTIVE: AtomicBool = AtomicBool::new(true);
/// A film is open in the player.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Sparing now (any thread).
pub fn on() -> bool {
    !ACTIVE.load(Ordering::Relaxed) || WATCHING.load(Ordering::Relaxed) || crate::tray::hidden()
}

/// A film is open in the player (any thread).
pub fn watching() -> bool {
    WATCHING.load(Ordering::Relaxed)
}

/// The window became the one in use, or stopped being it (its own
/// procedure tells; Slint is not entered from inside it).
pub fn active(yes: bool) {
    if ACTIVE.swap(yes, Ordering::Relaxed) != yes {
        slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(apply));
    }
}

/// A film opened in the player, or closed.
pub fn watch(app: &Rc<App>, yes: bool) {
    WATCHING.store(yes, Ordering::Relaxed);
    crate::player::awake(app);
    apply(app);
}

/// The mode to the pages; a trailer rests while nobody looks and goes on
/// after; the catalog's round held back starts.
pub fn apply(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let on = on();
    if ui.get_eco() == on {
        return;
    }
    ui.set_eco(on);
    crate::player::trailer_rest(app, on);
    if !on {
        crate::library_sync::awake();
    }
}
