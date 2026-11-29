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
    gl: RefCell<Option<crate::gl::Gl>>,
    frame: RefCell<Option<crate::gl::Frame>>,
    /// A frame was drawn this round (mpv is told it went on screen).
    drawn: Cell<bool>,
    /// The player closed: its last frame to keep (as this video's still),
    /// then the texture to drop (a new video starts black, not with the
    /// old one's last frame).
    still_key: RefCell<Option<String>>,
    /// The stream tried now: 0 the master with every voice (hls4), 1 the
    /// voice's own (hls), 2 the plain file (http), 9 the saved file. Some titles' own
    /// streams answer 403 while the others play (as on the site).
    fallback: Cell<u8>,
    clear_frame: Cell<bool>,
    /// When the saved part was last looked at (s of the video).
    saved_at: Cell<f64>,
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
    /// The voices joined as tracks for switching without a reload: kino.pub's
    /// audio index → mpv's track id (the stream's own voice included).
    voice_tracks: RefCell<std::collections::HashMap<i32, i64>>,
    /// The episode queued after this one in mpv's playlist (preloaded near
    /// the end): (season, number).
    queued: Cell<Option<(Option<i32>, i32)>>,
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

/// mpv's properties heard of (an event names one by its place here, +1).
const WATCHED: [(&str, std::ffi::c_int); 12] = [
    ("time-pos", mpv::FORMAT_DOUBLE),
    ("duration", mpv::FORMAT_DOUBLE),
    ("pause", mpv::FORMAT_FLAG),
    ("paused-for-cache", mpv::FORMAT_FLAG),
    ("eof-reached", mpv::FORMAT_FLAG),
    ("seeking", mpv::FORMAT_FLAG),
    ("volume", mpv::FORMAT_DOUBLE),
    ("mute", mpv::FORMAT_FLAG),
    ("playlist-pos", mpv::FORMAT_DOUBLE),
    ("dwidth", mpv::FORMAT_DOUBLE),
    ("dheight", mpv::FORMAT_DOUBLE),
    ("demuxer-cache-time", mpv::FORMAT_DOUBLE),
];

/// The time and how far ahead is read change with every frame: told to the
/// UI this often (the last value always, a moment later).
const THIN: std::time::Duration = std::time::Duration::from_millis(200);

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
            // Frames are timed by mpv's core, not by waiting in the draw.
            ("video-timing-offset", "0"),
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
        for (i, (name, format)) in WATCHED.iter().enumerate() {
            mpv.observe(i as u64 + 1, name, *format);
        }
        Ok(mpv)
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// The window goes (into the tray, or the app ends): out of full screen and
/// picture in picture, the film's place kept and paused, a trailer stopped.
pub fn before_hide(app: &Rc<App>) {
    crate::pip::leave(app);
    if let Some(ui) = app.ui.upgrade()
        && ui.get_player_fullscreen()
    {
        toggle_fullscreen(app);
    }
    if playing(app) {
        save_position(app);
        send(|mpv| mpv.set("pause", "yes"));
        if let Some(ui) = app.ui.upgrade() {
            ui.set_player_paused(true);
        }
    }
    stop_trailer(app);
}

/// What is open in the player: (title, season — 0 for a film —, number).
pub fn loaded(app: &Rc<App>) -> Option<(i64, i64, i64)> {
    let now = app.player.now.borrow();
    let n = now.as_ref()?;
    Some((n.item.id, n.season.unwrap_or(0) as i64, n.video.number as i64))
}

/// To `t` s exactly (a room's place).
pub fn seek_exact(t: f64) {
    send(move |mpv| {
        let _ = mpv.command(&["seek", &t.max(0.).to_string(), "absolute+exact"]);
    });
}

/// The playing speed (a room's gentle catching up; 1 is normal).
pub fn set_speed(speed: f64) {
    send(move |mpv| mpv.set("speed", &format!("{speed:.2}")));
}

/// Paused or playing (a room's state), not toggled.
pub fn set_paused(paused: bool) {
    send(move |mpv| mpv.set("pause", if paused { "yes" } else { "no" }));
}

/// A film or an episode is open in the player.
pub fn playing(app: &Rc<App>) -> bool {
    app.player.now.borrow().is_some()
}

