//! Kinopub: kino.pub for Windows, in the manner of the Apple TV app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bg;
mod chrome;
mod detail;
mod downloads;
mod extras;
mod gl;
mod home;
mod images;
mod library_sync;
mod login;
mod mpv;
mod nav;
mod pip;
mod relay;
mod player;
mod search;
mod update;
mod settings;
mod together;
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    timing("start");
    // --after <pid>: started by a quiet update; the old copy ends first.
    let args: Vec<String> = std::env::args().collect();
    if let Some(pid) = args.iter().position(|a| a == "--after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        wait_for(pid);
    }
    let start_hidden = args.iter().any(|a| a == "--hidden");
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
    timing("window built");
    tray::install(start_hidden);
    // The close button (and Alt+F4): into the tray; «Выход» there ends it.
    ui.window().on_close_requested(|| {
        with_app(tray::hide);
        slint::CloseRequestResponse::HideWindow
    });
    extras::set_client(client.clone());
    let app = Rc::new(App { ui: ui.as_weak(), client, library, images: images::Loader::new(6), home: Default::default(), detail: Default::default(), player: Default::default(), pip: Default::default(), nav: Default::default(), search: Default::default() });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    // Pictures for this screen's scale (the window's own once it is up).
    app.images.set_scale(chrome::system_scale());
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
        ui.on_detail_back(move || nav::back(&app));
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
        ui.on_mark_episode(move |s, e, w| detail::mark(&app, Some(s), Some(e), w));
    }
    {
        let app = app.clone();
        ui.on_mark_season(move |s, w| detail::mark(&app, Some(s), None, w));
    }
    {
        let app = app.clone();
        ui.on_mark_film(move |w| detail::mark(&app, None, None, w));
    }
    {
        let app = app.clone();
        ui.on_download_episode(move |s, e| detail::download(&app, Some(s), Some(e), false));
    }
    {
        let app = app.clone();
        ui.on_download_season(move |s| detail::download(&app, Some(s), None, false));
    }
    {
        let app = app.clone();
        ui.on_download_film(move || detail::download(&app, None, None, false));
    }
    {
        let app = app.clone();
        ui.on_download_next(move || detail::download(&app, None, None, true));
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
    wire!(on_nav_back, nav::back);
    wire!(on_player_frame, player::frame, d);
    wire!(on_nav_forward, nav::forward);
    wire!(on_search_filter, search::filtered);
    {
        let app = app.clone();
        ui.on_card_hover(move |id, on| player::card_hover(&app, id, on));
    }
    {
        let app = app.clone();
        ui.on_tall_shown(move |n, on| player::tall_shown(&app, n, on));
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
    wire!(on_player_hold_fast, player::hold_fast, on);
    wire!(on_player_set_volume, player::set_volume, v);
    wire!(on_player_toggle_mute, player::toggle_mute);
    wire!(on_trailer_mute, player::trailer_mute);
    wire!(on_hero_shown, player::hero_shown, id);
    wire!(on_hero_hidden, player::hero_hidden);
    settings::wire(&ui, &app);
    relay::wire(&ui, &app);
    // KINOPUB_RELAY=1: the «Мой сервер» sheet open (checks).
    if std::env::var_os("KINOPUB_RELAY").is_some() {
        relay::open(&app);
    }
    together::wire(&ui, &app);
    together::start(&app);
    update::start();
    player::attach(&ui);
    if app.client.logged_in() {
        library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
        home::load(&app);
        timing("home loaded");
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
        // KINOPUB_OPEN_EACH=<step,step,…>, a step every 4 s (checks: what
        // stalls): a title's id, `tab:<n>`, `q:<text>` (a search), `back`;
        // `play` (where the viewer goes on), `quality:<i>` / `voice:<i>`
        // (picked from the player's menu), `pip`, `full`, `dl` (the season
        // shown, downloaded), `shot:<file.png>`; the window's rect goes to
        // the trace after each.
        if let Ok(list) = std::env::var("KINOPUB_OPEN_EACH") {
            let steps: Vec<String> = list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            for (i, step) in steps.into_iter().enumerate() {
                slint::Timer::single_shot(std::time::Duration::from_secs(4 * (i as u64 + 1)), move || {
                    kinopub_core::trace::note(&format!("-- {step}"), std::time::Duration::ZERO);
                    with_app(|app| {
                        let Some(ui) = app.ui.upgrade() else { return };
                        if let Some(n) = step.strip_prefix("tab:").and_then(|n| n.parse().ok()) {
                            home::pick_tab(app, n);
                        } else if let Some(q) = step.strip_prefix("q:") {
                            home::pick_tab(app, home::SEARCH);
                            ui.set_query(q.into());
                            search::edited(app, q);
                        } else if step == "back" {
                            detail::back(app);
                        } else if step == "play" {
                            detail::play(app, detail::Want::Next);
                        } else if let Some(list) = step.strip_prefix("quality:") {
                            // `quality:0+1+0`: picks in a row (a hasty viewer).
                            for i in list.split('+').filter_map(|n| n.parse().ok()) {
                                player::pick_quality(app, i);
                            }
                        } else if let Some(i) = step.strip_prefix("voice:").and_then(|n| n.parse().ok()) {
                            player::pick_audio(app, i);
                        } else if step == "pip" {
                            pip::toggle(app);
                        } else if let Some(r) = step.strip_prefix("stretch:") {
                            // `stretch:x/y/w/h`: as if the viewer resized the
                            // window to there by its edge.
                            let v: Vec<i32> = r.split('/').filter_map(|n| n.parse().ok()).collect();
                            if let [x, y, w, h] = v[..] {
                                chrome::resized_to(x, y, w, h);
                            }
                        } else if step == "full" {
                            player::toggle_fullscreen(app);
                        } else if step == "dl" {
                            detail::download_shown_season(app);
                        } else if let Some(path) = step.strip_prefix("shot:") {
                            player::shot_window(&ui, std::ffi::OsStr::new(path));
                        } else if let Ok(id) = step.parse() {
                            detail::open(app, id);
                        }
                        // Where the window is now (and in which mode).
                        let weak = ui.as_weak();
                        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
                            if let Some(ui) = weak.upgrade() {
                                let (p, s) = (ui.window().position(), ui.window().size());
                                let what = format!(
                                    "window {}x{} at {},{} pip {} full {} max {} · os {:?} client {:?}",
                                    s.width,
                                    s.height,
                                    p.x,
                                    p.y,
                                    ui.get_pip(),
                                    ui.get_player_fullscreen(),
                                    ui.window().is_maximized(),
                                    chrome::rect(),
                                    chrome::client()
                                );
                                kinopub_core::trace::note(&what, std::time::Duration::ZERO);
                            }
                        });
                    });
                });
            }
        }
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

/// %LOCALAPPDATA%\Kinopub: what the app keeps (answers, posters).
/// %LOCALAPPDATA%\Kinopub; KINOPUB_DATA=<dir> for checks beside the
/// viewer's own copy.
pub fn data_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("KINOPUB_DATA") {
        return d.into();
    }
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, std::path::PathBuf::from).join("Kinopub")
}

/// One copy per data folder (two would write one library at once): a
/// second start brings the first one's window up and leaves.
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
