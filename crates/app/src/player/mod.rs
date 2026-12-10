//! The player: mpv plays kino.pub's HLS and draws into Slint's OpenGL
//! context before the UI; the UI's controls sit over the picture. The stream
//! is one quality with one voice (`.../master-v1a<voice>.m3u8`): the full
//! `hls4` master lists every voice and subtitle of every quality, and ffmpeg
//! opens all ~300 playlists before the first frame (~25 s). A voice or a
//! quality picked reloads from the same place; subtitles are kino.pub's
//! files. kino.pub learns where the viewer stopped
//! every 30 s and on closing, and that a video was watched at 90 %.
//!
//! Threads: the UI thread only renders (mpv's render API). Every client call
//! (commands, properties) runs on a command thread, and events come on an
//! event thread: a synchronous client call on the thread that renders can
//! deadlock, as mpv's core may be waiting for a frame from it.
use crate::{App, AppWindow, mpv, on_ui, with_app};
use kinopub_core::{Item, Video};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Mutex, OnceLock, mpsc},
};

pub(crate) mod engine;
mod names;
mod outputs;
mod progress;
mod render;
mod stills;
mod switch;
mod trailers;
use progress::*;
pub use {engine::*, names::*, outputs::*, render::*, stills::*, switch::*, trailers::*};

#[derive(Default)]
pub struct State {
    /// The stream tried now: 0 the master with every voice (hls4), 1 the
    /// voice's own (hls), 2 the plain file (http), 9 the saved file. Some titles' own
    /// streams answer 403 while the others play (as on the site).
    fallback: Cell<u8>,
    now: RefCell<Option<Now>>,
    /// The episode queued after this one in mpv's playlist (preloaded near
    /// the end): (season, number).
    queued: Cell<Option<(Option<i32>, i32)>>,
    draw: Draw,
    place: Place,
    subs: Subs,
    pick: Pick,
    trailers: Trailers,
}

/// The picture: mpv's renderer, the texture, what is known of the video's shape.
#[derive(Default)]
struct Draw {
    render: RefCell<Option<mpv::Render>>,
    gl: RefCell<Option<crate::gl::Gl>>,
    frame: RefCell<Option<crate::gl::Frame>>,
    /// A frame was drawn this round (mpv is told it went on screen).
    drawn: Cell<bool>,
    /// The player closed: its last frame to keep (as this video's still),
    /// then the texture to drop (a new video starts black, not with the
    /// old one's last frame).
    still_key: RefCell<Option<String>>,
    clear_frame: Cell<bool>,
    /// A trailer's black bars as last looked at (top, bottom; the latest
    /// three), and when.
    bars: RefCell<std::collections::VecDeque<(u32, u32)>>,
    bars_at: Cell<Option<std::time::Instant>>,
    /// The picture's size as shown (mpv's dwidth × dheight), for its shape.
    video_w: Cell<f32>,
    video_h: Cell<f32>,
    /// A file to load once the render context exists (mpv's video output
    /// needs it from the start).
    pending: RefCell<Option<String>>,
}

/// Where the viewer is, as last kept and told.
#[derive(Default)]
struct Place {
    /// When the saved part was last looked at (s of the video).
    saved_at: Cell<f64>,
    /// Where kino.pub was last told the viewer is, s.
    marked: Cell<f64>,
    /// Where the library was last told, s.
    kept: Cell<f64>,
    /// Told it was watched (once per video).
    watched_sent: Cell<bool>,
}

/// The subtitles added as tracks, and the one on.
#[derive(Default)]
struct Subs {
    /// mpv's ids of kino.pub's subtitles, in the menu's order.
    sub_ids: RefCell<Vec<i64>>,
    /// The subtitles picked (menu index, 0 off): kept over reloads.
    sub: Cell<i32>,
}

/// The voice and the quality: picked, and a switch under way.
#[derive(Default)]
struct Pick {
    /// The voices joined as tracks for switching without a reload: kino.pub's
    /// audio index → mpv's track id (the stream's own voice included).
    voice_tracks: RefCell<std::collections::HashMap<i32, i64>>,
    /// What the viewer chose last: the voice's studio and the quality, for
    /// the next episodes too.
    voice: RefCell<String>,
    quality: RefCell<String>,
    /// A voice or quality picked: the reload waits a moment for the picks
    /// after it (a viewer clicking through the menu loads once, the last).
    switch_wait: slint::Timer,
    /// A reload under way (until its first frame): later picks wait for it.
    switching: Cell<bool>,
    /// Picked again while one was under way: once more after it.
    switch_again: Cell<bool>,
    /// Where the video was when the switching began (the time shown while
    /// a stream opens is not where the viewer was).
    switch_at: Cell<Option<f32>>,
}

