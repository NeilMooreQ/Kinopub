//! The app's settings (%LOCALAPPDATA%\Kinopub\settings.json) and the
//! «Настройки» screen.
use crate::{App, AppWindow};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, rc::Rc, sync::RwLock};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Nothing about what is watched goes to kino.pub: progress, watched
    /// marks and bookmarks stay on this computer; kino.pub is asked only
    /// for what cannot come from elsewhere (lists, streams).
    pub anonymous: bool,
    /// Pictures, cast and facts from open databases by the IMDb id
    /// (Cinemeta, Wikidata).
    pub extras: bool,
    /// Trailers behind the banners.
    pub trailers: bool,
    /// What plays and the next episode saved on disk (kept between runs;
    /// see `downloads`), mpv reading ahead meanwhile.
    pub preload: bool,
    /// Where the read-ahead goes, and how much it may take, GB.
    pub preload_dir: String,
    pub preload_gb: f32,
    /// Through the own relay (`relay`) instead of kino.pub itself: who, by
    /// nickname and key.
    pub server_on: bool,
    pub server_nick: String,
    pub server_key: String,
    /// Picture in picture as it last rested: its middle on the screens (px)
    /// and its width (logical px); `pip_set`: it has rested somewhere.
    pub pip_set: bool,
    pub pip_x: i32,
    pub pip_y: i32,
    pub pip_w: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            anonymous: true,
            extras: true,
            trailers: true,
            preload: true,
            preload_dir: default_preload_dir().to_string_lossy().into_owned(),
            preload_gb: 4.,
            server_on: false,
            server_nick: String::new(),
            server_key: String::new(),
            pip_set: false,
            pip_x: 0,
            pip_y: 0,
            pip_w: 0.,
        }
    }
}

pub fn default_preload_dir() -> PathBuf {
    crate::data_dir().join("preload")
}

static SETTINGS: RwLock<Option<std::sync::Arc<Settings>>> = RwLock::new(None);

fn file() -> PathBuf {
    crate::data_dir().join("settings.json")
}

/// The settings now (read once from disk; shared, not copied).
pub fn get() -> std::sync::Arc<Settings> {
    if let Some(s) = SETTINGS.read().unwrap().clone() {
        return s;
    }
    let s: Settings = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let s = std::sync::Arc::new(s);
    *SETTINGS.write().unwrap() = Some(s.clone());
    s
}

/// A copy to change and `set`.
pub fn copy() -> Settings {
    (*get()).clone()
}

pub fn set(s: Settings) {
    if let Ok(json) = serde_json::to_vec_pretty(&s) {
        let _ = std::fs::create_dir_all(crate::data_dir());
        kinopub_core::cache::write_whole(&file(), &json);
    }
    *SETTINGS.write().unwrap() = Some(std::sync::Arc::new(s));
}

/// Nothing about what is watched goes to kino.pub: the setting, and always
/// through the household server (it keeps each person's own instead).
pub fn anonymous() -> bool {
    get().anonymous || crate::relay::via().is_some()
}

/// The screen's switches from the settings.
pub fn show(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let s = get();
    ui.set_set_anonymous(s.anonymous);
    ui.set_set_extras(s.extras);
    ui.set_set_trailers(s.trailers);
    ui.set_set_preload(s.preload);
    ui.set_set_preload_dir(s.preload_dir.as_str().into());
    ui.set_set_preload_gb(s.preload_gb);
    ui.set_set_library(library_line(app).into());
    ui.set_set_version(crate::update::line().into());
}

fn library_line(app: &Rc<App>) -> String {
    let n = app.library.count();
    let pending = app.library.pending(1000).len();
    let total = app.library.meta(kinopub_core::sync::TOTAL).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let mut s = if total > n {
        format!("{} из {} {} на этом компьютере", crate::library_sync::fmt(n), crate::library_sync::fmt(total), crate::library_sync::titles(total))
    } else {
        format!("{} {} на этом компьютере", crate::library_sync::fmt(n), crate::library_sync::titles(n))
    };
    if pending > 0 {
        let words = crate::library_sync::plural(pending as i64, "действие ждёт", "действия ждут", "действий ждут");
        s += &format!(" · {pending} {words} отправки");
    }
    s
}

