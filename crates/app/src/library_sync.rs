//! The library kept current in the background: the outbox sent first (the
//! viewer's own marks and bookmarks), then the catalog — all of it the
//! first time, after that only what kino.pub updated. Again every 20
//! minutes, and the outbox at once whenever something is queued.
use crate::{AppWindow, on_ui};
use kinopub_core::{
    Client, Error,
    library::{Library, UserList},
    sync,
};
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
    /// The viewer's own changed (a place, a list): to the server soon.
    Mine,
    /// The sparing mode ended: what waited for it goes on.
    Awake,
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

/// The viewer's own places and lists to the household server soon.
pub fn mine() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap().send(Wake::Mine);
    }
}

/// The sparing mode ended (see `eco`).
pub fn awake() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap().send(Wake::Awake);
    }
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

/// The library's line on the search page; `busy`: still filling.
fn status(ui: &slint::Weak<AppWindow>, text: String, busy: bool) {
    on_ui(ui, move |ui| {
        ui.set_library_status(text.into());
        ui.set_library_busy(busy);
    });
}

fn run(client: &Client, lib: &Library, ui: &slint::Weak<AppWindow>, rx: &Receiver<Wake>) {
    let stop = AtomicBool::new(false);
    loop {
        flush(client, lib);
        me_sync(client, lib, ui);
        let count = lib.count();
        let mut done_pages = 0u32;
        let mut report = |kind: &str, page: u32, pages: u32| {
            done_pages += 1;
            if crate::eco::on() {
                std::thread::sleep(spare(Duration::ZERO));
            }
            // Only a first pass is worth a line: updates take a page or two.
            if (!lib.sync_state(kind).done || page < pages)
                && done_pages % 5 == 1 {
                    status(ui, format!("Библиотека загружается: {} {}", fmt(lib.count()), titles(lib.count())), true);
                }
        };
        // Through the household server: its catalog (read from kino.pub once
        // for everyone), not kino.pub page by page from here.
        let r = if client.via().is_some() { pull_catalog(client, lib, ui) } else { sync::sync_all(client, lib, &stop, &mut report) };
        match r {
            Ok(()) => status(ui, format!("В библиотеке {} {}", fmt(lib.count()), titles(lib.count())), false),
            Err(Error::LoggedOut) => {}
            Err(e) => status(ui, format!("В библиотеке {} {} · не обновилась: {e}", fmt(count), titles(count)), false),
        }
        // Until the next round, send what gets queued; through the
        // household server, the viewer's own every minute too.
        // In the sparing mode the round waits for its end, and the viewer's
        // own are asked for every ten minutes (what changes here still goes
        // at once: `Outbox`, `Mine`).
        let mut left = Duration::from_secs(20 * 60);
        let mut minutes = 0u32;
        loop {
            let t = std::time::Instant::now();
            let minute = Duration::from_secs(60);
            match rx.recv_timeout(if left.is_zero() { minute } else { left.min(minute) }) {
                Ok(Wake::Outbox) => {
                    // A moment for more to queue (a mark, then a toggle).
                    std::thread::sleep(Duration::from_millis(500));
                    while rx.try_recv().is_ok() {}
                    flush(client, lib);
                }
                Ok(Wake::Mine) => {
                    std::thread::sleep(Duration::from_secs(2));
                    while rx.try_recv().is_ok() {}
                    me_sync(client, lib, ui);
                }
                Ok(Wake::Now) => break,
                Ok(Wake::Awake) => {}
                Err(RecvTimeoutError::Timeout) => {
                    minutes += 1;
                    if !crate::eco::on() || minutes.is_multiple_of(10) {
                        me_sync(client, lib, ui);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            left = left.saturating_sub(t.elapsed());
            if left.is_zero() && !crate::eco::on() {
                break;
            }
        }
    }
}

/// The household server's catalog into the library, a slice at a time from
/// where the last pull stopped (the server's change number); kept short of
/// the server's count, once a day all of it again. Then the title pages
/// someone has opened there.
fn pull_catalog(client: &Client, lib: &Library, ui: &slint::Weak<AppWindow>) -> kinopub_core::Result<()> {
    let num = |key: &str| lib.meta(key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let mut seq = num("catalog_seq");
    loop {
        let v = client.me(&format!("catalog?seq={seq}&limit=500"), None)?;
        lib.put_items(v["items"].as_array().map_or(&[], Vec::as_slice))?;
        seq = v["seq"].as_i64().unwrap_or(seq);
        lib.set_meta("catalog_seq", &seq.to_string());
        let total = v["total"].as_i64().unwrap_or(0);
        if v["more"] != true {
            if total > 0 {
                lib.set_meta(sync::TOTAL, &total.to_string());
            }
            if again(lib, total) {
                seq = 0;
                continue;
            }
            break;
        }
        status(ui, format!("Библиотека загружается с сервера: {} из {}", fmt(lib.count()), fmt(total)), true);
        std::thread::sleep(spare(Duration::from_millis(100)));
    }
    let (mut fetched, mut id) = (num("pages_fetched"), num("pages_id"));
    loop {
        let v = client.me(&format!("catalog/details?fetched={fetched}&id={id}&limit=100"), None)?;
        let pages: Vec<(i64, String, i64)> = v["pages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["page"]["item"].is_object())
            .filter_map(|p| Some((p["id"].as_i64()?, p["page"]["item"].to_string(), p["fetched"].as_i64()?)))
            .collect();
        lib.put_details_at(&pages);
        fetched = v["next"]["fetched"].as_i64().unwrap_or(fetched);
        id = v["next"]["id"].as_i64().unwrap_or(id);
        lib.set_meta("pages_fetched", &fetched.to_string());
        lib.set_meta("pages_id", &id.to_string());
        if v["more"] != true {
            break;
        }
        std::thread::sleep(spare(Duration::from_millis(100)));
    }
    Ok(())
}

/// The pause between a round's requests: two seconds in the sparing mode
/// (a first fill goes on under a film, slowly).
fn spare(usual: Duration) -> Duration {
    if crate::eco::on() { Duration::from_secs(2) } else { usual }
}

/// Kept short of the server's catalog (a pull lost on the way, a library
/// cut short): from its first change again, at most once a day.
fn again(lib: &Library, total: i64) -> bool {
    const KEY: &str = "catalog_recheck";
    let now = kinopub_core::library::now();
    let last = lib.meta(KEY).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if !sync::short(lib.count(), total) || now - last < 24 * 3600 {
        return false;
    }
    lib.set_meta(KEY, &now.to_string());
    kinopub_core::trace::note(&format!("catalog short: {} of {total}, pulled again", lib.count()), Duration::ZERO);
    true
}

/// The viewer's own (places, «watched», the followed and saved lists, the
/// own lists and what is in them) to the household server and back: what
/// changed here since the last time goes, what changed elsewhere (another
/// computer of the same name) comes; the later change wins. Then the news of
/// the followed series and of those in the own lists.
pub fn me_sync(client: &Client, lib: &Library, ui: &slint::Weak<AppWindow>) {
    use serde_json::{Value, json};
    if client.via().is_none() {
        return;
    }
    let pushed: i64 = lib.meta("me_pushed").and_then(|v| v.parse().ok()).unwrap_or(0);
    // The own lists go by their own mark: a server from before them takes
    // them in silence and drops them, so they go again until a server
    // answers with lists of its own (made before an update, they still get
    // there after it).
    let lists_pushed: i64 = lib.meta("me_lists_pushed").and_then(|v| v.parse().ok()).unwrap_or(0);
    let pulled: i64 = lib.meta("me_pulled").and_then(|v| v.parse().ok()).unwrap_or(0);
    // Changes of this very second may still come: sent again next time.
    let upto = kinopub_core::library::now() - 1;
    let progress: Vec<Value> = lib
        .progress_since(pushed)
        .iter()
        .map(|p| json!({ "item": p.item, "season": p.season, "video": p.video, "time": p.time, "duration": p.duration, "watched": p.watched, "changed": p.changed }))
        .collect();
    let list = |name: &str| -> Vec<Value> { lib.list_since(name, pushed).iter().map(|(item, present, changed)| json!({ "item": item, "present": present, "changed": changed })).collect() };
    // The own lists (names, places, views; the removed too) and what went
    // in or out of them.
    let user_lists: Vec<Value> = lib
        .user_lists_since(lists_pushed)
        .iter()
        .map(|l| json!({ "id": l.id, "title": l.title, "pos": l.pos, "show_watched": l.show_watched, "present": l.present, "changed": l.changed }))
        .collect();
    let members: Vec<Value> = lib
        .members_since(lists_pushed)
        .iter()
        .map(|(list, item, present, changed)| json!({ "list": list, "item": item, "present": present, "changed": changed }))
        .collect();
    let body = json!({
        "since": pulled,
        "progress": progress,
        "follows": list("follows"),
        "saved": list("saved"),
        "user_lists": user_lists,
        "members": members,
    });
    let Ok(answer) = client.me("me/sync", Some(&body)) else { return };
    let mut changed = false;
    for p in answer["progress"].as_array().into_iter().flatten() {
        let (Some(item), Some(at)) = (p["item"].as_i64(), p["changed"].as_i64()) else { continue };
        changed |= lib.put_progress_newer(&kinopub_core::library::Progress {
            item,
            season: p["season"].as_i64().unwrap_or(0) as i32,
            video: p["video"].as_i64().unwrap_or(0) as i32,
            time: p["time"].as_f64().unwrap_or(0.) as i64,
            duration: p["duration"].as_f64().unwrap_or(0.) as i64,
            watched: p["watched"].as_bool().unwrap_or(false),
            changed: at,
        });
    }
    for name in ["follows", "saved"] {
        for e in answer[name].as_array().into_iter().flatten() {
            let (Some(item), Some(at)) = (e["item"].as_i64(), e["changed"].as_i64()) else { continue };
            changed |= lib.put_listed_newer(name, item, e["present"].as_bool().unwrap_or(true), at);
        }
    }
    // (A server before the own lists answers without them: nothing comes.)
    for l in answer["user_lists"].as_array().into_iter().flatten() {
        let (Some(id), Some(at)) = (l["id"].as_i64().filter(|id| *id > 0), l["changed"].as_i64()) else { continue };
        changed |= lib.put_user_list_newer(&UserList {
            id,
            title: l["title"].as_str().unwrap_or_default().to_string(),
            pos: l["pos"].as_i64().unwrap_or(0),
            show_watched: l["show_watched"].as_bool().unwrap_or(false),
            present: l["present"].as_bool().unwrap_or(true),
            changed: at,
        });
    }
    for e in answer["members"].as_array().into_iter().flatten() {
        let key = e["list"].as_str().filter(|k| UserList::id_of(k).is_some());
        let (Some(key), Some(item), Some(at)) = (key, e["item"].as_i64(), e["changed"].as_i64()) else { continue };
        changed |= lib.put_listed_newer(key, item, e["present"].as_bool().unwrap_or(true), at);
    }
    lib.set_meta("me_pushed", &upto.max(pushed).to_string());
    if answer["user_lists"].is_array() {
        lib.set_meta("me_lists_pushed", &upto.max(lists_pushed).to_string());
    }
    if let Some(now) = answer["now"].as_i64() {
        lib.set_meta("me_pulled", &now.to_string());
    }
    // The followed series' news, and the own lists' series' too.
    if let Ok(f) = client.me("me/follows?lists=1", None) {
        let f = f.to_string();
        if lib.meta("me_follows").as_deref() != Some(f.as_str()) {
            lib.set_meta("me_follows", &f);
            changed = true;
        }
    }
    if changed {
        on_ui(ui, |_| crate::with_app(crate::home::mine_changed));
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
/// The word that goes with `n` in Russian: `one` (1, 21), `few` (2–4,
/// 22–24), `many` (the rest).
pub fn plural<'a>(n: i64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let n = n.unsigned_abs();
    match (n % 10, n % 100) {
        (1, x) if x != 11 => one,
        (2..=4, x) if !(12..=14).contains(&x) => few,
        _ => many,
    }
}

/// «тайтл», «тайтла» or «тайтлов», as goes with `n`.
pub fn titles(n: i64) -> &'static str {
    plural(n, "тайтл", "тайтла", "тайтлов")
}

pub fn fmt(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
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