/// A trailer in the banner or in a card.
#[derive(Default)]
struct Trailers {
    /// mpv plays a banner's trailer (not a title): silent, in the banner.
    trailer: Cell<bool>,
    /// A row of big cards in sight: its titles, whose trailers take turns,
    /// and the one now; titles found without a trailer in a row.
    card_queue: RefCell<Vec<i64>>,
    card_at: Cell<usize>,
    card_misses: Cell<usize>,
    /// The banner title waited on (a trailer starts after a moment on it).
    trailer_wait: slint::Timer,
    trailer_for: Cell<i64>,
    /// The screen the trailer belongs to: 1 the home banner, 2 a title's page.
    trailer_screen: Cell<i32>,
}

/// What plays.
#[derive(Clone)]
struct Now {
    item: Item,
    season: Option<i32>,
    video: Video,
    /// Indexes into video.files and video.audios.
    file: usize,
    audio: usize,
}

/// A title's video: an episode of a season, or a film's by its number.
fn video_of(item: &Item, season: Option<i32>, number: i32) -> Option<&Video> {
    match season {
        Some(s) => item.seasons.iter().find(|x| x.number == s).and_then(|x| x.episodes.iter().find(|e| e.number == number)),
        None => item.videos.iter().find(|v| v.number == number),
    }
}

impl Now {
    /// `video` of `item` in the quality and the voice asked for, where it
    /// has them (else `pick_file`'s choice, the first voice).
    fn of(item: &Item, season: Option<i32>, video: Video, quality: &str, voice: &str) -> Self {
        let file = pick_file(&video, quality);
        let audio = video.audios.iter().position(|a| a.author.as_ref().is_some_and(|x| !x.title.is_empty() && x.title == voice)).unwrap_or(0);
        Self { item: item.clone(), season, video, file, audio }
    }

    /// One quality, one voice.
    /// The saved video's name: the title, the episode, the quality, the voice.
    fn key(&self) -> String {
        let quality = self.video.files.get(self.file).map_or("", |f| f.quality.as_str());
        format!("{}-{}-{}-{}-a{}", self.item.id, self.season.unwrap_or(0), self.video.number, quality, self.voice())
    }

    /// kino.pub's audio index of the voice.
    fn voice(&self) -> i32 {
        self.video.audios.get(self.audio).map_or(1, |a| if a.index > 0 { a.index } else { self.audio as i32 + 1 })
    }

    /// What to play: the saved video, or the stream (saved meanwhile, when
    /// the settings preload).
    /// What to play and its kind (`State::fallback`; `LOCAL` the saved
    /// file): the saved video, else the first kind of stream there is (and
    /// the voice's own stream saved meanwhile, when the settings preload).
    fn source(&self) -> Option<(u8, String)> {
        if let Some(f) = crate::downloads::local(&self.key()) {
            return Some((LOCAL, f.to_string_lossy().into_owned()));
        }
        if crate::settings::get().preload
            && let Some(u) = self.url()
        {
            crate::downloads::fetch(self.key(), u);
        }
        (0..=2).find_map(|l| self.url_at(l).map(|u| (l, u)))
    }

    /// The stream of kind `level`: 0 the full master (every voice on one
    /// timeline, qualities as its editions: a voice switches at once and in
    /// step), 1 the voice's own stream, 2 the plain file.
    fn url_at(&self, level: u8) -> Option<String> {
        let f = self.video.files.get(self.file).or(self.video.files.first())?;
        let u = match level {
            0 => &f.url.hls4,
            1 => return self.url(),
            _ => &f.url.http,
        };
        (!u.is_empty()).then(|| u.clone())
    }

    fn url(&self) -> Option<String> {
        let f = self.video.files.get(self.file).or(self.video.files.first())?;
        let voice = self.voice();
        Some(if f.url.hls.is_empty() { f.url.hls4.clone() } else { with_voice(&f.url.hls, voice) })
    }
}

/// The window goes (into the tray, or the app ends): out of full screen and
/// picture in picture, the film's place kept and paused, a trailer stopped.
pub fn before_hide(app: &Rc<App>) {
    // (Windows: picture in picture is a window of its own, it plays on.)
    #[cfg(target_os = "macos")]
    crate::pip::leave(app);
    if let Some(ui) = app.ui.upgrade()
        && ui.get_player_fullscreen()
    {
        toggle_fullscreen(app);
    }
    // (A film goes on, heard from the tray; its place is kept as it plays.)
    if playing(app) {
        save_position(app);
    }
    stop_trailer(app);
}