pub fn open(app: &Rc<App>) {
    crate::player::stop_trailer(app);
    show(app);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_settings_open(true);
    }
}

pub fn close(app: &Rc<App>) {
    if let Some(ui) = app.ui.upgrade() {
        ui.set_settings_open(false);
    }
}

/// A switch flipped: `name` as in the UI.
pub fn flag(app: &Rc<App>, name: &str, on: bool) {
    let mut s = copy();
    match name {
        "anonymous" => s.anonymous = on,
        "extras" => s.extras = on,
        "trailers" => s.trailers = on,
        "preload" => s.preload = on,
        _ => return,
    }
    set(s);
    if name == "trailers" && !on {
        crate::player::stop_trailer(app);
    }
    // Back from anonymous: what waits goes out now.
    if name == "anonymous" && !on {
        crate::library_sync::outbox();
    }
    show(app);
}

pub fn preload_gb(app: &Rc<App>, gb: f32) {
    let mut s = copy();
    s.preload_gb = (gb * 2.).round() / 2.;
    set(s);
    show(app);
}

/// The read-ahead folder: what the viewer typed (made if missing), or the
/// default back with an empty field.
pub fn preload_dir(app: &Rc<App>, dir: &str) {
    let mut s = copy();
    let dir = dir.trim();
    s.preload_dir = if dir.is_empty() { default_preload_dir().to_string_lossy().into_owned() } else { dir.to_string() };
    let ok = std::fs::create_dir_all(&s.preload_dir).is_ok();
    if let Some(ui) = app.ui.upgrade() {
        ui.set_set_note(if ok { "".into() } else { "Папку не удалось создать: проверьте путь".into() });
    }
    if ok {
        set(s);
    }
    show(app);
}

/// The answers, the posters and the read-ahead removed (the library and
/// what is the viewer's own stay).
pub fn clear_caches(app: &Rc<App>) {
    let dirs = [crate::data_dir().join("api"), crate::data_dir().join("images"), PathBuf::from(&get().preload_dir), crate::downloads::dir()];
    let mut freed = 0;
    for d in &dirs {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let size = e.metadata().map_or(0, |m| m.len());
                if e.path().is_file() && std::fs::remove_file(e.path()).is_ok() {
                    freed += size;
                }
            }
        }
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.set_set_note(format!("Освобождено {:.1} ГБ", freed as f64 / (1u64 << 30) as f64).into());
    }
}

pub fn sync_now(app: &Rc<App>) {
    crate::library_sync::now();
    if let Some(ui) = app.ui.upgrade() {
        ui.set_set_note("Библиотека обновляется…".into());
    }
}

pub fn logout(app: &Rc<App>) {
    // Through the relay: off it (this computer's own login, if any, stays).
    if app.client.via().is_some() {
        crate::relay::forget(app);
        close(app);
        if !app.client.logged_in() {
            crate::login::start(app);
        }
        return;
    }
    let _ = app.client.logout();
    close(app);
    crate::login::start(app);
}

/// The screen's callbacks.
pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    let a = app.clone();
    ui.on_open_settings(move || open(&a));
    let a = app.clone();
    ui.on_settings_close(move || close(&a));
    let a = app.clone();
    ui.on_settings_flag(move |name, on| flag(&a, &name, on));
    let a = app.clone();
    ui.on_settings_preload_gb(move |gb| preload_gb(&a, gb));
    let a = app.clone();
    ui.on_settings_preload_dir(move |d| preload_dir(&a, &d));
    let a = app.clone();
    ui.on_settings_clear(move || clear_caches(&a));
    let a = app.clone();
    ui.on_settings_sync(move || sync_now(&a));
    let a = app.clone();
    ui.on_settings_logout(move || logout(&a));
}
