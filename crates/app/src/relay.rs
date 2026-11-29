//! The own relay (a hidden setting, Ctrl+Shift+K): the API through the
//! household's server, which holds the kino.pub login, instead of kino.pub
//! itself. A key the server knows (one for the household) and any name, only
//! a label. The video
//! still comes straight from kino.pub's CDN.
use crate::{App, AppWindow, on_ui, settings};
use kinopub_core::{Error, Via};
use std::rc::Rc;

/// The server (`KINOPUB_SERVER` overrides it, for checks).
const SERVER: &str = "http://95.111.255.44:7490";

/// The household server's address.
pub fn base() -> String {
    std::env::var("KINOPUB_SERVER").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| SERVER.into()).trim_end_matches('/').to_string()
}

fn make(nick: &str, key: &str) -> Via {
    Via { base: base(), nick: nick.trim().to_string(), key: key.trim().to_string() }
}

/// The relay from the settings, if on.
pub fn via() -> Option<Via> {
    let s = settings::get();
    (s.server_on && !s.server_key.trim().is_empty()).then(|| make(&s.server_nick, &s.server_key))
}

pub fn open(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let s = settings::get();
    ui.set_relay_on(s.server_on);
    ui.set_relay_nick(s.server_nick.as_str().into());
    ui.set_relay_key(s.server_key.as_str().into());
    ui.set_relay_status("".into());
    ui.set_relay_open(true);
}

/// Asks the server who this is (in the background).
pub fn check(app: &Rc<App>, nick: &str, key: &str) {
    let Some(ui) = app.ui.upgrade() else { return };
    if key.trim().is_empty() {
        ui.set_relay_status("Введите ключ".into());
        return;
    }
    ui.set_relay_status("Проверяем…".into());
    let (client, weak, via) = (app.client.clone(), app.ui.clone(), make(nick, key));
    std::thread::spawn(move || {
        let text = match client.ping(&via) {
            Ok(v) => {
                format!("Вы — {}", v["name"].as_str().unwrap_or("?"))
            }
            Err(Error::Status(401, _)) => "Ключ не подошёл".into(),
            Err(Error::Status(429, _)) => "Слишком много попыток: подождите 5 минут".into(),
            Err(Error::Status(s, _)) => format!("Сервер ответил {s}"),
            Err(_) => "Сервер недоступен".into(),
        };
        on_ui(&weak, move |ui| ui.set_relay_status(text.into()));
    });
}

/// «Готово»: saved, and the app goes through the relay (or kino.pub) now.
pub fn done(app: &Rc<App>, on: bool, nick: &str, key: &str) {
    let mut s = settings::copy();
    let was = (s.server_on, s.server_nick.clone(), s.server_key.clone());
    s.server_on = on;
    s.server_nick = nick.trim().to_string();
    s.server_key = key.trim().to_string();
    let changed = was != (s.server_on, s.server_nick.clone(), s.server_key.clone());
    // Someone else (another name): their own places and lists, not the last
    // person's.
    let other = was.0 && s.server_on && !was.1.trim().is_empty() && !s.server_nick.trim().eq_ignore_ascii_case(was.1.trim());
    settings::set(s);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_relay_open(false);
    }
    if !changed {
        return;
    }
    if other {
        app.library.clear_mine();
    }
    app.client.set_via(via());
    crate::library_sync::mine();
    crate::together::start(app);
    restart(app);
}

/// Off the relay (the account's «Выйти» through it).
pub fn forget(app: &Rc<App>) {
    let mut s = settings::copy();
    s.server_on = false;
    settings::set(s);
    app.client.set_via(None);
}

/// The pages again from wherever the API now is.
fn restart(app: &Rc<App>) {
    if app.client.logged_in() {
        crate::library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
        crate::home::load(app);
    } else {
        crate::login::start(app);
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    let a = app.clone();
    ui.on_relay_show(move || open(&a));
    let a = app.clone();
    ui.on_relay_check(move |n, k| check(&a, &n, &k));
    let a = app.clone();
    ui.on_relay_done(move |on, n, k| done(&a, on, &n, &k));
    let a = app.clone();
    ui.on_relay_cancel(move || {
        if let Some(ui) = a.ui.upgrade() {
            ui.set_relay_open(false);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn relay_needs_both() {
        assert_eq!(super::make(" Lina ", " k ").nick, "Lina");
        assert!(!super::base().ends_with('/'));
    }
}
