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

/// The app's one mpv, made on the first play.
static MPV: OnceLock<Result<mpv::Mpv, String>> = OnceLock::new();
/// The window, for mpv's threads.
static WINDOW: OnceLock<slint::Weak<AppWindow>> = OnceLock::new();
/// Jobs for the command thread.
static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();

type Job = Box<dyn FnOnce(&'static mpv::Mpv) + Send>;

#[derive(Default)]
pub struct State {
    render: RefCell<Option<mpv::Render>>,
    /// A file to load once the render context exists (mpv's video output
    /// needs it from the start).
    pending: RefCell<Option<String>>,
    now: RefCell<Option<Now>>,
    /// Where kino.pub was last told the viewer is, s.
    marked: Cell<f64>,
    /// Where the library was last told, s.
    kept: Cell<f64>,
    /// Told it was watched (once per video).
    watched_sent: Cell<bool>,
    /// mpv's ids of kino.pub's subtitles, in the menu's order.
    sub_ids: RefCell<Vec<i64>>,
    /// The subtitles picked (menu index, 0 off): kept over reloads.
    sub: Cell<i32>,
    /// mpv plays a banner's trailer (not a title): silent, in the banner.
    trailer: Cell<bool>,
    /// The banner title waited on (a trailer starts after a moment on it).
    trailer_wait: slint::Timer,
    trailer_for: Cell<i64>,
    /// What the viewer chose last: the voice's studio and the quality, for
    /// the next episodes too.
    voice: RefCell<String>,
    quality: RefCell<String>,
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

impl Now {
    /// One quality, one voice.
    fn url(&self) -> Option<String> {
        let f = self.video.files.get(self.file).or(self.video.files.first())?;
        let voice = self.video.audios.get(self.audio).map_or(1, |a| if a.index > 0 { a.index } else { self.audio as i32 + 1 });
        Some(if f.url.hls.is_empty() { f.url.hls4.clone() } else { with_voice(&f.url.hls, voice) })
    }
}

/// `.../master-v1a1.m3u8?...` with another voice.
fn with_voice(url: &str, voice: i32) -> String {
    let Some(at) = url.find("/master-v") else { return url.to_string() };
    let rest = &url[at + "/master-v".len()..];
    let Some(dot) = rest.find(".m3u8") else { return url.to_string() };
    let name = &rest[..dot];
    let video = name.split('a').next().unwrap_or("1");
    format!("{}/master-v{video}a{voice}{}", &url[..at], &rest[dot..])
}

fn voice_name(a: &kinopub_core::Audio) -> String {
    let who = a.author.as_ref().map(|x| x.title.clone()).filter(|s| !s.is_empty());
    let kind = a.kind.as_ref().map(|x| x.title.clone()).filter(|s| !s.is_empty());
    let mut s = match (kind, who) {
        (Some(k), Some(w)) => format!("{w} · {k}"),
        (k, w) => w.or(k).unwrap_or_else(|| lang_name(&a.lang)),
    };
    if a.lang != "rus" && !a.lang.is_empty() {
        s += &format!(" ({})", lang_name(&a.lang));
    }
    if a.channels >= 6 {
        s += " · 5.1";
    }
    s
}

fn mpv_get() -> Result<&'static mpv::Mpv, String> {
    MPV.get_or_init(|| {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/119.0.0.0 Safari/537.36";
        let log = std::env::var("KINOPUB_MPV_LOG").unwrap_or_default();
        let mpv = mpv::Mpv::new(&[
            // KINOPUB_MPV_LOG=<file>: mpv's own log (checks).
            ("log-file", log.as_str()),
            ("vo", "libmpv"),
            ("hwdec", "auto-safe"),
            // mpv's renderer without its own framebuffers: with them, sharing
            // Slint's OpenGL context garbled most of the picture.
            ("gpu-dumb-mode", "yes"),
            ("keep-open", "yes"),
            ("hls-bitrate", "max"),
            ("cache", "yes"),
            ("demuxer-max-bytes", "300MiB"),
            ("demuxer-readahead-secs", "60"),
            ("user-agent", ua),
            ("input-default-bindings", "no"),
            ("osc", "no"),
            ("terminal", "no"),
            ("sid", "no"),
            ("volume-max", "150"),
            // KINOPUB_MUTE: silent (checks).
            ("mute", if std::env::var_os("KINOPUB_MUTE").is_some() { "yes" } else { "no" }),
        ])?;
        for (id, name, format) in [
            (1, "time-pos", mpv::FORMAT_DOUBLE),
            (2, "duration", mpv::FORMAT_DOUBLE),
            (3, "pause", mpv::FORMAT_FLAG),
            (4, "paused-for-cache", mpv::FORMAT_FLAG),
            (5, "eof-reached", mpv::FORMAT_FLAG),
            (6, "seeking", mpv::FORMAT_FLAG),
            (7, "volume", mpv::FORMAT_DOUBLE),
            (8, "mute", mpv::FORMAT_FLAG),
        ] {
            mpv.observe(id, name, format);
        }
        Ok(mpv)
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Starts mpv and its two threads (once); an error says why it can't play.
fn start() -> Result<(), String> {
    let mpv = mpv_get()?;
    JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                job(mpv);
            }
        });
        listen(mpv);
        Mutex::new(tx)
    });
    Ok(())
}

