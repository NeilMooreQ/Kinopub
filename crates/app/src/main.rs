//! Kinopub: kino.pub for Windows and macOS, in the manner of the Apple TV app.
//! What differs per system lives in `chrome`, `tray`, `shell`, `sound` (the
//! macOS ones under `mac/`), the rest is shared.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bg;
mod checks;
#[cfg_attr(target_os = "macos", path = "mac/chrome.rs")]
mod chrome;
mod detail;
mod eco;
mod downloads;
mod extras;
mod gl;
mod home;
mod images;
mod library_sync;
mod lists;
mod login;
mod mpv;
mod nav;
#[cfg(target_os = "macos")]
#[path = "mac/stage.rs"]
mod stage;
#[cfg(target_os = "macos")]
#[path = "mac/floating.rs"]
mod floating;
#[cfg(target_os = "macos")]
#[path = "mac/menu.rs"]
mod menu;
#[cfg_attr(target_os = "macos", path = "mac/pip.rs")]
mod pip;
mod relay;
mod player;
mod search;
mod update;
mod settings;
#[cfg_attr(target_os = "macos", path = "mac/shell.rs")]
mod shell;
#[cfg_attr(target_os = "macos", path = "mac/sound.rs")]
mod sound;
#[cfg_attr(target_os = "macos", path = "mac/tray.rs")]
mod tray;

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
    pub nav: nav::State,
    pub search: RefCell<search::State>,
    pub lists: RefCell<lists::State>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// The app, on the UI thread (for work that comes back from a worker).
pub fn with_app_ret<T>(f: impl FnOnce(&Rc<App>) -> T) -> Option<T> {
    APP.with(|a| a.borrow().clone()).map(|app| f(&app))
}

pub fn with_app(f: impl FnOnce(&Rc<App>)) {
    if let Some(app) = APP.with(|a| a.borrow().clone()) {
        f(&app);
    }
}

/// A picture from `url`, at most `width` px wide (see `images`), handed to
/// `put` on the UI thread once it is there; nothing on a failure.
pub fn picture(app: &Rc<App>, url: &str, width: u32, put: impl FnOnce(&Rc<App>, AppWindow, slint::Image) + Send + 'static) {
    let weak = app.ui.clone();
    app.images.load(url, width, move |px| on_ui(&weak, move |ui| with_app(|app| put(app, ui, slint::Image::from_rgba8(px)))));
}

thread_local! {
    /// The pointer over the main window, logical px (NaN: not known yet).
    static POINTER: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((f32::NAN, f32::NAN)) };
    /// The window's pointer is in sight.
    static POINTER_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The main window's mouse (its moves, buttons and wheel, from winit's own
/// events, before the page's): any of it brings the player's controls and
/// the pointer back — also over the buttons, the bar, the volume, a menu,
/// where the picture's own area hears no move.
pub fn window_input(event: &slint::winit_030::winit::event::WindowEvent, scale: f32) {
    use slint::winit_030::winit::event::WindowEvent;
    let moved = match event {
        WindowEvent::CursorMoved { position, .. } => {
            let at = (position.x as f32 / scale, position.y as f32 / scale);
            POINTER.with(|p| p.replace(at)) != at
        }
        WindowEvent::MouseWheel { .. } | WindowEvent::MouseInput { .. } => true,
        _ => false,
    };
    if moved {
        mouse_activity();
    }
}

/// The pointer over the window's own edges or its buttons (Windows tells
/// these apart from the page: neither the page nor winit hears them), at
/// (x, y) logical px of the window.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn frame_mouse_moved(x: f32, y: f32) {
    if POINTER.with(|p| p.replace((x, y))) != (x, y) {
        mouse_activity();
    }
}

/// The mouse did something over the window: the player's controls back
/// (and the pointer); off the player, the pointer in sight.
fn mouse_activity() {
    with_app(|app| {
        let Some(ui) = app.ui.upgrade() else { return };
        if ui.get_screen() == 3 {
            ui.set_player_wake(ui.get_player_wake().wrapping_add(1));
        } else {
            // Off the player the pointer is never hidden.
            pointer_shown(app, true, 0., 0.);
        }
    });
}