/// The screen stays on while a film plays (not paused, not a trailer).
pub fn awake(app: &Rc<App>) {
    let playing = playing(app) && app.ui.upgrade().is_some_and(|ui| !ui.get_player_paused() && ui.get_player_error().is_empty());
    crate::shell::keep_awake(playing);
}

/// A film or an episode is open in the player.
pub fn playing(app: &Rc<App>) -> bool {
    app.player.now.borrow().is_some()
}

impl State {
    /// The picture's shown size (0 until known).
    pub fn video_w(&self) -> f32 {
        self.draw.video_w.get()
    }
    pub fn video_h(&self) -> f32 {
        self.draw.video_h.get()
    }
}

/// Plays a video of a title: `season` for a series, the video's number,
/// from `resume` s.
pub fn play(app: &Rc<App>, item: &Item, season: Option<i32>, number: i32, resume: i64) {
    let Some(ui) = app.ui.upgrade() else { return };
    if let Err(e) = start() {
        show_error(&ui, &e);
        return;
    }
    let Some(url) = begin(app, item, season, number, resume) else { return };
    let start_at = if resume > 5 { (resume - 3).to_string() } else { "none".into() };
    app.player.trailers.trailer.set(false);
    app.player.trailers.trailer_wait.stop();
    ui.set_trailer(false);
    let settings = crate::settings::get();
    // The viewer's own sound (a trailer may have left mpv muted);
    // KINOPUB_MUTE keeps checks silent.
    let muted = ui.get_player_muted() || std::env::var_os("KINOPUB_MUTE").is_some();
    send(move |mpv| {
        mpv.set("mute", if muted { "yes" } else { "no" });
        cache(mpv, &settings);
        mpv.set("pause", "no");
        mpv.set("start", &start_at);
        mpv.set("end", "none");
    });
    // (In picture in picture, macOS, its thread's renderer is there.)
    if app.player.draw.render.borrow().is_some() || crate::pip::renders_elsewhere() {
        load(url);
    } else {
        // The first play: the render context comes with the next frame.
        *app.player.draw.pending.borrow_mut() = Some(url);
        ui.window().request_redraw();
    }
}

/// mpv's read-ahead: modest and in memory (whole videos are saved by
/// `downloads`); with preload, the next playlist entry opened early.
fn cache(mpv: &mpv::Mpv, s: &crate::settings::Settings) {
    mpv.set("hls-bitrate", "max");
    mpv.set("cache", "yes");
    mpv.set("cache-on-disk", "no");
    mpv.set("demuxer-max-bytes", "200MiB");
    mpv.set("demuxer-max-back-bytes", "64MiB");
    mpv.set("demuxer-readahead-secs", "300");
    mpv.set("prefetch-playlist", if s.preload { "yes" } else { "no" });
}

/// The episode after this one, for the player's card near the end: its
/// name, where it is, its picture once loaded.
fn show_next(app: &Rc<App>, ui: &AppWindow, item: &Item, season: Option<i32>, number: i32) {
    let next = next_of(item, season, number).and_then(|(s, n)| Some((s, video_of(item, Some(s), n)?.clone())));
    ui.set_player_has_next(next.is_some());
    ui.set_player_next_thumb(Default::default());
    ui.set_player_next_loaded(false);
    let Some((s, v)) = next else { return };
    let (title, thumb) = crate::detail::episode_face(app, item.id, s, &v);
    ui.set_player_next_title(title.into());
    ui.set_player_next_label(format!("Сезон {s}, серия {}", v.number).into());
    let key = (item.id, s, v.number);
    crate::picture(app, &thumb, 320, move |app, ui, picture| {
        // Still the one after what plays.
        let now = app.player.now.borrow();
        let after = now.as_ref().and_then(|n| next_of(&n.item, n.season, n.video.number).map(|(s, e)| (n.item.id, s, e)));
        if after == Some(key) {
            ui.set_player_next_thumb(picture);
            ui.set_player_next_loaded(true);
        }
    });
}