/// Runs `f` on the command thread.
fn send(f: impl FnOnce(&'static mpv::Mpv) + Send + 'static) {
    if let Some(tx) = JOBS.get() {
        let _ = tx.lock().unwrap().send(Box::new(f));
    }
}

/// Hooks mpv's drawing into the window; call once before `run`.
pub fn attach(ui: &AppWindow) {
    let _ = WINDOW.set(ui.as_weak());
    let weak = ui.as_weak();
    let r = ui.window().set_rendering_notifier(move |state, api| {
        use slint::{GraphicsAPI, RenderingState};
        with_app(|app| match state {
            RenderingState::BeforeRendering => {
                let Some(ui) = weak.upgrade() else { return };
                if ui.get_screen() != 3 && !app.player.trailer.get() {
                    return;
                }
                let mut render = app.player.render.borrow_mut();
                if render.is_none()
                    && let (Ok(mpv), GraphicsAPI::NativeOpenGL { get_proc_address }) = (mpv_get(), api)
                {
                    match mpv.render_context(get_proc_address) {
                        Ok(r) => {
                            r.on_update(frame_due);
                            *render = Some(r);
                        }
                        Err(e) => ui.set_player_error(e.into()),
                    }
                }
                if let Some(r) = render.as_ref() {
                    if let Some(url) = app.player.pending.borrow_mut().take() {
                        load(url);
                    }
                    if let GraphicsAPI::NativeOpenGL { get_proc_address } = api {
                        clean_gl(get_proc_address);
                    }
                    let size = ui.window().size();
                    r.draw(size.width as i32, size.height as i32);
                }
            }
            RenderingState::AfterRendering => {
                if let Some(r) = app.player.render.borrow().as_ref() {
                    r.swapped();
                    // mpv's core may wait for frames (while it sets up the
                    // video, say): keep drawing while the player shows.
                    if weak.upgrade().is_some_and(|ui| ui.get_screen() == 3) || app.player.trailer.get() {
                        let w = weak.clone();
                        slint::Timer::single_shot(std::time::Duration::from_millis(2), move || {
                            if let Some(ui) = w.upgrade() {
                                ui.window().request_redraw();
                            }
                        });
                    }
                }
                if let (Some(path), GraphicsAPI::NativeOpenGL { get_proc_address }, Some(ui)) =
                    (GL_SHOT.lock().unwrap().take(), api, weak.upgrade())
                {
                    let size = ui.window().size();
                    read_frame(get_proc_address, size.width, size.height, &path);
                    // mpv's own picture is written on its thread.
                    slint::Timer::single_shot(std::time::Duration::from_millis(2000), || {
                        let _ = slint::quit_event_loop();
                    });
                }
            }
            RenderingState::RenderingTeardown => {
                app.player.render.borrow_mut().take();
            }
            _ => {}
        })
    });
    if let Err(e) = r {
        eprintln!("player: no OpenGL rendering notifier: {e:?}");
    }
}

/// The OpenGL state mpv expects: femtovg leaves pixel-store settings and
/// buffer bindings from its own uploads (posters), and mpv's frame uploads
/// then come out garbled.
fn clean_gl(gpa: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) {
    type PixelStorei = unsafe extern "system" fn(u32, i32);
    type BindBuffer = unsafe extern "system" fn(u32, u32);
    type Disable = unsafe extern "system" fn(u32);
    let (store, bind, disable) = (gpa(c"glPixelStorei"), gpa(c"glBindBuffer"), gpa(c"glDisable"));
    if store.is_null() || bind.is_null() || disable.is_null() {
        return;
    }
    // SAFETY: the OpenGL functions' signatures; the context is current.
    unsafe {
        let store: PixelStorei = std::mem::transmute(store);
        let bind: BindBuffer = std::mem::transmute(bind);
        let disable: Disable = std::mem::transmute(disable);
        for name in [0x0CF2, 0x0CF3, 0x0CF4, 0x806D, 0x806E, 0x0D02, 0x0D03, 0x0D04] {
            // UNPACK_ROW_LENGTH, SKIP_ROWS, SKIP_PIXELS, SKIP_IMAGES,
            // IMAGE_HEIGHT; PACK_ROW_LENGTH, SKIP_ROWS, SKIP_PIXELS.
            store(name, 0);
        }
        store(0x0CF5, 4); // UNPACK_ALIGNMENT
        store(0x0D05, 4); // PACK_ALIGNMENT
        bind(0x88EC, 0); // PIXEL_UNPACK_BUFFER
        bind(0x88EB, 0); // PIXEL_PACK_BUFFER
        disable(0x0C11); // SCISSOR_TEST
    }
}

/// A picture of the next frame as drawn (video and UI), for checks: Slint's
/// own snapshot draws the UI alone.
static GL_SHOT: Mutex<Option<std::ffi::OsString>> = Mutex::new(None);

pub fn shot_frame(ui: &AppWindow, path: &std::ffi::OsStr) {
    // And mpv's own picture of the decoded frame, beside it.
    let raw = std::path::Path::new(path).with_extension("mpv.png").to_string_lossy().into_owned();
    send(move |mpv| {
        let _ = mpv.command(&["screenshot-to-file", &raw, "video"]);
    });
    *GL_SHOT.lock().unwrap() = Some(path.to_owned());
    ui.window().request_redraw();
}

fn read_frame(gpa: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void, w: u32, h: u32, path: &std::ffi::OsStr) {
    type ReadPixels = unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut std::ffi::c_void);
    let f = gpa(c"glReadPixels");
    if f.is_null() {
        return;
    }
    // SAFETY: glReadPixels' signature; the buffer holds w×h RGBA.
    let read: ReadPixels = unsafe { std::mem::transmute(f) };
    let mut px = vec![0u8; (w * h * 4) as usize];
    unsafe { read(0, 0, w as i32, h as i32, 0x1908, 0x1401, px.as_mut_ptr().cast()) };
    // OpenGL's rows go bottom up.
    let row = (w * 4) as usize;
    let flipped: Vec<u8> = px.chunks(row).rev().flatten().copied().collect();
    if let Some(img) = image::RgbaImage::from_raw(w, h, flipped)
        && let Err(e) = img.save(path)
    {
        eprintln!("shot: {e}");
    }
}