/// The controls came or went (`shown`), the video at `top`, `height` in
/// the window (logical px): the window's pointer hidden only while a video
/// is watched here — the player open, the video not in picture in picture,
/// no error — and only over the video (not over the page under it, scrolled
/// to). Anywhere else, and on any other screen, in sight. (The page's own
/// «no pointer» over the picture is applied only as the pointer moves: left
/// still, it stayed in sight; the window's is applied at once.)
fn pointer_shown(app: &Rc<App>, shown: bool, top: f32, height: f32) {
    use slint::winit_030::WinitWindowAccessor;
    let Some(ui) = app.ui.upgrade() else { return };
    let (_, y) = POINTER.with(|p| p.get());
    let watching = ui.get_screen() == 3 && !ui.get_pip_native() && ui.get_player_error().is_empty();
    let over = y.is_finite() && y >= top && y < top + height;
    let visible = shown || !watching || !over;
    // (winit counts the hides on macOS: each change once.)
    if POINTER_SHOWN.with(|s| s.replace(visible)) == visible {
        return;
    }
    ui.window().with_winit_window(|w| w.set_cursor_visible(visible));
}

/// A line at the bottom of the window for a moment.
pub fn toast(app: &Rc<App>, text: &str) {
    if let Some(ui) = app.ui.upgrade() {
        ui.set_toast(text.into());
        ui.set_toast_tick(ui.get_toast_tick().wrapping_add(1));
    }
}