/// The state and the screen for a video of `item` (no load): its quality
/// and voice as chosen before; the stream to load.
fn begin(app: &Rc<App>, item: &Item, season: Option<i32>, number: i32, resume: i64) -> Option<String> {
    switch_reset(app);
    app.player.fallback.set(0);
    // What was picked for this title before (else the last picked anywhere).
    let mut sub_name = None;
    if let Some((voice, quality, sub)) = app.library.pref(item.id) {
        if !voice.is_empty() {
            *app.player.pick.voice.borrow_mut() = voice;
        }
        if !quality.is_empty() {
            *app.player.pick.quality.borrow_mut() = quality;
        }
        sub_name = Some(sub);
    }
    let ui = app.ui.upgrade()?;
    // A film's only video whatever number was asked.
    let video = video_of(item, season, number).or(if season.is_none() { item.videos.first() } else { None }).cloned()?;
    // The quality and the voice chosen before, where this video has them.
    let now = Now::of(item, season, video.clone(), &app.player.pick.quality.borrow(), &app.player.pick.voice.borrow());
    let (file, audio) = (now.file, now.audio);
    let Some((level, url)) = now.source() else {
        show_error(&ui, "у этого видео нет потока");
        return None;
    };
    save_position(app);
    let (title, _) = split(&item.title);
    ui.set_player_title(title.into());
    ui.set_player_episode(match season {
        Some(_) if !video.title.trim().is_empty() => video.title.as_str().into(),
        _ => "".into(),
    });
    ui.set_player_subtitle(match season {
        Some(s) => format!("Сезон {s}, серия {}", video.number).into(),
        None => [item.year.to_string(), crate::home::meta(item)].into_iter().filter(|x| !x.is_empty() && x != "0").collect::<Vec<_>>().join(" · ").into(),
    });
    ui.set_player_time(resume as f32);
    ui.set_player_duration(video.duration as f32);
    ui.set_player_paused(false);
    ui.set_player_buffering(true);
    ui.set_player_error("".into());
    show_next(app, &ui, item, season, video.number);
    let model = |v: Vec<String>| ModelRc::from(Rc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>())));
    ui.set_player_audios(model(video.audios.iter().map(voice_name).collect()));
    ui.set_player_audio(audio as i32);
    ui.set_player_qualities(model(video.files.iter().map(|f| f.quality.clone()).collect()));
    ui.set_player_quality(file as i32);
    let mut subs = vec!["Выключены".to_string()];
    subs.extend(subtitles(&video).into_iter().map(|s| s.1));
    ui.set_player_subs(model(subs));
    // The subtitles by name, as picked for this title.
    let subs = subtitles(&video);
    let sub = sub_name.filter(|n| !n.is_empty()).and_then(|n| subs.iter().position(|s| s.1 == n)).map_or(0, |i| i as i32 + 1);
    ui.set_player_sub(sub);
    app.player.subs.sub.set(sub);
    app.player.subs.sub_ids.borrow_mut().clear();
    ui.set_screen(3);
    crate::eco::watch(app, true);
    app.player.place.marked.set(resume as f64);
    app.player.place.kept.set(resume as f64);
    app.player.place.watched_sent.set(video.watched == 1);
    app.player.pick.voice_tracks.borrow_mut().clear();
    app.player.queued.set(None);
    // Where it was, until its first frame comes; no other video's frame.
    // (No frame kept: the page's art, darkened.)
    match load_still(&still_key(&now)) {
        Some(img) => {
            ui.set_player_still(img);
            ui.set_player_still_dim(false);
        }
        None => {
            ui.set_player_still(ui.get_detail().art);
            ui.set_player_still_dim(true);
        }
    }
    ui.set_player_has_frame(false);
    app.player.draw.clear_frame.set(true);
    let (now_voice, now_file) = (now.voice(), now.file);
    *app.player.now.borrow_mut() = Some(now);
    app.player.fallback.set(level);
    let (voice, file) = (now_voice, now_file);
    send(move |mpv| stream_opts(mpv, level, voice, file));
    Some(url)
}

/// The file of the quality picked; none picked: the best up to 1080p
/// (higher only when picked by hand).
fn pick_file(v: &Video, picked: &str) -> usize {
    if let Some(i) = v.files.iter().position(|f| !picked.is_empty() && f.quality == picked) {
        return i;
    }
    let height = |q: &str| q.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().unwrap_or(0);
    v.files.iter().position(|f| height(&f.quality) > 0 && height(&f.quality) <= 1080).unwrap_or(0)
}

/// The saved file (one voice), as a kind of source.
const LOCAL: u8 = 9;

/// mpv's choices for a source of kind `level`: the voice by its number
/// where the stream has them all, the quality as the master's edition
/// (its variants run from the best, as kino.pub's files).
fn stream_opts(mpv: &mpv::Mpv, level: u8, voice: i32, file: usize) {
    set_voice(mpv, &if level == 0 || level == 2 { voice.to_string() } else { "auto".to_string() });
    mpv.set("edition", &if level == 0 { file.to_string() } else { "auto".to_string() });
}

/// Bumped by every load: voices joined for an older file are not added.
static LOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn load(url: String) {
    LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    crate::with_app(|app| {
        app.player.draw.bars.borrow_mut().clear();
        if let Some(ui) = app.ui.upgrade() {
            ui.set_video_crop_top(0);
            ui.set_video_crop_bottom(0);
        }
    });
    WAITING.store(true, std::sync::atomic::Ordering::Relaxed);
    send(move |mpv| {
        if let Err(e) = mpv.command(&["loadfile", &url, "replace"])
            && let Some(w) = WINDOW.get() {
                on_ui(w, move |ui| show_error(&ui, &e));
            }
    });
}

