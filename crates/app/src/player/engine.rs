//! mpv itself: made once, its command thread and its events' thread.
use super::*;

/// The app's one mpv, made on the first play.
pub(super) static MPV: OnceLock<Result<mpv::Mpv, String>> = OnceLock::new();

/// The window, for mpv's threads.
pub(super) static WINDOW: OnceLock<slint::Weak<AppWindow>> = OnceLock::new();

/// Jobs for the command thread.
pub(super) static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();

pub(super) type Job = Box<dyn FnOnce(&'static mpv::Mpv) + Send>;

/// mpv's properties heard of (an event names one by its place here, +1).
pub(super) const WATCHED: [(&str, std::ffi::c_int); 13] = [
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
    // (Heard of with no value: read whole in `outputs`. Watching it also
    // has mpv notice outputs plugged in and out.)
    ("audio-device-list", mpv::FORMAT_NONE),
];

/// The time and how far ahead is read change with every frame: told to the
/// UI this often (the last value always, a moment later).
pub(super) const THIN: std::time::Duration = std::time::Duration::from_millis(200);

pub(crate) fn mpv_get() -> Result<&'static mpv::Mpv, String> {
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

/// Loads libmpv (122 MB) and starts mpv in the background, so the first
/// trailer or film does not wait for it on the UI thread.
pub fn warm_up() {
    let _ = std::thread::Builder::new().name("mpv warm-up".into()).spawn(|| {
        let _ = mpv_get();
        crate::timing("mpv ready");
    });
}

/// Starts mpv and its two threads (once); an error says why it can't play.
pub(super) fn start() -> Result<(), String> {
    let mpv = mpv_get()?;
    JOBS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                job(mpv);
            }
        });
        listen(mpv);
        follow_default();
        Mutex::new(tx)
    });
    Ok(())
}

/// Runs `f` on the command thread.
pub(super) fn send(f: impl FnOnce(&'static mpv::Mpv) + Send + 'static) {
    if let Some(tx) = JOBS.get() {
        let _ = tx.lock().unwrap().send(Box::new(f));
    }
}

/// mpv's thread: a frame is ready.
pub(crate) fn frame_due() {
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
pub(super) fn listen(mpv: &'static mpv::Mpv) {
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
                    if *name == "audio-device-list" {
                        outputs_changed(mpv);
                        continue;
                    }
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

pub(super) enum Ev {
    Prop(&'static str, f64),
    Loaded,
    Restarted,
    Failed,
    /// A file played to its end (or to `end`).
    Ended,
}