/// How long the start takes, step by step: `start.log` in the data folder
/// (the last start only; KINOPUB_TIMING=<file> appends elsewhere instead).
pub fn timing(step: &str) {
    use std::{io::Write, sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    let first = START.get().is_none();
    let start = *START.get_or_init(Instant::now);
    let (path, fresh) = match std::env::var_os("KINOPUB_TIMING") {
        Some(p) => (std::path::PathBuf::from(p), false),
        None => (data_dir().join("start.log"), first),
    };
    let mut o = std::fs::OpenOptions::new();
    o.create(true);
    if fresh {
        o.write(true).truncate(true);
    } else {
        o.append(true);
    }
    if let Ok(mut f) = o.open(path) {
        let _ = writeln!(f, "{:>6} ms  {step}", start.elapsed().as_millis());
    }
}

/// Set while the app runs: left behind by a crash, it asks for the
/// library's whole-file check on the next start.
fn running_mark() -> std::path::PathBuf {
    data_dir().join("running")
}

/// The window's callbacks to the pages and the player.
fn wire(ui: &AppWindow, app: &Rc<App>) {
    // A callback of the window with the app in hand.
    macro_rules! on {
        ($app:ident, $set:ident, || $body:expr) => {{
            let $app = $app.clone();
            ui.$set(move || $body);
        }};
        ($app:ident, $set:ident, |$($arg:ident),*| $body:expr) => {{
            let $app = $app.clone();
            ui.$set(move |$($arg),*| $body);
        }};
    }
    on!(app, on_login_retry, || login::start(&app));
    on!(app, on_home_retry, || home::load(&app));
    on!(app, on_open_item, |id| {
        // Out of the search's results: the words are worth keeping.
        search::remember(&app);
        detail::open(&app, i64::from(id))
    });
    on!(app, on_detail_back, || nav::back(&app));
    on!(app, on_detail_retry, || detail::retry(&app));
    on!(app, on_pick_season, |i| detail::pick_season(&app, i));
    on!(app, on_mark_episode, |s, e, w| detail::mark(&app, Some(s), Some(e), w));
    on!(app, on_mark_season, |s, w| detail::mark(&app, Some(s), None, w));
    on!(app, on_mark_film, |w| detail::mark(&app, None, None, w));
    on!(app, on_download_episode, |s, e| detail::download(&app, Some(s), Some(e), false));
    on!(app, on_download_season, |s| detail::download(&app, Some(s), None, false));
    on!(app, on_download_film, || detail::download(&app, None, None, false));
    on!(app, on_download_next, || detail::download(&app, None, None, true));
    on!(app, on_detail_save, || detail::save(&app));
    // The own lists: «В список» on a title's page, the rows on «Моё», a
    // list's page, a card's menu, the name sheet, the question.
    on!(app, on_detail_lists, || lists::picker(&app));
    on!(app, on_detail_save_in, |i| lists::pick(&app, i));
    on!(app, on_detail_save_new, |t| lists::pick_new(&app, &t));
    on!(app, on_list_open, |id| lists::open_text(&app, &id));
    on!(app, on_list_new, || lists::new_list(&app, None));
    on!(app, on_list_action, |id| lists::note_action(&app, &id));
    on!(app, on_list_toggle, |on| lists::toggle_watched(&app, on));
    on!(app, on_list_random, || lists::random(&app));
    on!(app, on_list_rename, || lists::rename(&app));
    on!(app, on_list_delete, || lists::ask_delete(&app));
    on!(app, on_name_done, |t| lists::named(&app, &t));
    on!(app, on_name_cancel, || lists::unnamed(&app));
    on!(app, on_confirm_done, || lists::delete(&app));
    on!(app, on_confirm_cancel, || lists::keep(&app));
    on!(app, on_card_menu, |id, x, y, list| lists::menu(&app, i64::from(id), x, y, &list));
    on!(app, on_card_menu_pick, |i| lists::picked(&app, i));
    on!(app, on_detail_play, || detail::play(&app, detail::Want::Next));
    on!(app, on_detail_play_random, || detail::play(&app, detail::Want::Random));
    on!(app, on_play_episode, |s, e| detail::play(&app, detail::Want::Episode(s, e)));
    // The banner's «Смотреть»: the title's page, where play knows where to go on.
    on!(app, on_play_item, |id| detail::open(&app, i64::from(id)));
    on!(app, on_pick_tab, |i| home::pick_tab(&app, i.max(0) as usize));
    on!(app, on_search, |t| search::edited(&app, &t));
    on!(app, on_search_accepted, || search::remember(&app));
    on!(app, on_search_recent_pick, |t| search::pick_recent(&app, &t));
    on!(app, on_search_recent_clear, || search::clear_recent(&app));
    on!(app, on_login_copy, || login::copy_code(&app));
    on!(app, on_login_open, || login::open_link(&app));
    on!(app, on_player_toggle_pause, || player::toggle_pause(&app));
    on!(app, on_player_close, || player::close(&app));
    on!(app, on_player_retry, || player::retry(&app));
    on!(app, on_player_next, || player::next(&app));
    on!(app, on_player_toggle_fullscreen, || player::toggle_fullscreen(&app));
    on!(app, on_pip_toggle, || pip::toggle(&app));
    on!(app, on_nav_back, || nav::back(&app));
    on!(app, on_player_frame, |d| player::frame(&app, d));
    on!(app, on_nav_forward, || nav::forward(&app));
    on!(app, on_search_filter, || search::filtered(&app));
    on!(app, on_card_hover, |id, on| player::card_hover(&app, id, on));
    on!(app, on_tall_shown, |n, on| player::tall_shown(&app, n, on));
    on!(app, on_pip_dropped, || pip::dropped(&app));
    on!(app, on_pip_untuck, || pip::untuck(&app));
    on!(app, on_pip_drag, |dx, dy| pip::drag(&app, dx, dy));
    on!(app, on_player_seek, |t| player::seek(&app, t));
    on!(app, on_player_step, |d| player::step(&app, d));
    on!(app, on_player_volume, |v| player::volume(&app, v));
    on!(app, on_player_pick_audio, |i| player::pick_audio(&app, i));
    on!(app, on_player_pick_sub, |i| player::pick_sub(&app, i));
    on!(app, on_player_pick_quality, |i| player::pick_quality(&app, i));
    on!(app, on_player_pick_speed, |i| player::pick_speed(&app, i));
    on!(app, on_player_pick_output, |i| player::pick_output(&app, i));
    on!(app, on_pointer_shown, |on, top, height| pointer_shown(&app, on, top, height));
    on!(app, on_player_hold_fast, |on| player::hold_fast(&app, on));
    on!(app, on_player_set_volume, |v| player::set_volume(&app, v));
    on!(app, on_player_toggle_mute, || player::toggle_mute(&app));
    on!(app, on_trailer_mute, || player::trailer_mute(&app));
    on!(app, on_hero_shown, |id| player::hero_shown(&app, id));
    on!(app, on_hero_hidden, || player::hero_hidden(&app));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    timing("start");
    // --after <pid>: started by a quiet update; the old copy ends first.
    let args: Vec<String> = std::env::args().collect();
    if let Some(pid) = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        wait_for(pid);
    }
    let start_hidden = args.iter().any(|a| a == "--hidden");
    // macOS: the title bar see-through, the pages under it, the system's own
    // buttons over their top left corner.
    #[cfg(target_os = "macos")]
    chrome::select_backend()?;
    if !only_copy() {
        return Ok(());
    }
    update::guard();
    let client = Arc::new(Client::new(Box::new(CredentialStore::default()))?.with_cache(data_dir().join("api")));
    client.set_via(relay::via());
    timing("client");
    // Checked (and rebuilt when damaged) after a run that did not end well,
    // or when the last run's look found damage.
    let damaged = data_dir().join("library.damaged");
    let unclean = running_mark().exists() || damaged.exists();
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(running_mark(), b"");
    let library = Arc::new(Library::open_checked(&data_dir().join("library.db"), unclean)?);
    let _ = std::fs::remove_file(&damaged);
    timing("library");
    // In the background, a while after the start: the IMDb index (once), and
    // a look at the file (damage is mended at the next start).
    {
        let lib = library.clone();
        let _ = std::thread::Builder::new().name("library check".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(20));
            lib.index_imdb();
            std::thread::sleep(std::time::Duration::from_secs(40));
            if !Library::check_file(&data_dir().join("library.db")) {
                eprintln!("library: damaged; mended at the next start");
                let _ = std::fs::write(data_dir().join("library.damaged"), b"");
            }
        });
    }
    let ui = AppWindow::new()?;
    ui.set_mac(cfg!(target_os = "macos"));
    #[cfg(target_os = "macos")]
    {
        let menus = ui.global::<Menus>();
        menus.set_native(true);
        menus.on_pop(|entries, x, y| menu::pop(&slint::Model::iter(&entries).collect::<Vec<_>>(), x, y, false));
        let ticked = |lines: slint::ModelRc<slint::SharedString>, on: i32| -> Vec<MenuEntry> {
            slint::Model::iter(&lines)
                .enumerate()
                .map(|(i, label)| MenuEntry { label, symbol: Default::default(), checked: i as i32 == on })
                .collect()
        };
        menus.on_choose(move |lines, on, x, y| menu::pop(&ticked(lines, on), x, y, true));
        menus.on_drop(move |lines, on, x, y| menu::pop(&ticked(lines, on), x, y, false));
    }
    timing("window built");
    tray::install(start_hidden);
    // The close button (and Alt+F4): into the tray; «Выход» there ends it.
    ui.window().on_close_requested(|| {
        with_app(tray::hide);
        slint::CloseRequestResponse::HideWindow
    });
    extras::set_client(client.clone());
    let app = Rc::new(App {
        ui: ui.as_weak(),
        client,
        library,
        images: images::Loader::new(6),
        home: Default::default(),
        detail: Default::default(),
        player: Default::default(),
        pip: Default::default(),
        nav: Default::default(),
        search: Default::default(),
        lists: Default::default(),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    // Pictures for this screen's scale (the window's own once it is up).
    app.images.set_scale(chrome::system_scale());
    wire(&ui, &app);
    settings::wire(&ui, &app);
    relay::wire(&ui, &app);
    // KINOPUB_RELAY=1: the «Мой сервер» sheet open (checks).
    if std::env::var_os("KINOPUB_RELAY").is_some() {
        relay::open(&app);
    }
    update::start();
    player::attach(&ui);
    if app.client.logged_in() {
        let client = app.client.clone();
        bg::run(move || login::register(&client));
        library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
        home::load(&app);
        timing("home loaded");
        search::load_recent(&app);
        checks::start(&app, &ui);
    } else {
        login::start(&app);
    }
    // KINOPUB_FULL=1: full screen after 4 s; =back: and out of it after 8 s
    // (checks).
    if let Ok(v) = std::env::var("KINOPUB_FULL") {
        slint::Timer::single_shot(std::time::Duration::from_secs(4), || with_app(player::toggle_fullscreen));
        if v == "back" {
            slint::Timer::single_shot(std::time::Duration::from_secs(8), || with_app(player::toggle_fullscreen));
        }
    }
    // KINOPUB_SIZE=<w>x<h>: the window's size, logical px (checks).
    if let Some((w, h)) = std::env::var("KINOPUB_SIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
    }) {
        ui.window().set_size(slint::LogicalSize::new(w, h));
    }
    // No title bar: the window's buttons over the page, once it is up.
    {
        let weak = ui.as_weak();
        let t = Box::leak(Box::new(slint::Timer::default()));
        let timer: &'static slint::Timer = t;
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(30), move || {
            if let Some(ui) = weak.upgrade()
                && chrome::install(ui.window())
            {
                timer.stop();
                with_app(|app| app.images.set_scale(chrome::system_scale().max(ui.window().scale_factor())));
                // In the middle of the screen (unless a check placed it).
                if std::env::var_os("KINOPUB_SIZE").is_none() {
                    chrome::centre();
                }
            }
        });
        // A press drags; a second one within 400 ms maximizes (or back).
        let weak = ui.as_weak();
        let last = std::cell::Cell::new(None::<std::time::Instant>);
        ui.on_bar_pressed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let double = last.get().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400));
            last.set(Some(std::time::Instant::now()));
            if double {
                last.set(None);
                chrome::toggle_maximized(ui.window());
            } else {
                chrome::drag(ui.window());
            }
        });
    }
    shot_later(&ui);
    // KINOPUB_TRACE: the UI thread's stalls over 50 ms.
    if kinopub_core::trace::on() {
        std::thread::spawn(|| loop {
            let sent = std::time::Instant::now();
            let (tx, rx) = std::sync::mpsc::channel();
            if slint::invoke_from_event_loop(move || {
                let _ = tx.send(());
            })
            .is_err()
            {
                return;
            }
            let _ = rx.recv();
            let took = sent.elapsed();
            if took >= std::time::Duration::from_millis(50) {
                kinopub_core::trace::note("UI STALL", took);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        });
    }
    timing("event loop");
    // libmpv once the window is up (not on the UI thread at the first trailer).
    slint::Timer::single_shot(std::time::Duration::from_millis(1500), player::warm_up);
    if !start_hidden {
        ui.show()?;
    }
    // Runs on with the window hidden in the tray, until «Выход».
    slint::run_event_loop_until_quit()?;
    let _ = std::fs::remove_file(running_mark());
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

/// What the app keeps (answers, posters): %LOCALAPPDATA%\Kinopub, on macOS
/// ~/Library/Application Support/Kinopub; KINOPUB_DATA=<dir> for checks
/// beside the viewer's own copy.
pub fn data_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("KINOPUB_DATA") {
        return d.into();
    }
    kinopub_core::data_dir()
}

