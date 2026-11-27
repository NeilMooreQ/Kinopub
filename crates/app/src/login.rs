//! The device login screen: a code, polled until it is entered.
use crate::{App, on_ui, with_app};
use kinopub_core::{Error, Poll};
use std::{rc::Rc, time::Duration};

pub fn start(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    ui.set_screen(0);
    ui.set_login_code("".into());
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
        let (user_code, url) = (code.user_code.clone(), short_url(&code.verification_uri));
        on_ui(&weak, move |ui| {
            ui.set_login_code(user_code.into());
            ui.set_login_url(url.into());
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
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into());
        // Anonymous: not even a name for this device.
        if !crate::settings::anonymous() {
            let _ = client.notify_device(&format!("Kinopub · {host}"), std::env::consts::ARCH, "Windows");
        }
        on_ui(&weak, |_| {
            with_app(|app| {
                crate::library_sync::start(app.client.clone(), app.library.clone(), app.ui.clone());
                crate::home::load(app);
            })
        });
    });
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