/// Loads libmpv (122 MB) and starts mpv in the background, so the first
/// trailer or film does not wait for it on the UI thread.
pub fn warm_up() {
    let _ = std::thread::Builder::new().name("mpv warm-up".into()).spawn(|| {
        let _ = mpv_get();
        crate::timing("mpv ready");
    });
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

/// Waiting for a file's first frame: until then the window keeps drawing
/// (mpv's core may wait on a render call while it sets the video up).
static WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Hooks mpv's drawing into the window; call once before `run`. mpv draws
/// each new frame into a texture of its own, which the UI shows as an image
/// wherever the video goes (the player, a banner, a card).
pub fn attach(ui: &AppWindow) {
    let _ = WINDOW.set(ui.as_weak());
    let weak = ui.as_weak();
    let r = ui.window().set_rendering_notifier(move |state, api| {
        use slint::{GraphicsAPI, RenderingState};
        with_app(|app| match state {
            RenderingState::BeforeRendering => {
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| crate::timing("first frame"));
                let Some(ui) = weak.upgrade() else { return };
                let GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
                keep_and_clear(app, &ui);
                if ui.get_screen() != 3 && !app.player.trailer.get() {
                    return;
                }
                let mut gl = app.player.gl.borrow_mut();
                if gl.is_none() {
                    *gl = crate::gl::Gl::load(get_proc_address);
                }
                let Some(gl) = gl.as_ref() else { return };
                let mut render = app.player.render.borrow_mut();
                if render.is_none()
                    && let Ok(mpv) = mpv_get()
                {
                    match mpv.render_context(get_proc_address) {
                        Ok(r) => {
                            r.on_update(frame_due);
                            *render = Some(r);
                        }
                        Err(e) => ui.set_player_error(e.into()),
                    }
                }
                let Some(r) = render.as_ref() else { return };
                if let Some(url) = app.player.pending.borrow_mut().take() {
                    load(url);
                }
                // The texture as big as where the video shows, in pixels.
                let (w, h) = video_size(&ui, app);
                let mut frame = app.player.frame.borrow_mut();
                let new = frame.as_ref().is_none_or(|f| f.w != w || f.h != h);
                if new {
                    if let Some(f) = frame.take() {
                        f.delete(gl);
                    }
                    *frame = Some(crate::gl::Frame::new(gl, w, h));
                }
                let Some(f) = frame.as_ref() else { return };
                // Only a new frame is drawn (the UI redraws for itself too).
                if new || r.update() & 1 != 0 {
                    let t0 = std::time::Instant::now();
                    crate::gl::around(gl, || r.draw(f.fbo, w as i32, h as i32));
                    fps_note(t0.elapsed());
                    // A card's cached layer is redrawn by this (see TallCard).
                    if app.player.trailer.get() && app.player.trailer_screen.get() == 4 {
                        ui.set_video_tick(ui.get_video_tick().wrapping_add(1));
                    }
                    app.player.drawn.set(true);
                    if new {
                        app.player.bars.borrow_mut().clear();
                        ui.set_video_crop_top(0);
                        ui.set_video_crop_bottom(0);
                    }
                    // A trailer's baked-in bars: looked for once a second,
                    // cut off as the last three looks agree (the smallest).
                    let due = app.player.bars_at.get().is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(1));
                    if app.player.trailer.get() && due {
                        app.player.bars_at.set(Some(std::time::Instant::now()));
                        let mut seen = app.player.bars.borrow_mut();
                        seen.push_back(crate::gl::bars(gl, f));
                        if seen.len() > 3 {
                            seen.pop_front();
                        }
                        if seen.len() == 3 {
                            let mt = seen.iter().map(|s| s.0).min().unwrap_or(0);
                            let mb = seen.iter().map(|s| s.1).min().unwrap_or(0);
                            // Thin ones are the picture's own dark edge.
                            let cut = |v: u32| if v > f.h / 40 { v as i32 + 2 } else { 0 };
                            ui.set_video_crop_top(cut(mt));
                            ui.set_video_crop_bottom(cut(mb));
                        }
                    }
                }
                if new && let Some(tex) = std::num::NonZeroU32::new(f.tex) {
                    // SAFETY: the texture lives in this window's context until replaced.
                    let image = unsafe { slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(tex, (w, h).into()) }.build();
                    ui.set_video_frame(image);
                }
            }
            RenderingState::AfterRendering => {
                fps_note(std::time::Duration::ZERO);
                if app.player.drawn.replace(false)
                    && let Some(r) = app.player.render.borrow().as_ref()
                {
                    r.swapped();
                }
                let active = weak.upgrade().is_some_and(|ui| ui.get_screen() == 3) || app.player.trailer.get();
                if active && WAITING.load(std::sync::atomic::Ordering::Relaxed) {
                    let w = weak.clone();
                    slint::Timer::single_shot(std::time::Duration::from_millis(8), move || {
                        if let Some(ui) = w.upgrade() {
                            ui.window().request_redraw();
                        }
                    });
                }
                if let (Some((path, quit)), GraphicsAPI::NativeOpenGL { get_proc_address }, Some(ui)) =
                    (GL_SHOT.lock().unwrap().take(), api, weak.upgrade())
                {
                    let size = ui.window().size();
                    read_frame(get_proc_address, size.width, size.height, &path);
                    // mpv's own picture is written on its thread.
                    if quit {
                        slint::Timer::single_shot(std::time::Duration::from_millis(2000), || {
                            let _ = slint::quit_event_loop();
                        });
                    }
                }
            }
            RenderingState::RenderingTeardown => {
                if let (Some(gl), Some(f)) = (app.player.gl.borrow().as_ref(), app.player.frame.borrow_mut().take()) {
                    f.delete(gl);
                }
                app.player.render.borrow_mut().take();
                app.player.gl.borrow_mut().take();
            }
            _ => {}
        })
    });
    if let Err(e) = r {
        eprintln!("player: no OpenGL rendering notifier: {e:?}");
    }
}

