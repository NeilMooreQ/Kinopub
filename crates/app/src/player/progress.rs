//! Where the viewer is: into the library every few seconds, to kino.pub through the outbox.
use super::*;

/// Where the viewer is: into the library every 5 s (the app's own
/// «continue» reads it), to kino.pub every 30 s through the outbox, and
/// once «watched» at 90 %.
pub(super) fn progress(app: &Rc<App>, t: f64) {
    // How much of it is saved on disk (the seek bar's faint part), now and
    // then.
    if (t - app.player.place.saved_at.get()).abs() >= 2. {
        app.player.place.saved_at.set(t);
        let saved = if app.player.fallback.get() == LOCAL {
            1.
        } else {
            app.player.now.borrow().as_ref().and_then(|n| crate::downloads::progress(&n.key())).unwrap_or(0.)
        };
        if let Some(ui) = app.ui.upgrade() {
            ui.set_player_saved(saved);
        }
    }
    if (t - app.player.place.kept.get()).abs() >= 5. {
        app.player.place.kept.set(t);
        keep(app, t, false);
    }
    if (t - app.player.place.marked.get()).abs() >= 30. {
        app.player.place.marked.set(t);
        send_mark(app, t);
    }
    let watched = {
        let now = app.player.now.borrow();
        let Some(now) = now.as_ref() else { return };
        let d = now.video.duration as f64;
        !app.player.place.watched_sent.get() && d > 0. && t >= d * 0.9
    };
    if watched {
        app.player.place.watched_sent.set(true);
        keep(app, t, true);
        let now = app.player.now.borrow();
        let Some(now) = now.as_ref() else { return };
        let mut q = vec![("id", now.item.id.to_string()), ("video", now.video.number.to_string())];
        if let Some(s) = now.season {
            q.push(("season", s.to_string()));
        }
        if !crate::settings::anonymous() {
            app.library.queue("watching/toggle", &q);
            crate::library_sync::outbox();
        }
    }
}

/// Where the viewer is now, as last reported by mpv.
pub(super) fn save_position(app: &Rc<App>) {
    if app.player.now.borrow().is_some()
        && let Some(ui) = app.ui.upgrade()
    {
        let t = f64::from(ui.get_player_time());
        keep(app, t, false);
        send_mark(app, t);
    }
}

/// The position into the library. Once watched (before, or at 90 % now)
/// it stays watched: the saves after the mark keep it.
pub(super) fn keep(app: &Rc<App>, t: f64, watched: bool) {
    let now = app.player.now.borrow();
    let Some(now) = now.as_ref() else { return };
    let done = watched || app.player.place.watched_sent.get();
    app.library.put_progress(&kinopub_core::library::Progress {
        item: now.item.id,
        season: now.season.unwrap_or(0),
        video: now.video.number,
        time: t as i64,
        duration: now.video.duration,
        watched: done,
        changed: kinopub_core::library::now(),
    });
    if watched {
        crate::library_sync::mine();
    }
}

/// The position to kino.pub, through the outbox (it waits for the network).
pub(super) fn send_mark(app: &Rc<App>, t: f64) {
    let now = app.player.now.borrow();
    let Some(now) = now.as_ref() else { return };
    let mut q = vec![("id", now.item.id.to_string()), ("video", now.video.number.to_string())];
    if let Some(s) = now.season {
        q.push(("season", s.to_string()));
    }
    q.push(("time", (t as i64).to_string()));
    // Anonymous: the place stays here (the library has it).
    if crate::settings::anonymous() {
        return;
    }
    app.library.queue("watching/marktime", &q);
    crate::library_sync::outbox();
}
