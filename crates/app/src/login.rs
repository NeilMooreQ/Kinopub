//! The device login screen: a code, polled until it is entered.
use crate::{App, on_ui, with_app};
use kinopub_core::{Error, Poll};
use std::{rc::Rc, time::Duration};

pub fn start(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    ui.set_screen(0);
    ui.set_login_code("".into());
    ui.set_login_qr(Default::default());
    ui.set_login_failed(false);
    ui.set_login_status("Получаем код…".into());
    let (client, weak) = (app.client.clone(), app.ui.clone());
    std::thread::spawn(move || {
        let fail = |text: String| {
            on_ui(&weak, move |ui| {
                ui.set_login_failed(true);
                ui.set_login_status(text.into());
            })
        };
        let code = match client.start_login() {
            Ok(c) => c,
            Err(e) => return fail(format!("Не удалось получить код: {e}")),
        };
        let (user_code, link, url) = (code.user_code.clone(), code.verification_uri.clone(), short_url(&code.verification_uri));
        on_ui(&weak, move |ui| {
            ui.set_login_code(user_code.into());
            ui.set_login_url(url.into());
            // The link as a QR code too (drawn here: kino.pub sends none).
            ui.set_login_qr(crate::shell::qr(&link).unwrap_or_default());
            ui.set_login_link(link.into());
            ui.set_login_status("Ждём, пока вы введёте код…".into());
        });
        loop {
            std::thread::sleep(Duration::from_secs(code.interval));
            match client.poll_login(&code) {
                Ok(Poll::Pending) => continue,
                Ok(Poll::Done) => break,
                Err(Error::CodeExpired) => return fail("Код устарел".into()),
                Err(e) => return fail(format!("Вход не удался: {e}")),
            }
        }
        register(&client);
        on_ui(&weak, |_| {
            with_app(|app| {
                crate::library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
                crate::home::load(app);
            })
        });
    });
}

/// This device to kino.pub's list of the account's devices, as its Kodi
/// add-on does at every start: a name, the hardware, the software with its
/// version. (Not through the household server: that one tells of itself.)
pub fn register(client: &kinopub_core::Client) {
    if client.via().is_some() {
        return;
    }
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
    let bits = if cfg!(target_pointer_width = "64") { "64-bit" } else { "32-bit" };
    let hardware = format!("{} ({bits})", std::env::consts::ARCH);
    let software = format!("Kinopub {} · {}", env!("CARGO_PKG_VERSION"), crate::shell::windows());
    if let Err(e) = client.notify_device(&format!("Kinopub · {host}"), &hardware, &software) {
        eprintln!("device: {e}");
    }
}

/// The code into the clipboard (a click on it), told at the bottom.
pub fn copy_code(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let code = ui.get_login_code().to_string();
    if !code.is_empty() && crate::shell::copy(&code) {
        crate::toast(app, "Код скопирован");
    }
}

/// The page for the code, in the browser.
pub fn open_link(app: &Rc<App>) {
    if let Some(ui) = app.ui.upgrade() {
        crate::shell::open(&ui.get_login_link());
    }
}

/// «https://kino.watch/device» → «kino.watch/device».
fn short_url(url: &str) -> String {
    url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn urls_shorten() {
        assert_eq!(super::short_url("https://kino.watch/device"), "kino.watch/device");
    }
}