/// mpv's thread: a frame is ready.
fn frame_due() {
    if let Some(w) = WINDOW.get() {
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.window().request_redraw();
            }
        });
    }
}

/// mpv's events, on their own thread, to the UI thread.
fn listen(mpv: &'static mpv::Mpv) {
    std::thread::spawn(move || {
        loop {
            let Some(e) = mpv.wait_event(-1.) else { continue };
            let ev = match e.event_id {
                mpv::EVENT_SHUTDOWN => return,
                mpv::EVENT_PROPERTY_CHANGE => {
                    let p = unsafe { &*(e.data as *const mpv::mpv_event_property) };
                    match mpv::property_value(p) {
                        Some((name, v)) => Ev::Prop(name, v),
                        None => continue,
                    }
                }
                mpv::EVENT_FILE_LOADED => Ev::Loaded,
                mpv::EVENT_PLAYBACK_RESTART => Ev::Restarted,
                mpv::EVENT_END_FILE => {
                    let end = unsafe { &*(e.data as *const mpv::mpv_event_end_file) };
                    if end.reason == mpv::END_ERROR { Ev::Failed } else { continue }
                }
                _ => continue,
            };
            if let Some(w) = WINDOW.get() {
                on_ui(w, move |_| with_app(|app| event(app, ev)));
            }
        }
    });
}