/// The error's «Повторить»: the same video again, from where it stopped.
pub fn retry(app: &Rc<App>) {
    let now = app.player.now.borrow().clone();
    let Some(now) = now else { return };
    let at = app.ui.upgrade().map_or(0, |ui| ui.get_player_time() as i64);
    play(app, &now.item, now.season, now.video.number, at);
}

/// Why the video doesn't play: the player's card says it (a sentence).
fn show_error(ui: &AppWindow, e: &str) {
    let mut c = e.trim().chars();
    let why: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
    ui.set_player_error(why.into());
    ui.set_player_buffering(false);
    ui.set_screen(3);
}

fn event(app: &Rc<App>, ev: Ev) {
    let Some(ui) = app.ui.upgrade() else { return };
    // The picture's shape: the texture follows it.
    if let Ev::Prop(name, v) = &ev
        && (*name == "dwidth" || *name == "dheight")
    {
        if v.is_finite() && *v > 0. {
            let cell = if *name == "dwidth" { &app.player.draw.video_w } else { &app.player.draw.video_h };
            cell.set(*v as f32);
            ui.window().request_redraw();
            // Picture in picture takes the picture's shape (no bars).
            if cfg!(windows) && crate::pip::active() {
                crate::pip::reshape(app);
            }
        }
        return;
    }
    if app.player.trailers.trailer.get() {
        // The banner's trailer: shown once it plays, gone when it ends.
        match ev {
            Ev::Restarted => {
                WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
                ui.set_trailer(true);
            }
            Ev::Prop(name, v) if name == "eof-reached" && v > 0.5 => {
                let card = app.player.trailers.trailer_screen.get() == 4;
                stop_trailer(app);
                if card {
                    next_card(app, false);
                }
            }
            Ev::Prop("mute", v) => ui.set_trailer_muted(v > 0.5),
            Ev::Failed | Ev::Ended => {
                let card = app.player.trailers.trailer_screen.get() == 4;
                stop_trailer(app);
                if card {
                    next_card(app, false);
                }
            }
            _ => {}
        }
        return;
    }
    if ui.get_screen() != 3 {
        // A video opened after the viewer left (a late load): not heard.
        if matches!(ev, Ev::Loaded | Ev::Restarted) {
            send(|mpv| {
                let _ = mpv.command(&["stop"]);
            });
        }
        return;
    }
    match ev {
        Ev::Prop(name, v) => match name {
            "time-pos" if v.is_finite() => {
                ui.set_player_time(v as f32);
                progress(app, v);
            }
            "duration" if v.is_finite() && v > 0. => ui.set_player_duration(v as f32),
            "pause" => {
                ui.set_player_paused(v > 0.5);
                awake(app);
            }
            "volume" if v.is_finite() => ui.set_player_level(v as f32),
            "mute" => ui.set_player_muted(v > 0.5),
            "paused-for-cache" => {
                ui.set_player_buffering(v > 0.5);
            }
            "seeking" => ui.set_player_buffering(v > 0.5),
            // How far ahead it has read (the seek bar's lighter part).
            "demuxer-cache-time" if v.is_finite() => ui.set_player_cached(v as f32),
            "eof-reached" if v > 0.5 => ended(app),
            "playlist-pos" if v >= 1. => advanced(app),
            _ => {}
        },
        Ev::Loaded => {
            join_voices(app);
            queue_next(app);
            // kino.pub's subtitles join as tracks (each load: a reload drops
            // them); the ones picked come back on.
            let subs = app.player.now.borrow().as_ref().map(|n| subtitles(&n.video)).unwrap_or_default();
            let picked = app.player.subs.sub.get();
            send(move |mpv| {
                mpv.set("start", "none");
                for (url, title, lang) in &subs {
                    let _ = mpv.command(&["sub-add", url, "auto", title, lang]);
                }
                let ids = sub_track_ids(mpv);
                if picked > 0
                    && let Some(id) = ids.get(picked as usize - 1)
                {
                    mpv.set("sid", &id.to_string());
                }
                if let Some(w) = WINDOW.get() {
                    on_ui(w, move |_| with_app(|app| *app.player.subs.sub_ids.borrow_mut() = ids));
                }
            });
        }
        Ev::Restarted => {
            WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
            ui.set_player_buffering(false);
            ui.set_player_has_frame(true);
            switched(app);
        }
        // Not opened: the next kind of stream, then the error.
        Ev::Failed => {
            if !fall_back(app) {
                WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
                switch_reset(app);
                show_error(&ui, "поток не открылся");
            }
        }
        // The end of a file shows through `eof-reached` (and the next episode).
        Ev::Ended => {}
    }
}

