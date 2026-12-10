//! Trailers: in the banner after a moment on it, in a tall card under the pointer or in turn.
use super::*;

/// A trailer's read-ahead: small (it is short, and seen in passing).
pub(super) fn trailer_cache(mpv: &mpv::Mpv) {
    // 720p is plenty for a banner or a card.
    mpv.set("hls-bitrate", "3500000");
    mpv.set("cache-on-disk", "no");
    mpv.set("demuxer-max-bytes", "32MiB");
    mpv.set("demuxer-max-back-bytes", "8MiB");
    mpv.set("demuxer-readahead-secs", "20");
    mpv.set("prefetch-playlist", "no");
}

/// The banner shows title `id`: its trailer plays after a moment on it
/// (silent unless the viewer turned the sound on), in the banner.
pub fn hero_shown(app: &Rc<App>, id: i32) {
    let Some(ui) = app.ui.upgrade() else { return };
    // A card's trailer goes on; the banner scrolled away plays nothing.
    if app.player.trailers.trailer_screen.get() == 4 && (app.player.trailers.trailer.get() || app.player.trailers.trailer_wait.running()) {
        return;
    }
    // Back at the banner, its trailer still there: it just goes on.
    if app.player.trailers.trailer.get() && app.player.trailers.trailer_screen.get() == 1 && app.player.trailers.trailer_for.get() == i64::from(id) {
        send(|mpv| mpv.set("pause", "no"));
        return;
    }
    stop_trailer(app);
    if ui.get_home_scroll() < -60. {
        return;
    }
    // (Search and an own list's page have no banner.)
    if ui.get_screen() != 1 || ui.get_tab() >= crate::home::SEARCH as i32 || id <= 0 {
        return;
    }
    wait_trailer(app, 1, i64::from(id), 2500);
}

/// A title's page shows `id`: its trailer behind the head after a moment.
pub fn page_shown(app: &Rc<App>, id: i64) {
    stop_trailer(app);
    wait_trailer(app, 2, id, 1500);
}

pub(super) fn wait_trailer(app: &Rc<App>, screen: i32, id: i64, after_ms: u64) {
    if !crate::settings::get().trailers || app.player.now.borrow().is_some() || crate::eco::on() {
        return;
    }
    app.player.trailers.trailer_for.set(id);
    app.player.trailers.trailer_screen.set(screen);
    let weak = Rc::downgrade(app);
    app.player.trailers.trailer_wait.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(after_ms), move || {
        let Some(app) = weak.upgrade() else { return };
        let id = app.player.trailers.trailer_for.get();
        let (client, w) = (app.client.clone(), app.ui.clone());
        std::thread::spawn(move || {
            let url = client
                .get_json("items/trailer", &[("id", id.to_string())])
                .ok()
                .and_then(|v| v["trailer"].as_array()?.first()?["url"].as_str().map(str::to_string));
            match url {
                Some(url) => on_ui(&w, move |_| with_app(|app| start_trailer(app, id, url))),
                // No trailer: a row's card hands over to the next.
                None => on_ui(&w, move |_| {
                    with_app(|app| {
                        if app.player.trailers.trailer_screen.get() == 4 && app.player.trailers.trailer_for.get() == id {
                            next_card(app, true);
                        }
                    })
                }),
            }
        });
    });
}

pub(super) fn start_trailer(app: &Rc<App>, id: i64, url: String) {
    let Some(ui) = app.ui.upgrade() else { return };
    // Moved on meanwhile: another title, page or the player.
    let screen = app.player.trailers.trailer_screen.get();
    // 4: a big card on home.
    let page = if screen == 4 { 1 } else { screen };
    if app.player.trailers.trailer_for.get() != id
        || ui.get_screen() != page
        || (page == 1 && ui.get_tab() >= crate::home::SEARCH as i32)
        || ui.get_settings_open()
        || app.player.now.borrow().is_some()
        || crate::eco::on()
    {
        return;
    }
    if start().is_err() {
        return;
    }
    app.player.trailers.trailer.set(true);
    // A card's preview is silent; the studios' logos at the start and the
    // credits at the end are skipped.
    let muted = ui.get_trailer_muted() || screen == 4;
    send(move |mpv| {
        mpv.set("mute", if muted { "yes" } else { "no" });
        mpv.set("start", &TRAILER_SKIP.0.to_string());
        mpv.set("end", &format!("-{}", TRAILER_SKIP.1));
        trailer_cache(mpv);
        mpv.set("pause", "no");
    });
    if screen == 4 {
        ui.set_card_trailer(id as i32);
    }
    if app.player.draw.render.borrow().is_some() {
        load(url);
    } else {
        *app.player.draw.pending.borrow_mut() = Some(url);
    }
    ui.window().request_redraw();
}