/// After the player closed (or before a new video): the last frame saved as
/// the video's still, the texture dropped.
fn keep_and_clear(app: &Rc<App>, ui: &AppWindow) {
    let key = app.player.still_key.borrow_mut().take();
    if key.is_none() && !app.player.clear_frame.get() {
        return;
    }
    let gl = app.player.gl.borrow();
    let Some(gl) = gl.as_ref() else {
        app.player.clear_frame.set(false);
        return;
    };
    if let Some(key) = key
        && let Some(f) = app.player.frame.borrow().as_ref()
    {
        let (px, w, h) = (crate::gl::read_rgba(gl, f), f.w, f.h);
        std::thread::spawn(move || save_still(&key, px, w, h));
    }
    if app.player.clear_frame.replace(false) {
        if let Some(f) = app.player.frame.borrow_mut().take() {
            f.delete(gl);
        }
        ui.set_video_frame(Default::default());
        app.player.video_w.set(0.);
        app.player.video_h.set(0.);
    }
}

fn stills_dir() -> std::path::PathBuf {
    crate::data_dir().join("frames")
}

/// A video's still: title, season, episode.
fn still_key(n: &Now) -> String {
    format!("{}-{}-{}", n.item.id, n.season.unwrap_or(0), n.video.number)
}

/// The still saved (960 px wide), the oldest gone past 300.
fn save_still(key: &str, px: Vec<u8>, w: u32, h: u32) {
    let Some(img) = image::RgbaImage::from_raw(w, h, px) else { return };
    // A black frame (nothing shown yet) is no still.
    if img.pixels().step_by(97).all(|p| p[0] < 12 && p[1] < 12 && p[2] < 12) {
        return;
    }
    let img = if w > 960 { image::imageops::resize(&img, 960, h * 960 / w, image::imageops::FilterType::Triangle) } else { img };
    let dir = stills_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = image::DynamicImage::ImageRgba8(img).to_rgb8().save(dir.join(format!("{key}.jpg")));
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() > 300 {
        files.sort();
        for (_, p) in files.iter().take(files.len() - 300) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The still kept for a video (shown while it opens), if any.
fn load_still(key: &str) -> Option<slint::Image> {
    let img = image::open(stills_dir().join(format!("{key}.jpg"))).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
    Some(slint::Image::from_rgba8(buf))
}

/// KINOPUB_FPS: once a second, the UI's frames and the slowest video draw.
fn fps_note(draw: std::time::Duration) {
    use std::sync::Mutex;
    static S: Mutex<Option<(std::time::Instant, u32, u32, std::time::Duration)>> = Mutex::new(None);
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("KINOPUB_FPS").is_some()) {
        return;
    }
    let mut s = S.lock().unwrap();
    let e = s.get_or_insert((std::time::Instant::now(), 0, 0, std::time::Duration::ZERO));
    if draw > std::time::Duration::ZERO {
        e.2 += 1;
        e.3 = e.3.max(draw);
    } else {
        e.1 += 1;
    }
    if e.0.elapsed() >= std::time::Duration::from_secs(1) {
        eprintln!("fps: ui {} video {} slowest draw {:?}", e.1, e.2, e.3);
        *e = (std::time::Instant::now(), 0, 0, std::time::Duration::ZERO);
    }
}

impl State {
    /// The picture's shown size (0 until known).
    pub fn video_w(&self) -> f32 {
        self.video_w.get()
    }
    pub fn video_h(&self) -> f32 {
        self.video_h.get()
    }
}

/// The video's texture size, px, in the picture's own shape: fitted into
/// the window for the player; as wide as the window for a trailer (the
/// banner crops it to fill). Never past 1920 wide: lighter.
fn video_size(ui: &AppWindow, app: &Rc<App>) -> (u32, u32) {
    let win = ui.window().size();
    let (vw, vh) = (app.player.video_w.get(), app.player.video_h.get());
    let aspect = if vw > 0. && vh > 0. { vw / vh } else { 16. / 9. };
    let (ww, wh) = (win.width.max(1) as f32, win.height.max(1) as f32);
    let (w, h) = if ui.get_screen() == 3 && !app.player.trailer.get() {
        if ww / wh > aspect { (wh * aspect, wh) } else { (ww, ww / aspect) }
    } else if app.player.trailer_screen.get() == 4 {
        // A card (300 × 380 px, cropped): enough for it at 200 %.
        let h = 760. * ui.window().scale_factor().min(2.) / 2.;
        (h * aspect, h)
    } else {
        (ww, ww / aspect)
    };
    let k = (1920. / w).min(1.);
    (((w * k) as u32).max(16), ((h * k) as u32).max(16))
}

/// A picture of the next frame as drawn (video and UI), for checks: Slint's
/// own snapshot draws the UI alone.
/// A picture of the window to save on the next frame; and then quit.
static GL_SHOT: Mutex<Option<(std::ffi::OsString, bool)>> = Mutex::new(None);

pub fn shot_frame(ui: &AppWindow, path: &std::ffi::OsStr) {
    // And mpv's own picture of the decoded frame, beside it.
    let raw = std::path::Path::new(path).with_extension("mpv.png").to_string_lossy().into_owned();
    send(move |mpv| {
        let _ = mpv.command(&["screenshot-to-file", &raw, "video"]);
    });
    *GL_SHOT.lock().unwrap() = Some((path.to_owned(), true));
    ui.window().request_redraw();
}

/// A picture of the window as drawn (any screen) on the next frame; the
/// app goes on (checks).
pub fn shot_window(ui: &AppWindow, path: &std::ffi::OsStr) {
    *GL_SHOT.lock().unwrap() = Some((path.to_owned(), false));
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
    let tell = |ev: Ev| {
        if let Some(w) = WINDOW.get() {
            on_ui(w, move |_| with_app(|app| event(app, ev)));
        }
    };
    std::thread::spawn(move || {
        // The thinned ones: when last told, and a value held back since.
        let mut thin: [(std::time::Instant, Option<f64>); 2] = [(std::time::Instant::now() - THIN, None); 2];
        let flush = |thin: &mut [(std::time::Instant, Option<f64>); 2], all: bool| {
            for (slot, name) in [(0, "time-pos"), (1, "demuxer-cache-time")] {
                if (all || thin[slot].0.elapsed() >= THIN)
                    && let Some(v) = thin[slot].1.take()
                {
                    thin[slot].0 = std::time::Instant::now();
                    tell(Ev::Prop(name, v));
                }
            }
        };
        loop {
            // A value held back: not longer than the pace.
            let held = thin.iter().any(|t| t.1.is_some());
            let Some(e) = mpv.wait_event(if held { 0.05 } else { -1. }) else {
                flush(&mut thin, false);
                continue;
            };
            let ev = match e.event_id {
                mpv::EVENT_SHUTDOWN => return,
                mpv::EVENT_PROPERTY_CHANGE => {
                    let p = unsafe { &*(e.data as *const mpv::mpv_event_property) };
                    let Some((name, _)) = (e.reply_userdata as usize).checked_sub(1).and_then(|i| WATCHED.get(i)) else { continue };
                    let Some(v) = mpv::property_value(p) else { continue };
                    let slot = match *name {
                        "time-pos" => Some(0),
                        "demuxer-cache-time" => Some(1),
                        _ => None,
                    };
                    if let Some(slot) = slot {
                        if thin[slot].0.elapsed() < THIN {
                            thin[slot].1 = Some(v);
                            continue;
                        }
                        thin[slot] = (std::time::Instant::now(), None);
                    }
                    Ev::Prop(name, v)
                }
                mpv::EVENT_FILE_LOADED => Ev::Loaded,
                mpv::EVENT_PLAYBACK_RESTART => Ev::Restarted,
                mpv::EVENT_END_FILE => {
                    let end = unsafe { &*(e.data as *const mpv::mpv_event_end_file) };
                    match end.reason {
                        mpv::END_ERROR => Ev::Failed,
                        mpv::END_EOF => Ev::Ended,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            // In mpv's order: what was held goes first.
            flush(&mut thin, true);
            tell(ev);
        }
    });
}

enum Ev {
    Prop(&'static str, f64),
    Loaded,
    Restarted,
    Failed,
    /// A file played to its end (or to `end`).
    Ended,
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
    app.player.trailer.set(false);
    app.player.trailer_wait.stop();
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
    if app.player.render.borrow().is_some() {
        load(url);
    } else {
        // The first play: the render context comes with the next frame.
        *app.player.pending.borrow_mut() = Some(url);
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

/// A trailer's read-ahead: small (it is short, and seen in passing).
fn trailer_cache(mpv: &mpv::Mpv) {
    // 720p is plenty for a banner or a card.
    mpv.set("hls-bitrate", "3500000");
    mpv.set("cache-on-disk", "no");
    mpv.set("demuxer-max-bytes", "32MiB");
    mpv.set("demuxer-max-back-bytes", "8MiB");
    mpv.set("demuxer-readahead-secs", "20");
    mpv.set("prefetch-playlist", "no");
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
            *app.player.voice.borrow_mut() = voice;
        }
        if !quality.is_empty() {
            *app.player.quality.borrow_mut() = quality;
        }
        sub_name = Some(sub);
    }
    let ui = app.ui.upgrade()?;
    let video = match season {
        Some(s) => item.seasons.iter().find(|x| x.number == s).and_then(|x| x.episodes.iter().find(|e| e.number == number)),
        None => item.videos.iter().find(|v| v.number == number).or(item.videos.first()),
    };
    let video = video.cloned()?;
    // The quality and the voice chosen before, where this video has them.
    let file = pick_file(&video, &app.player.quality.borrow());
    let audio = video
        .audios
        .iter()
        .position(|a| a.author.as_ref().is_some_and(|x| !x.title.is_empty() && x.title == *app.player.voice.borrow()))
        .unwrap_or(0);
    let now = Now { item: item.clone(), season, video: video.clone(), file, audio };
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
    ui.set_player_has_next(next_of(item, season, video.number).is_some());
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
    app.player.sub.set(sub);
    app.player.sub_ids.borrow_mut().clear();
    ui.set_screen(3);
    app.player.marked.set(resume as f64);
    app.player.kept.set(resume as f64);
    app.player.watched_sent.set(video.watched == 1);
    app.player.voice_tracks.borrow_mut().clear();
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
    app.player.clear_frame.set(true);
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
    mpv.set("aid", &if level == 0 || level == 2 { voice.to_string() } else { "auto".to_string() });
    mpv.set("edition", &if level == 0 { file.to_string() } else { "auto".to_string() });
}

/// Bumped by every load: voices joined for an older file are not added.
static LOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn load(url: String) {
    LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    crate::with_app(|app| {
        app.player.bars.borrow_mut().clear();
        if let Some(ui) = app.ui.upgrade() {
            ui.set_video_crop_top(0);
            ui.set_video_crop_bottom(0);
        }
    });
    WAITING.store(true, std::sync::atomic::Ordering::Relaxed);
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
    // The picture's shape: the texture follows it.
    if let Ev::Prop(name, v) = &ev
        && (*name == "dwidth" || *name == "dheight")
    {
        if v.is_finite() && *v > 0. {
            let cell = if *name == "dwidth" { &app.player.video_w } else { &app.player.video_h };
            cell.set(*v as f32);
            ui.window().request_redraw();
            // Picture in picture takes the picture's shape (no bars).
            if ui.get_pip() {
                crate::pip::reshape(app);
            }
        }
        return;
    }
    if app.player.trailer.get() {
        // The banner's trailer: shown once it plays, gone when it ends.
        match ev {
            Ev::Restarted => {
                WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
                ui.set_trailer(true);
            }
            Ev::Prop(name, v) if name == "eof-reached" && v > 0.5 => {
                let card = app.player.trailer_screen.get() == 4;
                stop_trailer(app);
                if card {
                    next_card(app, false);
                }
            }
            Ev::Prop(name, v) if name == "mute" => ui.set_trailer_muted(v > 0.5),
            Ev::Failed | Ev::Ended => {
                let card = app.player.trailer_screen.get() == 4;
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
            "pause" => ui.set_player_paused(v > 0.5),
            "volume" if v.is_finite() => ui.set_player_level(v as f32),
            "mute" => ui.set_player_muted(v > 0.5),
            "paused-for-cache" => {
                ui.set_player_buffering(v > 0.5);
                crate::together::buffering(app, v > 0.5);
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
        Ev::Restarted => {
            WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
            ui.set_player_buffering(false);
            ui.set_player_has_frame(true);
            switched(app);
            crate::together::restarted(app);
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
    *app.player.voice.borrow_mut() = voice;
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_audio(i);
    }
    remember(app);
    // In the stream: switched in place; else its own stream, reloaded.
    let busy = app.player.switching.get() || app.player.switch_wait.running();
    if !busy && let Some(id) = app.player.voice_tracks.borrow().get(&index).copied() {
        send(move |mpv| mpv.set("aid", &id.to_string()));
        return;
    }
    switch(app);
}

/// The video again from the next kind of stream (where it was), the voice
/// picked by its number among the stream's tracks; false: none left.
fn fall_back(app: &Rc<App>) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    let next = {
        let now = app.player.now.borrow();
        let Some(n) = now.as_ref() else { return false };
        (app.player.fallback.get().saturating_add(1)..=2).find_map(|l| n.url_at(l).map(|u| (l, u, n.voice())))
    };
    let Some((level, url, voice)) = next else { return false };
    eprintln!("player: stream refused, trying kind {level}");
    app.player.fallback.set(level);
    let at = app.player.switch_at.get().unwrap_or_else(|| ui.get_player_time().max(0.));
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
fn join_voices(app: &Rc<App>) {
    app.player.voice_tracks.borrow_mut().clear();
    let level = app.player.fallback.get();
    let Some((count, current)) = app.player.now.borrow().as_ref().map(|n| (n.video.audios.len() as i32, n.voice())) else { return };
    // The full master and the plain file: track N is voice N (one
    // timeline: in step). A voice's own stream and the saved file have one.
    let all: Vec<(i32, i64)> = if level == 0 || level == 2 { (1..=count).map(|i| (i, i64::from(i))).collect() } else { vec![(current, 1)] };
    app.player.voice_tracks.borrow_mut().extend(all);
}




/// With preload: the next episode (or part) appended to mpv's playlist, so
/// mpv opens it before this one ends; other versions of a movie are not
/// «next».
fn queue_next(app: &Rc<App>) {
    // In a room the next episode comes with the room's state, not by itself.
    if crate::together::watching() {
        return;
    }
    if !crate::settings::get().preload {
        return;
    }
    let next = {
        let now = app.player.now.borrow();
        let Some(n) = now.as_ref() else { return };
        let Some((season, number)) = smart_next(&n.item, n.season, n.video.number) else { return };
        let video = match season {
            Some(s) => n.item.seasons.iter().find(|x| x.number == s).and_then(|x| x.episodes.iter().find(|e| e.number == number)),
            None => n.item.videos.iter().find(|v| v.number == number),
        };
        let Some(video) = video.cloned() else { return };
        let file = pick_file(&video, &app.player.quality.borrow());
        let audio = video
            .audios
            .iter()
            .position(|a| a.author.as_ref().is_some_and(|x| !x.title.is_empty() && x.title == *app.player.voice.borrow()))
            .unwrap_or(0);
        let next = Now { item: n.item.clone(), season, video, file, audio };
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
    let id = if i <= 0 { None } else { app.player.sub_ids.borrow().get(i as usize - 1).copied() };
    app.player.sub.set(i.max(0));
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
        None => (app.player.voice.borrow().clone(), app.player.quality.borrow().clone()),
    };
    let videos: Vec<Video> = match season {
        Some(s) => item.seasons.iter().filter(|x| x.number == s).flat_map(|x| x.episodes.iter().cloned()).collect(),
        None => item.videos.clone(),
    };
    let mut n = 0;
    for video in videos.into_iter().filter(|v| numbers.is_empty() || numbers.contains(&v.number)) {
        let file = pick_file(&video, &quality_pref);
        let audio = video.audios.iter().position(|a| a.author.as_ref().is_some_and(|x| !x.title.is_empty() && x.title == voice_pref)).unwrap_or(0);
        let now = Now { item: item.clone(), season, video, file, audio };
        if let Some(url) = now.url() {
            crate::downloads::fetch_now(now.key(), url);
            n += 1;
        }
    }
    n
}

/// The voice, quality and subtitles picked for this title, kept: its
/// episodes and the next visit start with them.
fn remember(app: &Rc<App>) {
    let now = app.player.now.borrow();
    let Some(n) = now.as_ref() else { return };
    let voice = n.video.audios.get(n.audio).and_then(|a| a.author.as_ref()).map(|a| a.title.clone()).unwrap_or_default();
    let quality = n.video.files.get(n.file).map(|f| f.quality.clone()).unwrap_or_default();
    let sub = match app.player.sub.get() {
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
    *app.player.quality.borrow_mut() = quality;
    remember(app);
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_quality(i);
    }
    switch(app);
}

/// A voice or quality picked: reloaded a moment later (picks in a row
/// load once, the last); while one loads, once more after it.
fn switch(app: &Rc<App>) {
    if app.player.switch_at.get().is_none()
        && let Some(ui) = app.ui.upgrade()
    {
        app.player.switch_at.set(Some(ui.get_player_time().max(0.)));
        ui.set_player_buffering(true);
    }
    if app.player.switching.get() {
        app.player.switch_again.set(true);
        return;
    }
    app.player.switch_wait.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(300), || {
        crate::with_app(|app| {
            app.player.switching.set(true);
            reload(app);
        });
    });
}

/// The switched video plays: the picks made meanwhile load now; the
/// episode's copies saved in other versions go (this one is kept).
fn switched(app: &Rc<App>) {
    if !app.player.switching.replace(false) {
        return;
    }
    if app.player.switch_again.replace(false) {
        app.player.switching.set(true);
        reload(app);
        return;
    }
    app.player.switch_at.set(None);
    // The other saved copies of the video go (a folder read: not here).
    if let Some(n) = app.player.now.borrow().as_ref() {
        let (prefix, key) = (format!("{}-{}-{}-", n.item.id, n.season.unwrap_or(0), n.video.number), n.key());
        crate::bg::run(move || crate::downloads::forget_others(&prefix, &key));
    }
}

/// A new video (or none): no switching carries over.
fn switch_reset(app: &Rc<App>) {
    app.player.switch_wait.stop();
    app.player.switching.set(false);
    app.player.switch_again.set(false);
    app.player.switch_at.set(None);
}

/// The current video again from where it is: a voice or a quality changed.
fn reload(app: &Rc<App>) {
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
    let at = app.player.switch_at.get().unwrap_or_else(|| ui.get_player_time().max(0.));
    kinopub_core::trace::note(&format!("player reload at {at:.1} file {file}"), std::time::Duration::ZERO);
    ui.set_player_buffering(true);
    send(move |mpv| {
        mpv.set("start", &format!("{at:.1}"));
        stream_opts(mpv, level, voice, file);
    });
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

/// The picture held down: twice as fast; let go: the speed picked again.
/// (Not in a room: the others would fall behind.)
pub fn hold_fast(app: &Rc<App>, on: bool) {
    if crate::together::watching() {
        return;
    }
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

pub fn toggle_pause(app: &Rc<App>) {
    if let Some(ui) = app.ui.upgrade() {
        crate::together::paused_here(app, !ui.get_player_paused(), ui.get_player_time() as f64);
    }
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

pub fn seek(app: &Rc<App>, to: f32) {
    crate::together::seeked_here(app, to as f64);
    send(move |mpv| {
        let _ = mpv.command(&["seek", &to.max(0.).to_string(), "absolute"]);
    });
}

pub fn step(app: &Rc<App>, by: f32) {
    if let Some(ui) = app.ui.upgrade() {
        crate::together::seeked_here(app, (ui.get_player_time() + by) as f64);
    }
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
    crate::together::left_player(app);
    crate::pip::leave(app);
    save_position(app);
    if let Some(n) = app.player.now.borrow().as_ref() {
        *app.player.still_key.borrow_mut() = Some(still_key(n));
        app.player.clear_frame.set(true);
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.window().request_redraw();
    }
    app.player.pending.borrow_mut().take();
    WAITING.store(false, std::sync::atomic::Ordering::Relaxed);
    send(|mpv| {
        let _ = mpv.command(&["stop"]);
    });
    app.player.now.borrow_mut().take();
    if let Some(ui) = app.ui.upgrade() {
        if ui.get_player_fullscreen() {
            crate::chrome::set_bare(false);
            crate::chrome::full_screen(false, true);
            ui.set_player_fullscreen(false);
        }
        ui.set_screen(2);
    }
    // The page's progress and «continue» are stale now: read them again.
    crate::detail::refresh(app);
    crate::home::progress_changed(app);
    crate::library_sync::mine();
}

pub fn next(app: &Rc<App>) {
    let now = app.player.now.borrow().clone();
    if let Some(now) = now
        && let Some((s, n)) = next_of(&now.item, now.season, now.video.number)
    {
        // In a room: everyone goes on (the room's state loads it here).
        if crate::together::episode_here(app, Some(s), n) {
            return;
        }
        play(app, &now.item, Some(s), n, 0);
    }
}

/// Played to the end: the next episode, or back to the page.
fn ended(app: &Rc<App>) {
    // In a room: the first one at the end moves everyone on.
    let now = app.player.now.borrow().clone();
    if let Some(n) = &now {
        let next = next_of(&n.item, n.season, n.video.number);
        if crate::together::ended_here(app, n.season, n.video.number, next) {
            return;
        }
    }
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

/// Where the viewer is: into the library every 5 s (the app's own
/// «continue» reads it), to kino.pub every 30 s through the outbox, and
/// once «watched» at 90 %.
fn progress(app: &Rc<App>, t: f64) {
    // How much of it is saved on disk (the seek bar's faint part), now and
    // then.
    if (t - app.player.saved_at.get()).abs() >= 2. {
        app.player.saved_at.set(t);
        let saved = if app.player.fallback.get() == LOCAL {
            1.
        } else {
            app.player.now.borrow().as_ref().and_then(|n| crate::downloads::progress(&n.key())).unwrap_or(0.)
        };
        if let Some(ui) = app.ui.upgrade() {
            ui.set_player_saved(saved);
        }
    }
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
        if !crate::settings::anonymous() {
            app.library.queue("watching/toggle", &q);
            crate::library_sync::outbox();
        }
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
    if watched {
        crate::library_sync::mine();
    }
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
    // Anonymous: the place stays here (the library has it).
    if crate::settings::anonymous() {
        return;
    }
    app.library.queue("watching/marktime", &q);
    crate::library_sync::outbox();
}

/// The banner shows title `id`: its trailer plays after a moment on it
/// (silent unless the viewer turned the sound on), in the banner.
pub fn hero_shown(app: &Rc<App>, id: i32) {
    let Some(ui) = app.ui.upgrade() else { return };
    // A card's trailer goes on; the banner scrolled away plays nothing.
    if app.player.trailer_screen.get() == 4 && (app.player.trailer.get() || app.player.trailer_wait.running()) {
        return;
    }
    // Back at the banner, its trailer still there: it just goes on.
    if app.player.trailer.get() && app.player.trailer_screen.get() == 1 && app.player.trailer_for.get() == i64::from(id) {
        send(|mpv| mpv.set("pause", "no"));
        return;
    }
    stop_trailer(app);
    if ui.get_home_scroll() < -60. {
        return;
    }
    if ui.get_screen() != 1 || ui.get_tab() == crate::home::SEARCH as i32 || id <= 0 {
        return;
    }
    wait_trailer(app, 1, i64::from(id), 2500);
}

/// A title's page shows `id`: its trailer behind the head after a moment.
pub fn page_shown(app: &Rc<App>, id: i64) {
    stop_trailer(app);
    wait_trailer(app, 2, id, 1500);
}

fn wait_trailer(app: &Rc<App>, screen: i32, id: i64, after_ms: u64) {
    if !crate::settings::get().trailers || app.player.now.borrow().is_some() {
        return;
    }
    app.player.trailer_for.set(id);
    app.player.trailer_screen.set(screen);
    let weak = Rc::downgrade(app);
    app.player.trailer_wait.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(after_ms), move || {
        let Some(app) = weak.upgrade() else { return };
        let id = app.player.trailer_for.get();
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
                        if app.player.trailer_screen.get() == 4 && app.player.trailer_for.get() == id {
                            next_card(app, true);
                        }
                    })
                }),
            }
        });
    });
}

fn start_trailer(app: &Rc<App>, id: i64, url: String) {
    let Some(ui) = app.ui.upgrade() else { return };
    // Moved on meanwhile: another title, page or the player.
    let screen = app.player.trailer_screen.get();
    // 4: a big card on home.
    let page = if screen == 4 { 1 } else { screen };
    if app.player.trailer_for.get() != id
        || ui.get_screen() != page
        || (page == 1 && ui.get_tab() == crate::home::SEARCH as i32)
        || ui.get_settings_open()
        || app.player.now.borrow().is_some()
    {
        return;
    }
    if start().is_err() {
        return;
    }
    app.player.trailer.set(true);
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
    if app.player.render.borrow().is_some() {
        load(url);
    } else {
        *app.player.pending.borrow_mut() = Some(url);
    }
    ui.window().request_redraw();
}

/// The banner scrolled out of sight: its trailer waits (paused).
pub fn hero_hidden(app: &Rc<App>) {
    if app.player.trailer.get() && app.player.trailer_screen.get() == 1 {
        send(|mpv| mpv.set("pause", "yes"));
    }
}

/// Trailers' first and last seconds: studios' logos, credits.
const TRAILER_SKIP: (u32, u32) = (8, 10);

/// The pointer on a big card (or off it): its trailer after a moment,
/// in the card; gone when the pointer leaves.
pub fn card_hover(app: &Rc<App>, id: i32, on: bool) {
    let id = i64::from(id);
    let queued = app.player.card_queue.borrow().iter().position(|&x| x == id);
    if on {
        // Already this one's: it goes on.
        if app.player.trailer_screen.get() == 4 && app.player.trailer_for.get() == id {
            return;
        }
        if let Some(at) = queued {
            app.player.card_at.set(at);
        }
        stop_trailer(app);
        wait_trailer(app, 4, id, 900);
    } else if queued.is_none() && app.player.trailer_screen.get() == 4 && app.player.trailer_for.get() == id {
        // Off a card of a row not in sight: done. (In sight, it plays on.)
        stop_trailer(app);
    }
}

/// A row of big cards came into sight (or went): their trailers by turns,
/// silent, from the first, the next as one ends.
pub fn tall_shown(app: &Rc<App>, n: i32, on: bool) {
    if !on {
        let was = !app.player.card_queue.borrow().is_empty();
        app.player.card_queue.borrow_mut().clear();
        if was && app.player.trailer_screen.get() == 4 {
            stop_trailer(app);
        }
        return;
    }
    let ids = crate::home::shelf_ids(app, n.max(0) as usize);
    if ids.is_empty() {
        return;
    }
    let first = ids[0];
    *app.player.card_queue.borrow_mut() = ids;
    app.player.card_at.set(0);
    app.player.card_misses.set(0);
    stop_trailer(app);
    wait_trailer(app, 4, first, 1200);
}

/// The row's next title (its trailer ended, or it has none).
fn next_card(app: &Rc<App>, missed: bool) {
    let queue = app.player.card_queue.borrow().clone();
    if queue.is_empty() {
        return;
    }
    let misses = if missed { app.player.card_misses.get() + 1 } else { 0 };
    app.player.card_misses.set(misses);
    if misses >= queue.len() {
        return;
    }
    let at = (app.player.card_at.get() + 1) % queue.len();
    app.player.card_at.set(at);
    wait_trailer(app, 4, queue[at], if missed { 50 } else { 600 });
}

/// No trailer (another page, a title opened, the player).
pub fn stop_trailer(app: &Rc<App>) {
    app.player.trailer_wait.stop();
    if app.player.trailer.replace(false) {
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
        "chi" | "zho" | "zh" => "Китайский",
        "gre" | "ell" | "el" => "Греческий",
        "dan" | "da" => "Датский",
        "cze" | "ces" | "cs" => "Чешский",
        "slo" | "slk" | "sk" => "Словацкий",
        "slv" | "sl" => "Словенский",
        "hun" | "hu" => "Венгерский",
        "pol" | "pl" => "Польский",
        "swe" | "sv" => "Шведский",
        "nor" | "nob" | "no" => "Норвежский",
        "fin" | "fi" => "Финский",
        "dut" | "nld" | "nl" => "Нидерландский",
        "tur" | "tr" => "Турецкий",
        "rum" | "ron" | "ro" => "Румынский",
        "bul" | "bg" => "Болгарский",
        "srp" | "sr" => "Сербский",
        "hrv" | "hr" => "Хорватский",
        "lit" | "lt" => "Литовский",
        "lav" | "lv" => "Латышский",
        "est" | "et" => "Эстонский",
        "mac" | "mkd" | "mk" => "Македонский",
        "ice" | "isl" | "is" => "Исландский",
        "heb" | "he" => "Иврит",
        "ara" | "ar" => "Арабский",
        "hin" | "hi" => "Хинди",
        "tha" | "th" => "Тайский",
        "vie" | "vi" => "Вьетнамский",
        "ind" | "id" => "Индонезийский",
        "may" | "msa" | "ms" => "Малайский",
        "kaz" | "kk" => "Казахский",
        "geo" | "kat" | "ka" => "Грузинский",
        "arm" | "hye" | "hy" => "Армянский",
        "bel" | "be" => "Белорусский",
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