/// kino.pub's subtitles of a video: (url, menu name, language).
fn subtitles(v: &Video) -> Vec<(String, String, String)> {
    v.subtitles
        .iter()
        .filter(|s| !s.url.is_empty())
        .map(|s| (s.url.clone(), lang_name(&s.lang) + if s.forced { " (форсированные)" } else { "" }, s.lang.clone()))
        .collect()
}

/// mpv's ids of the subtitle tracks, in order (ours are all external).
fn sub_track_ids(mpv: &mpv::Mpv) -> Vec<i64> {
    let n: i64 = mpv.get("track-list/count").and_then(|s| s.parse().ok()).unwrap_or(0);
    (0..n)
        .filter(|i| mpv.get(&format!("track-list/{i}/type")).as_deref() == Some("sub"))
        .filter_map(|i| mpv.get(&format!("track-list/{i}/id"))?.parse().ok())
        .collect()
}

/// With preload: the next episode (or part) appended to mpv's playlist, so
/// mpv opens it before this one ends; other versions of a movie are not
/// «next».
fn queue_next(app: &Rc<App>) {
    if !crate::settings::get().preload {
        return;
    }
    let next = {
        let now = app.player.now.borrow();
        let Some(n) = now.as_ref() else { return };
        let Some((season, number)) = smart_next(&n.item, n.season, n.video.number) else { return };
        let Some(video) = video_of(&n.item, season, number).cloned() else { return };
        let next = Now::of(&n.item, season, video, &app.player.pick.quality.borrow(), &app.player.pick.voice.borrow());
        // The kind of stream that plays this one (a refused kind is not
        // tried again for the next).
        let level = app.player.fallback.get();
        if level == 0 || level == LOCAL { next.source().map(|x| x.1) } else { next.url_at(level) }.map(|u| (season, number, u))
    };
    let Some((season, number, url)) = next else { return };
    app.player.queued.set(Some((season, number)));
    send(move |mpv| {
        // One queued at a time.
        let _ = mpv.command(&["playlist-clear"]);
        let _ = mpv.command(&["loadfile", &url, "append"]);
    });
}

/// mpv went on to the queued episode: it is now the one playing.
fn advanced(app: &Rc<App>) {
    let Some((season, number)) = app.player.queued.take() else { return };
    let item = app.player.now.borrow().as_ref().map(|n| n.item.clone());
    let Some(item) = item else { return };
    // The finished one is watched; the new one starts from its beginning.
    if begin(app, &item, season, number, 0).is_some() {
        LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        send(|mpv| {
            let _ = mpv.command(&["playlist-remove", "0"]);
        });
    }
}

/// What follows (season, number): the next episode, skipping «other
/// versions» of one (a director's cut beside the theatrical); for a movie
/// in parts, the next part — but never another version of a movie.
fn smart_next(item: &Item, season: Option<i32>, number: i32) -> Option<(Option<i32>, i32)> {
    let versionish = |t: &str| {
        let t = t.to_lowercase();
        ["верси", "cut", "edition", "издани", "режисс"].iter().any(|w| t.contains(w))
    };
    match season {
        Some(_) => {
            let title_of = |s: i32, e: i32| {
                item.seasons.iter().find(|x| x.number == s).and_then(|x| x.episodes.iter().find(|v| v.number == e)).map(|v| v.title.clone()).unwrap_or_default()
            };
            let current_is_version = versionish(&title_of(season?, number));
            let mut at = (season?, number);
            loop {
                let (s, e) = next_of(item, Some(at.0), at.1)?;
                if current_is_version || !versionish(&title_of(s, e)) {
                    return Some((Some(s), e));
                }
                at = (s, e);
            }
        }
        None => {
            if item.videos.len() < 2 || item.videos.iter().any(|v| versionish(&v.title)) {
                return None;
            }
            let at = item.videos.iter().position(|v| v.number == number)?;
            item.videos.get(at + 1).map(|v| (None, v.number))
        }
    }
}

pub fn pick_sub(app: &Rc<App>, i: i32) {
    let id = if i <= 0 { None } else { app.player.subs.sub_ids.borrow().get(i as usize - 1).copied() };
    app.player.subs.sub.set(i.max(0));
    remember(app);
    // Not joined yet (the video still opens): they come on once it has.
    if i > 0 && id.is_none() {
        if let Some(ui) = app.ui.upgrade() {
            ui.set_player_sub(i);
        }
        return;
    }
    send(move |mpv| mpv.set("sid", &id.map_or("no".into(), |x| x.to_string())));
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_sub(i.max(0));
    }
}

