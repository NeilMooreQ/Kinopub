//! The library kept current in the background: the outbox sent first (the
//! viewer's own marks and bookmarks), then the catalog — all of it the
//! first time, after that only what kino.pub updated. Again every 20
//! minutes, and the outbox at once whenever something is queued.
use crate::{AppWindow, on_ui};
use kinopub_core::{Client, Error, library::Library, sync};
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::AtomicBool,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

static WAKE: OnceLock<Mutex<Sender<Wake>>> = OnceLock::new();

enum Wake {
    /// Something was queued: send it.
    Outbox,
    /// «Обновить»: the catalog now.
    Now,
}

/// Starts the background sync (once).
pub fn start(client: Arc<Client>, lib: Arc<Library>, ui: slint::Weak<AppWindow>) {
    if WAKE.get().is_some() {
        return;
    }
    let (tx, rx) = channel();
    let _ = WAKE.set(Mutex::new(tx));
    std::thread::spawn(move || {
        // After the first pages are up: they read the same library.
        std::thread::sleep(std::time::Duration::from_secs(3));
        lib.fill_tags();
        run(&client, &lib, &ui, &rx)
    });
}

/// The catalog now (the settings' «Обновить»).
pub fn now() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap().send(Wake::Now);
    }
}

/// Sends the outbox soon (after a mark or a bookmark).
pub fn outbox() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap().send(Wake::Outbox);
    }
}

fn status(ui: &slint::Weak<AppWindow>, text: String) {
    on_ui(ui, move |ui| ui.set_library_status(text.into()));
}

fn run(client: &Client, lib: &Library, ui: &slint::Weak<AppWindow>, rx: &Receiver<Wake>) {
    let stop = AtomicBool::new(false);
    loop {
        flush(client, lib);
        let count = lib.count();
        let mut done_pages = 0u32;
        let mut report = |kind: &str, page: u32, pages: u32| {
            done_pages += 1;
            // Only a first pass is worth a line: updates take a page or two.
            if !lib.sync_state(kind).done || page < pages {
                if done_pages % 5 == 1 {
                    status(ui, format!("Библиотека загружается: {} тайтлов", fmt(lib.count())));
                }
            }
        };
        match sync::sync_all(client, lib, &stop, &mut report) {
            Ok(()) => status(ui, format!("В библиотеке {} тайтлов", fmt(lib.count()))),
            Err(Error::LoggedOut) => {}
            Err(e) => status(ui, format!("В библиотеке {} тайтлов · не обновилась: {e}", fmt(count))),
        }
        // Until the next round, send what gets queued.
        let mut left = Duration::from_secs(20 * 60);
        loop {
            let t = std::time::Instant::now();
            match rx.recv_timeout(left) {
                Ok(Wake::Outbox) => {
                    // A moment for more to queue (a mark, then a toggle).
                    std::thread::sleep(Duration::from_millis(500));
                    while rx.try_recv().is_ok() {}
                    flush(client, lib);
                    left = left.saturating_sub(t.elapsed());
                }
                Ok(Wake::Now) => break,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

/// The outbox out, unless anonymous (then it waits: nothing about what is
/// watched leaves this computer).
fn flush(client: &Client, lib: &Library) {
    if !crate::settings::anonymous() {
        let _ = sync::flush(client, lib);
    }
}

/// 12400 → «12 400».
pub fn fmt(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands_apart() {
        assert_eq!(super::fmt(12400), "12\u{a0}400");
        assert_eq!(super::fmt(999), "999");
        assert_eq!(super::fmt(1234567), "1\u{a0}234\u{a0}567");
    }
}
