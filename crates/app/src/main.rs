//! Kinopub: kino.pub for Windows, in the manner of the Apple TV app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod home;
mod images;
mod login;

use kinopub_core::{Client, store::CredentialStore};
use std::{cell::RefCell, rc::Rc, sync::Arc};

slint::include_modules!();

/// What every screen needs; lives on the UI thread.
pub struct App {
    pub ui: slint::Weak<AppWindow>,
    pub client: Arc<Client>,
    pub images: images::Loader,
    pub home: RefCell<home::Models>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// The app, on the UI thread (for work that comes back from a worker).
pub fn with_app(f: impl FnOnce(&Rc<App>)) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        f(&app);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Arc::new(Client::new(Box::new(CredentialStore::default()))?);
    let ui = AppWindow::new()?;
    let app = Rc::new(App { ui: ui.as_weak(), client, images: images::Loader::new(6), home: Default::default() });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    {
        let app = app.clone();
        ui.on_login_retry(move || login::start(&app));
    }
    {
        let app = app.clone();
        ui.on_home_retry(move || home::load(&app));
    }
    // The title's page and the player come with the next stages.
    ui.on_open_item(|id| eprintln!("open {id}"));
    ui.on_play_item(|id| eprintln!("play {id}"));
    if app.client.logged_in() {
        home::load(&app);
    } else {
        login::start(&app);
    }
    shot_later(&ui);
    ui.run()?;
    Ok(())
}

/// KINOPUB_SHOT=<file.png>: a picture of the window after
/// KINOPUB_SHOT_AFTER seconds (8 by default), then quit. For checking the
/// look without driving the desktop.
fn shot_later(ui: &AppWindow) {
    let Some(path) = std::env::var_os("KINOPUB_SHOT") else { return };
    let secs = std::env::var("KINOPUB_SHOT_AFTER").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    // KINOPUB_SHOT_SCROLL: how far down the page, px.
    let scroll: f32 = std::env::var("KINOPUB_SHOT_SCROLL").ok().and_then(|s| s.parse().ok()).unwrap_or(0.);
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_secs(secs), move || {
        let Some(ui) = weak.upgrade() else { return };
        if scroll > 0. {
            ui.set_home_scroll(-scroll);
            // A frame to draw the new place.
            let weak = ui.as_weak();
            let path = path.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(600), move || {
                if let Some(ui) = weak.upgrade() {
                    save(&ui, &path);
                }
            });
            return;
        }
        save(&ui, &path);
    });
}

fn save(ui: &AppWindow, path: &std::ffi::OsStr) {
    {
        match ui.window().take_snapshot() {
            Ok(px) => {
                let img = image::RgbaImage::from_raw(px.width(), px.height(), px.as_bytes().to_vec());
                if let Some(img) = img
                    && let Err(e) = img.save(&path)
                {
                    eprintln!("shot: {e}");
                }
            }
            Err(e) => eprintln!("shot: {e}"),
        }
        let _ = slint::quit_event_loop();
    }
}

/// Runs `f` with the window on the UI thread, from any thread.
pub fn on_ui(ui: &slint::Weak<AppWindow>, f: impl FnOnce(AppWindow) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(f);
}