/// One copy per data folder (two would write one library at once). On
/// macOS: a lock on a file there, held for the run (a second start of the
/// .app is the system's reopen, which brings the window up: `tray`).
#[cfg(target_os = "macos")]
fn only_copy() -> bool {
    use std::os::fd::IntoRawFd;
    let _ = std::fs::create_dir_all(data_dir());
    let Ok(f) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data_dir().join("lock")) else { return true };
    // SAFETY: a descriptor of our own, kept open (and locked) for the run.
    unsafe { libc::flock(f.into_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Waits (up to 15 s) for the process `pid` to end.
#[cfg(target_os = "macos")]
fn wait_for(pid: u32) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
    // SAFETY: signal 0 only asks whether the process is there.
    while std::time::Instant::now() < until && unsafe { libc::kill(pid as i32, 0) } == 0 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// One copy per data folder (two would write one library at once): a
/// second start brings the first one's window up and leaves.
#[cfg(windows)]
fn only_copy() -> bool {
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW},
    };
    let name: Vec<u16> = format!("Local\\Kinopub-{:x}", kinopub_core::cache::fnv(&data_dir().to_string_lossy()))
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: a named mutex kept for the process's life; a message to the
    // first copy's tray window (found by its class, per data folder).
    unsafe {
        let m = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if !m.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let class = tray::class_name();
        let w = FindWindowW(class.as_ptr(), std::ptr::null());
        if !w.is_null() {
            // It may take the foreground (Windows lets only the active app).
            let mut pid = 0u32;
            GetWindowThreadProcessId(w, &mut pid);
            AllowSetForegroundWindow(pid);
            PostMessageW(w, tray::WM_SHOW, 0, 0);
        }
    }
    false
}

/// Waits (up to 15 s) for the process `pid` to end.
#[cfg(windows)]
fn wait_for(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // SAFETY: a handle opened, waited on and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

/// Runs `f` with the window on the UI thread, from any thread.
pub fn on_ui(ui: &slint::Weak<AppWindow>, f: impl FnOnce(AppWindow) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(f);
}
