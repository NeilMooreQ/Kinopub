//! For checks: `KINOPUB_TRACE=<file>` writes there what held the UI thread
//! (the Library's lock waited for, slow steps), with a caller's label.
use std::{
    io::Write,
    sync::OnceLock,
    time::{Duration, Instant},
};

fn file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
    static F: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();
    F.get_or_init(|| {
        let p = std::env::var_os("KINOPUB_TRACE")?;
        std::fs::OpenOptions::new().create(true).append(true).open(p).ok().map(std::sync::Mutex::new)
    })
    .as_ref()
}

pub fn on() -> bool {
    file().is_some()
}

fn ui_thread() -> bool {
    std::thread::current().name() == Some("main")
}

/// A line: `<ms since start> <thread> <what> <ms>`.
pub fn note(what: &str, took: Duration) {
    let Some(f) = file() else { return };
    static START: OnceLock<Instant> = OnceLock::new();
    let at = START.get_or_init(Instant::now).elapsed().as_millis();
    let t = std::thread::current();
    let _ = writeln!(f.lock().unwrap(), "{at:>8} {:<14} {what} {}ms", t.name().unwrap_or("?"), took.as_millis());
}

/// Times a step; noted when it took longer than `over` (on the UI thread
/// only, unless `any`).
pub struct Span {
    what: &'static str,
    began: Instant,
}

pub fn span(what: &'static str) -> Option<Span> {
    on().then(|| Span { what, began: Instant::now() })
}

impl Drop for Span {
    fn drop(&mut self) {
        let took = self.began.elapsed();
        if took >= Duration::from_millis(16) && ui_thread() {
            note(self.what, took);
        }
    }
}

/// The lock's wait on the UI thread (any wait over 8 ms).
pub fn waited(what: &str, took: Duration) {
    if took >= Duration::from_millis(8) && ui_thread() {
        note(&format!("lock wait {what}"), took);
    }
}

/// How long a thread held the lock (over 100 ms, any thread).
pub fn held(what: &str, took: Duration) {
    if took >= Duration::from_millis(100) {
        note(&format!("lock held {what}"), took);
    }
}