enum Ev {
    Prop(String, f64),
    Loaded,
    Restarted,
    Failed,
}

/// Plays a video of a title: `season` for a series, the video's number,
/// from `resume` s.
pub fn play(app: &Rc<App>, item: &Item, season: Option<i32>, number: i32, resume: i64) {
    let Some(ui) = app.ui.upgrade() else { return };
    let video = match season {
        Some(s) => item.seasons.iter().find(|x| x.number == s).and_then(|x| x.episodes.iter().find(|e| e.number == number)),
        None => item.videos.iter().find(|v| v.number == number).or(item.videos.first()),
    };
    let Some(video) = video.cloned() else { return };
    if let Err(e) = start() {
        show_error(&ui, &e);
        return;
    }
    // The quality and the voice chosen before, where this video has them.
    let file = video.files.iter().position(|f| f.quality == *app.player.quality.borrow()).unwrap_or(0);
    let audio = video
        .audios
        .iter()
        .position(|a| a.author.as_ref().is_some_and(|x| !x.title.is_empty() && x.title == *app.player.voice.borrow()))
        .unwrap_or(0);
    let now = Now { item: item.clone(), season, video: video.clone(), file, audio };
    let Some(url) = now.url() else {
        show_error(&ui, "у этого видео нет потока");
        return;
    };
    save_position(app);
    let (title, _) = split(&item.title);
    ui.set_player_title(title.into());
    ui.set_player_subtitle(match season {
        Some(s) => format!("Сезон {s}, серия {} · {}", video.number, video.title).into(),
        None => item.year.to_string().into(),
    });
    ui.set_player_time(resume as f32);
    ui.set_player_duration(video.duration as f32);
    ui.set_player_paused(false);
    ui.set_player_buffering(true);
    ui.set_player_error("".into());
    ui.set_player_has_next(next_of(item, season, video.number).is_some());
    let model = |v: Vec<String>| ModelRc::from(Rc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>())));
    ui.set_player_audios(model(video.audios.iter().map(voice_name).collect()));
    ui.set_player_audio(audio as i32);
    ui.set_player_qualities(model(video.files.iter().map(|f| f.quality.clone()).collect()));
    ui.set_player_quality(file as i32);
    let mut subs = vec!["Выключены".to_string()];
    subs.extend(subtitles(&video).into_iter().map(|s| s.1));
    ui.set_player_subs(model(subs));
    ui.set_player_sub(0);
    app.player.sub.set(0);
    app.player.sub_ids.borrow_mut().clear();
    ui.set_screen(3);
    app.player.marked.set(resume as f64);
    app.player.kept.set(resume as f64);
    app.player.watched_sent.set(video.watched == 1);
    *app.player.now.borrow_mut() = Some(now);
    let start_at = if resume > 5 { (resume - 3).to_string() } else { "none".into() };
    let was_trailer = app.player.trailer.replace(false);
    app.player.trailer_wait.stop();
    ui.set_trailer(false);
    send(move |mpv| {
        if was_trailer {
            whole_window(mpv);
            mpv.set("mute", "no");
        }
        mpv.set("pause", "no");
        mpv.set("start", &start_at);
    });
    if app.player.render.borrow().is_some() {
        load(url);
    } else {
        // The first play: the render context comes with the next frame.
        *app.player.pending.borrow_mut() = Some(url);
        ui.window().request_redraw();
    }
}

fn load(url: String) {
    send(move |mpv| {
        if let Err(e) = mpv.command(&["loadfile", &url, "replace"]) {
            if let Some(w) = WINDOW.get() {
                on_ui(w, move |ui| show_error(&ui, &e));
            }
        }
    });
}

fn show_error(ui: &AppWindow, e: &str) {
    ui.set_player_error(format!("Не удалось включить видео: {e}").into());
    ui.set_player_buffering(false);
    ui.set_screen(3);
}