/// Saved on disk by hand (the page's menus): videos of `item` — season
/// `season`'s episodes `numbers` (all if empty), or a film's videos — in
/// the voice and quality it plays with.
pub fn download(app: &Rc<App>, item: &Item, season: Option<i32>, numbers: &[i32]) -> usize {
    let (voice_pref, quality_pref) = match app.library.pref(item.id) {
        Some((v, q, _)) => (v, q),
        None => (app.player.pick.voice.borrow().clone(), app.player.pick.quality.borrow().clone()),
    };
    let videos: Vec<Video> = match season {
        Some(s) => item.seasons.iter().filter(|x| x.number == s).flat_map(|x| x.episodes.iter().cloned()).collect(),
        None => item.videos.clone(),
    };
    let mut n = 0;
    for video in videos.into_iter().filter(|v| numbers.is_empty() || numbers.contains(&v.number)) {
        let now = Now::of(item, season, video, &quality_pref, &voice_pref);
        if let Some(url) = now.url() {
            crate::downloads::fetch_now(now.key(), url);
            n += 1;
        }
    }
    n
}

/// Speeds of the menu, as in the UI's list.
const SPEEDS: [f32; 5] = [0.75, 1., 1.25, 1.5, 2.];

pub fn pick_speed(app: &Rc<App>, i: i32) {
    let Some(speed) = SPEEDS.get(i.max(0) as usize).copied() else { return };
    send(move |mpv| mpv.set("speed", &speed.to_string()));
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_speed(i);
    }
}

/// The picture held down: twice as fast; let go: the speed picked again.
pub fn hold_fast(app: &Rc<App>, on: bool) {
    let picked = app.ui.upgrade().and_then(|ui| SPEEDS.get(ui.get_player_speed().max(0) as usize).copied()).unwrap_or(1.);
    let speed = if on { 2. } else { picked };
    send(move |mpv| mpv.set("speed", &speed.to_string()));
}

pub fn set_volume(_app: &Rc<App>, v: f32) {
    let v = v.clamp(0., 100.);
    send(move |mpv| {
        mpv.set("mute", "no");
        mpv.set("volume", &format!("{v:.0}"));
    });
}

pub fn toggle_mute(_app: &Rc<App>) {
    send(|mpv| {
        let _ = mpv.command(&["cycle", "mute"]);
    });
}

/// mpv's renderer in the OpenGL context current now (picture in
/// picture's own window, on Windows).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn make_render(get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) -> Result<mpv::Render, String> {
    mpv_get()?.render_context(get_proc_address)
}

/// mpv itself (made on the first play).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn mpv_handle() -> Result<&'static mpv::Mpv, String> {
    mpv_get()
}

/// The window's mpv renderer dropped (its OpenGL context current: macOS'
/// picture in picture takes mpv's drawing over).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn drop_render(app: &Rc<App>) {
    app.player.draw.render.borrow_mut().take();
}

/// Paused (whatever it was).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn pause(_app: &Rc<App>) {
    send(|mpv| mpv.set("pause", "yes"));
}

pub fn toggle_pause(_app: &Rc<App>) {
    send(|mpv| {
        let _ = mpv.command(&["cycle", "pause"]);
    });
}

/// A frame back (−1) or on (1): paused there.
pub fn frame(_app: &Rc<App>, d: i32) {
    send(move |mpv| {
        // By seeking (not by playing the frame): no sound.
        // Paused first (a frame step by seeking leaves the play state).
        mpv.set("pause", "yes");
        if d < 0 {
            let _ = mpv.command(&["frame-back-step"]);
        } else {
            let _ = mpv.command(&["frame-step", "1", "seek"]);
        }
    });
}

pub fn seek(_app: &Rc<App>, to: f32) {
    send(move |mpv| {
        let _ = mpv.command(&["seek", &to.max(0.).to_string(), "absolute"]);
    });
}

pub fn step(_app: &Rc<App>, by: f32) {
    send(move |mpv| {
        // Exact: a keyframe seek back snapped to the keyframe after the
        // target (10 s apart in these streams) — back to where it was.
        let _ = mpv.command(&["seek", &by.to_string(), "relative+exact"]);
    });
}

pub fn volume(_app: &Rc<App>, by: i32) {
    send(move |mpv| {
        // The volume keys bring the sound back (as YouTube's).
        mpv.set("mute", "no");
        let _ = mpv.command(&["add", "volume", &by.to_string()]);
    });
}

