//! Kinopub: kino.pub for Windows, in the manner of the Apple TV app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod detail;
mod downloads;
mod extras;
mod gl;
mod home;
mod images;
mod library_sync;
mod login;
mod mpv;
mod pip;
mod player;
mod search;
mod settings;

use kinopub_core::{Client, library::Library, store::CredentialStore};
use std::{cell::RefCell, rc::Rc, sync::Arc};

slint::include_modules!();

/// What every screen needs; lives on the UI thread.
pub struct App {
    pub ui: slint::Weak<AppWindow>,
    pub client: Arc<Client>,
    /// The catalog and the viewer's own, on this computer.
    pub library: Arc<Library>,
    pub images: images::Loader,
    pub home: RefCell<home::Models>,
    pub detail: RefCell<detail::State>,
    pub player: player::State,
    pub pip: pip::State,
    pub search: RefCell<search::State>,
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
    let client = Arc::new(Client::new(Box::new(CredentialStore::default()))?.with_cache(data_dir().join("api")));
    let library = Arc::new(Library::open(&data_dir().join("library.db"))?);
    let ui = AppWindow::new()?;
    let app = Rc::new(App { ui: ui.as_weak(), client, library, images: images::Loader::new(6), home: Default::default(), detail: Default::default(), player: Default::default(), pip: Default::default(), search: Default::default() });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    {
        let app = app.clone();
        ui.on_login_retry(move || login::start(&app));
    }
    {
        let app = app.clone();
        ui.on_home_retry(move || home::load(&app));
    }
    {
        let app = app.clone();
        ui.on_open_item(move |id| detail::open(&app, i64::from(id)));
    }
    {
        let app = app.clone();
        ui.on_detail_back(move || detail::back(&app));
    }
    {
        let app = app.clone();
        ui.on_detail_retry(move || detail::retry(&app));
    }
    {
        let app = app.clone();
        ui.on_pick_season(move |i| detail::pick_season(&app, i));
    }
    {
        let app = app.clone();
        ui.on_detail_save(move || detail::save(&app));
    }
    {
        let app = app.clone();
        ui.on_detail_save_in(move |i| detail::save_in(&app, i));
    }
    {
        let app = app.clone();
        ui.on_detail_play(move || detail::play(&app, detail::Want::Next));
    }
    {
        let app = app.clone();
        ui.on_play_episode(move |s, e| detail::play(&app, detail::Want::Episode(s, e)));
    }
    // The banner's «Смотреть»: the title's page, where play knows where to go on.
    {
        let app = app.clone();
        ui.on_play_item(move |id| detail::open(&app, i64::from(id)));
    }
    macro_rules! wire {
        ($set:ident, $f:path) => {{
            let app = app.clone();
            ui.$set(move || $f(&app));
        }};
        ($set:ident, $f:path, $arg:ident) => {{
            let app = app.clone();
            ui.$set(move |$arg| $f(&app, $arg));
        }};
    }
    {
        let app = app.clone();
        ui.on_pick_tab(move |i| home::pick_tab(&app, i.max(0) as usize));
    }
    {
        let app = app.clone();
        ui.on_search(move |t| search::edited(&app, &t));
    }
    wire!(on_player_toggle_pause, player::toggle_pause);
    wire!(on_player_close, player::close);
    wire!(on_player_next, player::next);
    wire!(on_player_toggle_fullscreen, player::toggle_fullscreen);
    wire!(on_pip_toggle, pip::toggle);
    {
        let app = app.clone();
        ui.on_card_hover(move |id, on| player::card_hover(&app, id, on));
    }
    wire!(on_pip_dropped, pip::dropped);
    {
        let app = app.clone();
        ui.on_pip_drag(move |dx, dy| pip::drag(&app, dx, dy));
    }
    wire!(on_player_seek, player::seek, t);
    wire!(on_player_step, player::step, d);
    wire!(on_player_volume, player::volume, v);
    wire!(on_player_pick_audio, player::pick_audio, i);
    wire!(on_player_pick_sub, player::pick_sub, i);
    wire!(on_player_pick_quality, player::pick_quality, i);
    wire!(on_player_pick_speed, player::pick_speed, i);
    wire!(on_player_set_volume, player::set_volume, v);
    wire!(on_player_toggle_mute, player::toggle_mute);
    wire!(on_trailer_mute, player::trailer_mute);
    wire!(on_hero_shown, player::hero_shown, id);
    wire!(on_hero_hidden, player::hero_hidden);
    settings::wire(&ui, &app);
    player::attach(&ui);
    if app.client.logged_in() {
        library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
        home::load(&app);
        // KINOPUB_TAB=<n>, KINOPUB_QUERY=<text>: a tab, a search (checks).
        if let Some(tab) = std::env::var("KINOPUB_TAB").ok().and_then(|s| s.parse::<usize>().ok()) {
            home::pick_tab(&app, tab);
        }
        if let Ok(q) = std::env::var("KINOPUB_QUERY") {
            home::pick_tab(&app, home::SEARCH);
            ui.set_query(q.as_str().into());
            search::edited(&app, &q);
        }
        // KINOPUB_OPEN=<id>: straight to a title (for checks).
        if let Some(id) = std::env::var("KINOPUB_OPEN").ok().and_then(|s| s.parse().ok()) {
            detail::open(&app, id);
        }
    } else {
        login::start(&app);
    }
    // KINOPUB_SIZE=<w>x<h>: the window's size, logical px (checks).
    if let Some((w, h)) = std::env::var("KINOPUB_SIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
    }) {
        ui.window().set_size(slint::LogicalSize::new(w, h));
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
            if ui.get_screen() >= 2 {
                ui.set_detail_scroll(-scroll);
            } else {
                ui.set_home_scroll(-scroll);
            }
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
    // The player: the frame as drawn, paused so the controls show.
    if ui.get_screen() == 3 {
        ui.invoke_player_toggle_pause();
        let (weak, path) = (ui.as_weak(), path.to_owned());
        slint::Timer::single_shot(std::time::Duration::from_millis(1200), move || {
            if let Some(ui) = weak.upgrade() {
                player::shot_frame(&ui, &path);
            }
        });
        return;
    }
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

/// %LOCALAPPDATA%\Kinopub: what the app keeps (answers, posters).
pub fn data_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, std::path::PathBuf::from).join("Kinopub")
}

/// Runs `f` with the window on the UI thread, from any thread.
pub fn on_ui(ui: &slint::Weak<AppWindow>, f: impl FnOnce(AppWindow) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(f);
}