fn event(app: &Rc<App>, ev: Ev) {
    let Some(ui) = app.ui.upgrade() else { return };
    if app.player.trailer.get() {
        // The banner's trailer: shown once it plays, gone when it ends.
        match ev {
            Ev::Restarted => ui.set_trailer(true),
            Ev::Prop(name, v) if name == "eof-reached" && v > 0.5 => stop_trailer(app),
            Ev::Prop(name, v) if name == "mute" => ui.set_trailer_muted(v > 0.5),
            Ev::Failed => stop_trailer(app),
            _ => {}
        }
        return;
    }
    if ui.get_screen() != 3 {
        return;
    }
    match ev {
        Ev::Prop(name, v) => match name.as_str() {
            "time-pos" if v.is_finite() => {
                ui.set_player_time(v as f32);
                progress(app, v);
            }
            "duration" if v.is_finite() && v > 0. => ui.set_player_duration(v as f32),
            "pause" => ui.set_player_paused(v > 0.5),
            "volume" if v.is_finite() => ui.set_player_level(v as f32),
            "mute" => ui.set_player_muted(v > 0.5),
            "paused-for-cache" | "seeking" => ui.set_player_buffering(v > 0.5),
            "eof-reached" if v > 0.5 => ended(app),
            _ => {}
        },
        Ev::Loaded => {
            // kino.pub's subtitles join as tracks (each load: a reload drops
            // them); the ones picked come back on.
            let subs = app.player.now.borrow().as_ref().map(|n| subtitles(&n.video)).unwrap_or_default();
            let picked = app.player.sub.get();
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
                    on_ui(w, move |_| with_app(|app| *app.player.sub_ids.borrow_mut() = ids));
                }
            });
        }
        Ev::Restarted => ui.set_player_buffering(false),
        Ev::Failed => show_error(&ui, "поток не открылся"),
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

/// Another voice: the same place, reloaded.
pub fn pick_audio(app: &Rc<App>, i: i32) {
    let voice = {
        let mut now = app.player.now.borrow_mut();
        let Some(now) = now.as_mut() else { return };
        let Some(a) = now.video.audios.get(i as usize) else { return };
        let voice = a.author.as_ref().map(|a| a.title.clone()).unwrap_or_default();
        now.audio = i as usize;
        voice
    };
    *app.player.voice.borrow_mut() = voice;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_audio(i);
    }
    reload(app);
}

pub fn pick_sub(app: &Rc<App>, i: i32) {
    let id = if i <= 0 { None } else { app.player.sub_ids.borrow().get(i as usize - 1).copied() };
    if i > 0 && id.is_none() {
        return;
    }
    app.player.sub.set(i.max(0));
    send(move |mpv| mpv.set("sid", &id.map_or("no".into(), |x| x.to_string())));
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_sub(i.max(0));
    }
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
    *app.player.quality.borrow_mut() = quality;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_quality(i);
    }
    reload(app);
}