pub fn toggle_fullscreen(app: &Rc<App>) {
    // From picture in picture straight to full screen: the usual window
    // (kept when it went small) comes back after full screen.
    crate::pip::quit(app);
    if let Some(ui) = app.ui.upgrade() {
        let on = !ui.get_player_fullscreen();
        crate::chrome::set_bare(on);
        crate::chrome::full_screen(on, true);
        ui.set_player_fullscreen(on);
    }
}

/// Back to the title's page; kino.pub learns where it stopped.
pub fn close(app: &Rc<App>) {
    switch_reset(app);
    crate::pip::leave(app);
    save_position(app);
    if let Some(n) = app.player.now.borrow().as_ref() {
        *app.player.draw.still_key.borrow_mut() = Some(still_key(n));
        app.player.draw.clear_frame.set(true);
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.window().request_redraw();
    }
    app.player.draw.pending.borrow_mut().take();
    WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
    send(|mpv| {
        let _ = mpv.command(&["stop"]);
    });
    app.player.now.borrow_mut().take();
    crate::eco::watch(app, false);
    if let Some(ui) = app.ui.upgrade() {
        if ui.get_player_fullscreen() {
            crate::chrome::set_bare(false);
            crate::chrome::full_screen(false, true);
            ui.set_player_fullscreen(false);
        }
        ui.set_screen(2);
    }
    // The page's progress, «continue» and «Моё» are stale now: read them
    // again.
    crate::detail::refresh(app);
    crate::home::progress_changed(app);
    crate::home::bookmarks_changed(app);
    crate::library_sync::mine();
}

pub fn next(app: &Rc<App>) {
    let now = app.player.now.borrow().clone();
    if let Some(now) = now
        && let Some((s, n)) = next_of(&now.item, now.season, now.video.number)
    {
        play(app, &now.item, Some(s), n, 0);
    }
}

/// Played to the end: the next episode, or back to the page.
fn ended(app: &Rc<App>) {
    // mpv goes on to the queued episode by itself.
    if app.player.queued.get().is_some() {
        return;
    }
    let has_next = {
        let now = app.player.now.borrow();
        now.as_ref().is_some_and(|n| next_of(&n.item, n.season, n.video.number).is_some())
    };
    if has_next { next(app) } else { close(app) }
}

/// The episode after (season, number): the next in the season, or the first
/// of the next season.
fn next_of(item: &Item, season: Option<i32>, number: i32) -> Option<(i32, i32)> {
    let s = season?;
    let all: Vec<(i32, i32)> = item.seasons.iter().flat_map(|x| x.episodes.iter().map(move |e| (x.number, e.number))).collect();
    let at = all.iter().position(|p| *p == (s, number))?;
    all.get(at + 1).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kinopub_core::Season;

    #[test]
    fn next_episode_crosses_seasons() {
        let ep = |n| Video { number: n, ..Default::default() };
        let item = Item {
            seasons: vec![
                Season { number: 1, episodes: vec![ep(1), ep(2)], ..Default::default() },
                Season { number: 2, episodes: vec![ep(1)], ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(next_of(&item, Some(1), 1), Some((1, 2)));
        assert_eq!(next_of(&item, Some(1), 2), Some((2, 1)));
        assert_eq!(next_of(&item, Some(2), 1), None);
        assert_eq!(next_of(&item, None, 1), None);
    }


    #[test]
    fn next_skips_other_versions() {
        let ep = |n, t: &str| Video { number: n, title: t.into(), ..Default::default() };
        let series = Item {
            seasons: vec![Season { number: 1, episodes: vec![ep(1, "Пилот"), ep(2, "Пилот (режиссёрская версия)"), ep(3, "Вторая")], ..Default::default() }],
            ..Default::default()
        };
        assert_eq!(smart_next(&series, Some(1), 1), Some((Some(1), 3)));
        let versions = Item { videos: vec![ep(1, "Театральная версия"), ep(2, "Режиссёрская версия")], ..Default::default() };
        assert_eq!(smart_next(&versions, None, 1), None);
        let parts = Item { videos: vec![ep(1, "Часть 1"), ep(2, "Часть 2")], ..Default::default() };
        assert_eq!(smart_next(&parts, None, 1), Some((None, 2)));
    }

    #[test]
    fn voices_swap_in_the_url() {
        let u = "https://x/hls/abc/c/3f/f.mp4/master-v1a1.m3u8?loc=nl";
        assert_eq!(with_voice(u, 3), "https://x/hls/abc/c/3f/f.mp4/master-v1a3.m3u8?loc=nl");
        assert_eq!(with_voice("https://x/other.m3u8", 2), "https://x/other.m3u8");
    }

    #[test]
    fn names() {
        assert_eq!(lang_name("rus"), "Русский");
        assert_eq!(lang_name("xyz"), "xyz");
    }
}