/// The banner scrolled out of sight: its trailer waits (paused).
pub fn hero_hidden(app: &Rc<App>) {
    if app.player.trailers.trailer.get() && app.player.trailers.trailer_screen.get() == 1 {
        send(|mpv| mpv.set("pause", "yes"));
    }
}

/// The sparing mode on: none starts, the one playing waits; off: it goes on
/// (the banner's is asked for again by the page).
pub fn trailer_rest(app: &Rc<App>, rest: bool) {
    if rest {
        app.player.trailers.trailer_wait.stop();
    }
    if app.player.trailers.trailer.get() && (rest || app.player.trailers.trailer_screen.get() != 1) {
        send(move |mpv| mpv.set("pause", if rest { "yes" } else { "no" }));
    }
}

/// Trailers' first and last seconds: studios' logos, credits.
pub(super) const TRAILER_SKIP: (u32, u32) = (8, 10);

/// The pointer on a big card (or off it): its trailer after a moment,
/// in the card; gone when the pointer leaves.
pub fn card_hover(app: &Rc<App>, id: i32, on: bool) {
    let id = i64::from(id);
    let queued = app.player.trailers.card_queue.borrow().iter().position(|&x| x == id);
    if on {
        // Already this one's: it goes on.
        if app.player.trailers.trailer_screen.get() == 4 && app.player.trailers.trailer_for.get() == id {
            return;
        }
        if let Some(at) = queued {
            app.player.trailers.card_at.set(at);
        }
        stop_trailer(app);
        wait_trailer(app, 4, id, 900);
    } else if queued.is_none() && app.player.trailers.trailer_screen.get() == 4 && app.player.trailers.trailer_for.get() == id {
        // Off a card of a row not in sight: done. (In sight, it plays on.)
        stop_trailer(app);
    }
}

/// A row of big cards came into sight (or went): their trailers by turns,
/// silent, from the first, the next as one ends.
pub fn tall_shown(app: &Rc<App>, n: i32, on: bool) {
    if !on {
        let was = !app.player.trailers.card_queue.borrow().is_empty();
        app.player.trailers.card_queue.borrow_mut().clear();
        if was && app.player.trailers.trailer_screen.get() == 4 {
            stop_trailer(app);
        }
        return;
    }
    let ids = crate::home::shelf_ids(app, n.max(0) as usize);
    if ids.is_empty() {
        return;
    }
    let first = ids[0];
    *app.player.trailers.card_queue.borrow_mut() = ids;
    app.player.trailers.card_at.set(0);
    app.player.trailers.card_misses.set(0);
    stop_trailer(app);
    wait_trailer(app, 4, first, 1200);
}

/// The row's next title (its trailer ended, or it has none).
pub(super) fn next_card(app: &Rc<App>, missed: bool) {
    let queue = app.player.trailers.card_queue.borrow().clone();
    if queue.is_empty() {
        return;
    }
    let misses = if missed { app.player.trailers.card_misses.get() + 1 } else { 0 };
    app.player.trailers.card_misses.set(misses);
    if misses >= queue.len() {
        return;
    }
    let at = (app.player.trailers.card_at.get() + 1) % queue.len();
    app.player.trailers.card_at.set(at);
    wait_trailer(app, 4, queue[at], if missed { 50 } else { 600 });
}

/// No trailer (another page, a title opened, the player).
pub fn stop_trailer(app: &Rc<App>) {
    app.player.trailers.trailer_wait.stop();
    if app.player.trailers.trailer.replace(false) {
        WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
        send(|mpv| {
            let _ = mpv.command(&["stop"]);
        });
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.set_trailer(false);
        ui.set_card_trailer(0);
    }
}

pub fn trailer_mute(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let muted = !ui.get_trailer_muted();
    ui.set_trailer_muted(muted);
    if app.player.trailers.trailer.get() {
        send(move |mpv| mpv.set("mute", if muted { "yes" } else { "no" }));
    }
}