/// The current video again from where it is: a voice or a quality changed.
fn reload(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let Some(url) = app.player.now.borrow().as_ref().and_then(Now::url) else { return };
    let at = ui.get_player_time().max(0.);
    ui.set_player_buffering(true);
    send(move |mpv| mpv.set("start", &format!("{at:.1}")));
    load(url);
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

pub fn toggle_pause(_app: &Rc<App>) {
    send(|mpv| {
        let _ = mpv.command(&["cycle", "pause"]);
    });
}

pub fn seek(_app: &Rc<App>, to: f32) {
    send(move |mpv| {
        let _ = mpv.command(&["seek", &to.max(0.).to_string(), "absolute"]);
    });
}

pub fn step(_app: &Rc<App>, by: f32) {
    send(move |mpv| {
        let _ = mpv.command(&["seek", &by.to_string(), "relative"]);
    });
}

pub fn volume(_app: &Rc<App>, by: i32) {
    send(move |mpv| {
        let _ = mpv.command(&["add", "volume", &by.to_string()]);
    });
}

pub fn toggle_fullscreen(app: &Rc<App>) {
    if let Some(ui) = app.ui.upgrade() {
        let on = !ui.get_player_fullscreen();
        ui.window().set_fullscreen(on);
        ui.set_player_fullscreen(on);
    }
}

/// Back to the title's page; kino.pub learns where it stopped.
pub fn close(app: &Rc<App>) {
    save_position(app);
    app.player.pending.borrow_mut().take();
    send(|mpv| {
        let _ = mpv.command(&["stop"]);
    });
    app.player.now.borrow_mut().take();
    if let Some(ui) = app.ui.upgrade() {
        if ui.get_player_fullscreen() {
            ui.window().set_fullscreen(false);
            ui.set_player_fullscreen(false);
        }
        ui.set_screen(2);
    }
    // The page's progress and «continue» are stale now: read them again.
    crate::detail::refresh(app);
    crate::home::progress_changed(app);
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
    let has_next = {
        let now = app.player.now.borrow();
        now.as_ref().is_some_and(|n| next_of(&n.item, n.season, n.video.number).is_some())
    };
    if has_next { next(app) } else { close(app) }
}

/// Where the viewer is: into the library every 5 s (the app's own
/// «continue» reads it), to kino.pub every 30 s through the outbox, and
/// once «watched» at 90 %.
fn progress(app: &Rc<App>, t: f64) {
    if (t - app.player.kept.get()).abs() >= 5. {
        app.player.kept.set(t);
        keep(app, t, false);
    }
    if (t - app.player.marked.get()).abs() >= 30. {
        app.player.marked.set(t);
        send_mark(app, t);
    }
    let watched = {
        let now = app.player.now.borrow();
        let Some(now) = now.as_ref() else { return };
        let d = now.video.duration as f64;
        !app.player.watched_sent.get() && d > 0. && t >= d * 0.9
    };
    if watched {
        app.player.watched_sent.set(true);
        keep(app, t, true);
        let now = app.player.now.borrow();
        let Some(now) = now.as_ref() else { return };
        let mut q = vec![("id", now.item.id.to_string()), ("video", now.video.number.to_string())];
        if let Some(s) = now.season {
            q.push(("season", s.to_string()));
        }
        app.library.queue("watching/toggle", &q);
        crate::library_sync::outbox();
    }
}

/// Where the viewer is now, as last reported by mpv.
fn save_position(app: &Rc<App>) {
    if app.player.now.borrow().is_some()
        && let Some(ui) = app.ui.upgrade()
    {
        let t = f64::from(ui.get_player_time());
        keep(app, t, false);
        send_mark(app, t);
    }
}

/// The position into the library.
fn keep(app: &Rc<App>, t: f64, watched: bool) {
    let now = app.player.now.borrow();
    let Some(now) = now.as_ref() else { return };
    let done = watched || app.player.watched_sent.get() && now.video.watched == 1;
    app.library.put_progress(&kinopub_core::library::Progress {
        item: now.item.id,
        season: now.season.unwrap_or(0),
        video: now.video.number,
        time: t as i64,
        duration: now.video.duration,
        watched: done,
        changed: kinopub_core::library::now(),
    });
}

/// The position to kino.pub, through the outbox (it waits for the network).
fn send_mark(app: &Rc<App>, t: f64) {
    let now = app.player.now.borrow();
    let Some(now) = now.as_ref() else { return };
    let mut q = vec![("id", now.item.id.to_string()), ("video", now.video.number.to_string())];
    if let Some(s) = now.season {
        q.push(("season", s.to_string()));
    }
    q.push(("time", (t as i64).to_string()));
    app.library.queue("watching/marktime", &q);
    crate::library_sync::outbox();
}

/// The picture over the whole window again (after a trailer).
fn whole_window(mpv: &mpv::Mpv) {
    for side in ["left", "right", "top", "bottom"] {
        mpv.set(&format!("video-margin-ratio-{side}"), "0");
    }
    mpv.set("panscan", "0");
}

/// The banner shows title `id`: its trailer plays after a moment on it
/// (silent unless the viewer turned the sound on), in the banner.
pub fn hero_shown(app: &Rc<App>, id: i32) {
    stop_trailer(app);
    let Some(ui) = app.ui.upgrade() else { return };
    if ui.get_screen() != 1 || ui.get_tab() == 4 || id <= 0 {
        return;
    }
    app.player.trailer_for.set(i64::from(id));
    let weak = Rc::downgrade(app);
    app.player.trailer_wait.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(2500), move || {
        let Some(app) = weak.upgrade() else { return };
        let id = app.player.trailer_for.get();
        let (client, w) = (app.client.clone(), app.ui.clone());
        std::thread::spawn(move || {
            let url = client
                .get_json("items/trailer", &[("id", id.to_string())])
                .ok()
                .and_then(|v| v["trailer"].as_array()?.first()?["url"].as_str().map(str::to_string));
            if let Some(url) = url {
                on_ui(&w, move |_| with_app(|app| start_trailer(app, id, url)));
            }
        });
    });
}

