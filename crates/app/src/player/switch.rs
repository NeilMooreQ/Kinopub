//! Another voice or quality: picked, remembered, loaded from the same place; the next kind of stream when one fails.
use super::*;

/// Another voice: the same place, reloaded.
pub fn pick_audio(app: &Rc<App>, i: i32) {
    let (voice, index) = {
        let mut now = app.player.now.borrow_mut();
        let Some(now) = now.as_mut() else { return };
        let Some(a) = now.video.audios.get(i as usize) else { return };
        let voice = a.author.as_ref().map(|a| a.title.clone()).unwrap_or_default();
        let index = if a.index > 0 { a.index } else { i + 1 };
        now.audio = i as usize;
        (voice, index)
    };
    *app.player.pick.voice.borrow_mut() = voice;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_audio(i);
    }
    remember(app);
    // In the stream: switched in place; else its own stream, reloaded.
    let busy = app.player.pick.switching.get() || app.player.pick.switch_wait.running();
    if !busy && let Some(id) = app.player.pick.voice_tracks.borrow().get(&index).copied() {
        send(move |mpv| mpv.set("aid", &id.to_string()));
        return;
    }
    switch(app);
}

/// The video again from the next kind of stream (where it was), the voice
/// picked by its number among the stream's tracks; false: none left.
pub(super) fn fall_back(app: &Rc<App>) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    let next = {
        let now = app.player.now.borrow();
        let Some(n) = now.as_ref() else { return false };
        (app.player.fallback.get().saturating_add(1)..=2).find_map(|l| n.url_at(l).map(|u| (l, u, n.voice())))
    };
    let Some((level, url, voice)) = next else { return false };
    eprintln!("player: stream refused, trying kind {level}");
    app.player.fallback.set(level);
    let at = app.player.pick.switch_at.get().unwrap_or_else(|| ui.get_player_time().max(0.));
    let file = app.player.now.borrow().as_ref().map_or(0, |n| n.file);
    send(move |mpv| {
        mpv.set("start", &if at > 1. { format!("{at:.1}") } else { "none".to_string() });
        stream_opts(mpv, level, voice, file);
    });
    load(url);
    true
}

/// The voices that are tracks of the stream playing (the full master and
/// the plain file carry every voice), so such a voice switches at once.
pub(super) fn join_voices(app: &Rc<App>) {
    app.player.pick.voice_tracks.borrow_mut().clear();
    let level = app.player.fallback.get();
    let Some((count, current)) = app.player.now.borrow().as_ref().map(|n| (n.video.audios.len() as i32, n.voice())) else { return };
    // The full master and the plain file: track N is voice N (one
    // timeline: in step). A voice's own stream and the saved file have one.
    let all: Vec<(i32, i64)> = if level == 0 || level == 2 { (1..=count).map(|i| (i, i64::from(i))).collect() } else { vec![(current, 1)] };
    app.player.pick.voice_tracks.borrow_mut().extend(all);
}

/// The voice, quality and subtitles picked for this title, kept: its
/// episodes and the next visit start with them.
pub(super) fn remember(app: &Rc<App>) {
    let now = app.player.now.borrow();
    let Some(n) = now.as_ref() else { return };
    let voice = n.video.audios.get(n.audio).and_then(|a| a.author.as_ref()).map(|a| a.title.clone()).unwrap_or_default();
    let quality = n.video.files.get(n.file).map(|f| f.quality.clone()).unwrap_or_default();
    let sub = match app.player.subs.sub.get() {
        0 => String::new(),
        i => subtitles(&n.video).get(i as usize - 1).map(|s| s.1.clone()).unwrap_or_default(),
    };
    app.library.put_pref(n.item.id, &voice, &quality, &sub);
}

/// Another quality: the same place, reloaded.
pub fn pick_quality(app: &Rc<App>, i: i32) {
    let quality = {
        let mut now = app.player.now.borrow_mut();
        let Some(now) = now.as_mut() else { return };
        let Some(f) = now.video.files.get(i as usize) else { return };
        let q = f.quality.clone();
        now.file = i as usize;
        q
    };
    *app.player.pick.quality.borrow_mut() = quality;
    remember(app);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_quality(i);
    }
    switch(app);
}

/// A voice or quality picked: reloaded a moment later (picks in a row
/// load once, the last); while one loads, once more after it.
pub(super) fn switch(app: &Rc<App>) {
    if app.player.pick.switch_at.get().is_none()
        && let Some(ui) = app.ui.upgrade()
    {
        app.player.pick.switch_at.set(Some(ui.get_player_time().max(0.)));
        ui.set_player_buffering(true);
    }
    if app.player.pick.switching.get() {
        app.player.pick.switch_again.set(true);
        return;
    }
    app.player.pick.switch_wait.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(300), || {
        crate::with_app(|app| {
            app.player.pick.switching.set(true);
            reload(app);
        });
    });
}

/// The switched video plays: the picks made meanwhile load now; the
/// episode's copies saved in other versions go (this one is kept).
pub(super) fn switched(app: &Rc<App>) {
    if !app.player.pick.switching.replace(false) {
        return;
    }
    if app.player.pick.switch_again.replace(false) {
        app.player.pick.switching.set(true);
        reload(app);
        return;
    }
    app.player.pick.switch_at.set(None);
    // The other saved copies of the video go (a folder read: not here).
    if let Some(n) = app.player.now.borrow().as_ref() {
        let (prefix, key) = (format!("{}-{}-{}-", n.item.id, n.season.unwrap_or(0), n.video.number), n.key());
        crate::bg::run(move || crate::downloads::forget_others(&prefix, &key));
    }
}

/// A new video (or none): no switching carries over.
pub(super) fn switch_reset(app: &Rc<App>) {
    app.player.pick.switch_wait.stop();
    app.player.pick.switching.set(false);
    app.player.pick.switch_again.set(false);
    app.player.pick.switch_at.set(None);
}

/// The current video again from where it is: a voice or a quality changed.
pub(super) fn reload(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    // The kind of stream that played (a refused one is not tried again);
    // the saved file or the full master: the best there is again.
    let level = app.player.fallback.get();
    let Some((level, url, voice, file)) = app.player.now.borrow().as_ref().and_then(|n| {
        let (l, u) = if level == 0 || level == LOCAL { n.source()? } else { (level, n.url_at(level)?) };
        Some((l, u, n.voice(), n.file))
    }) else {
        return;
    };
    app.player.fallback.set(level);
    let at = app.player.pick.switch_at.get().unwrap_or_else(|| ui.get_player_time().max(0.));
    kinopub_core::trace::note(&format!("player reload at {at:.1} file {file}"), std::time::Duration::ZERO);
    ui.set_player_buffering(true);
    send(move |mpv| {
        mpv.set("start", &format!("{at:.1}"));
        stream_opts(mpv, level, voice, file);
    });
    load(url);
}