fn start_trailer(app: &Rc<App>, id: i64, url: String) {
    let Some(ui) = app.ui.upgrade() else { return };
    // Moved on meanwhile: another title, page or the player.
    if app.player.trailer_for.get() != id || ui.get_screen() != 1 || ui.get_tab() == 4 || app.player.now.borrow().is_some() {
        return;
    }
    if start().is_err() {
        return;
    }
    app.player.trailer.set(true);
    let muted = ui.get_trailer_muted();
    let bottom = banner_margin(&ui);
    send(move |mpv| {
        mpv.set("mute", if muted { "yes" } else { "no" });
        mpv.set("start", "none");
        mpv.set("pause", "no");
        mpv.set("video-margin-ratio-bottom", &format!("{bottom:.4}"));
        // Cropped to fill the banner, as the art.
        mpv.set("panscan", "1.0");
    });
    if app.player.render.borrow().is_some() {
        load(url);
    } else {
        *app.player.pending.borrow_mut() = Some(url);
    }
    ui.window().request_redraw();
}

/// The window below the banner, as a share of its height.
fn banner_margin(ui: &AppWindow) -> f32 {
    let h = ui.window().size().height as f32 / ui.window().scale_factor();
    let hero = ui.get_hero_height();
    if h > 0. { (1. - hero / h).clamp(0., 0.95) } else { 0. }
}

/// The window was resized: the trailer keeps to the banner.
pub fn fit_trailer(app: &Rc<App>) {
    if !app.player.trailer.get() {
        return;
    }
    let Some(ui) = app.ui.upgrade() else { return };
    let bottom = banner_margin(&ui);
    send(move |mpv| mpv.set("video-margin-ratio-bottom", &format!("{bottom:.4}")));
}

/// No trailer (another page, a title opened, the player).
pub fn stop_trailer(app: &Rc<App>) {
    app.player.trailer_wait.stop();
    if app.player.trailer.replace(false) {
        send(|mpv| {
            let _ = mpv.command(&["stop"]);
            whole_window(mpv);
        });
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.set_trailer(false);
    }
}

pub fn trailer_mute(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let muted = !ui.get_trailer_muted();
    ui.set_trailer_muted(muted);
    if app.player.trailer.get() {
        send(move |mpv| mpv.set("mute", if muted { "yes" } else { "no" }));
    }
}

/// The episode after (season, number): the next in the season, or the first
/// of the next season.
fn next_of(item: &Item, season: Option<i32>, number: i32) -> Option<(i32, i32)> {
    let s = season?;
    let all: Vec<(i32, i32)> = item.seasons.iter().flat_map(|x| x.episodes.iter().map(move |e| (x.number, e.number))).collect();
    let at = all.iter().position(|p| *p == (s, number))?;
    all.get(at + 1).copied()
}

fn split(t: &str) -> (String, String) {
    match t.split_once(" / ") {
        Some((a, b)) => (a.trim().into(), b.trim().into()),
        None => (t.trim().into(), String::new()),
    }
}

/// «rus» → «Русский».
pub fn lang_name(code: &str) -> String {
    match code {
        "rus" | "ru" => "Русский",
        "eng" | "en" => "Английский",
        "ukr" | "uk" => "Украинский",
        "jpn" | "ja" => "Японский",
        "kor" | "ko" => "Корейский",
        "fra" | "fre" | "fr" => "Французский",
        "deu" | "ger" | "de" => "Немецкий",
        "spa" | "es" => "Испанский",
        "ita" | "it" => "Итальянский",
        "por" | "pt" => "Португальский",
        "" => "Без названия",
        other => return other.to_string(),
    }
    .into()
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
