//! Picture in picture on Windows: a small window of its own over every
//! other, the video and the small player's controls, dragged anywhere and
//! settling at the nearer side of its screen, as high as it was let go (as
//! on macOS and iOS); pushed past a side with no screen beyond, it hides
//! there but for a tab with an arrow. Where it rested is kept for the next
//! time. The usual window goes down to the taskbar meanwhile, a note in the
//! player where the picture was (as macOS does).
//!
//! mpv has one renderer at a time, made in one window's OpenGL context: the
//! usual window gives its renderer up in its drawing (`renders_elsewhere`,
//! `handed_over`), the small window makes its own; on the way back the
//! other way round.
use crate::{App, PipWindow};
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

/// The video's size in picture in picture, logical px (16:9).
const WIDTH: f32 = 480.;
const HEIGHT: f32 = 270.;
/// From the screen's edges, logical px.
const MARGIN: f32 = 20.;
/// What stays in sight of a video hidden past the screen's side, logical px.
const TAB: f32 = 30.;

/// A rect as (left, top, right, bottom).
type Sides = (i32, i32, i32, i32);
/// A rect as (left, top, width, height).
type Rect = (i32, i32, i32, i32);

/// Who draws mpv's picture: the usual window, or the small one (asked
/// for, given, asked back).
const WINDOW: u8 = 0;
const WANTED: u8 = 1;
const GIVEN: u8 = 2;
const BACK: u8 = 3;
static OWNER: AtomicU8 = AtomicU8::new(WINDOW);
/// In picture in picture (from asked for until the usual window has the
/// picture back).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The video track while a renderer is swapped (mpv turns video off as one
/// goes: it is picked again once the next one is made).
static VID: Mutex<Option<String>> = Mutex::new(None);
/// The small window, for mpv's thread (a new frame: drawn).
static SMALL: OnceLock<slint::Weak<PipWindow>> = OnceLock::new();

#[derive(Default)]
pub struct State {
    /// The small window (made the first time, hidden between).
    window: RefCell<Option<PipWindow>>,
    /// Its renderer, OpenGL and texture (its own context's).
    gl: RefCell<Option<crate::gl::Gl>>,
    frame: RefCell<Option<crate::gl::Frame>>,
    render: RefCell<Option<crate::mpv::Render>>,
    drawn: Cell<bool>,
    /// The player's state copied to it (time, pause…) while it shows.
    mirror: slint::Timer,
    /// Waiting for its window to exist.
    install: slint::Timer,
    /// The settling at a side.
    settle: slint::Timer,
    /// The video's width, logical px (the viewer may have stretched it),
    /// and the screen's scale it was last sized for: on another screen the
    /// window is sized anew from these (see `rescaled`).
    width: Cell<f32>,
    scale: Cell<f32>,
    /// Hidden past the screen's side: the left (false) or the right.
    tucked: Cell<Option<bool>>,
}

/// In picture in picture (or on the way in or out).
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The usual window should not draw the video (the small one has it, or
/// is about to, or still has it on the way back).
pub fn renders_elsewhere() -> bool {
    OWNER.load(Ordering::Acquire) != WINDOW
}

/// The usual window gave its renderer up: the small one makes its own, the
/// usual one goes down to the taskbar.
pub fn handed_over() {
    if OWNER.compare_exchange(WANTED, GIVEN, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    slint::Timer::single_shot(Duration::ZERO, || {
        crate::with_app(|app| {
            redraw_small(app);
            if let Some(ui) = app.ui.upgrade() {
                ui.window().set_minimized(true);
            }
        })
    });
}

pub fn note_gl() {}

/// The usual window made its renderer (after picture in picture): the
/// video back on.
pub fn window_renderer_made() {
    restore_vid();
}

fn keep_vid() {
    let Ok(mpv) = crate::player::mpv_handle() else { return };
    if let Some(vid) = mpv.get("vid").filter(|v| v != "no") {
        *VID.lock().unwrap() = Some(vid);
    }
}

/// The video track picked again (a renderer was just made).
fn restore_vid() {
    let Some(vid) = VID.lock().unwrap().take() else { return };
    let Ok(mpv) = crate::player::mpv_handle() else { return };
    mpv.set("vid", &vid);
    // mpv's own resync fails on a stream: without a seek of ours the video
    // never starts again (paused: no frame).
    let _ = mpv.command(&["seek", "0", "relative+exact"]);
}

pub fn toggle(app: &Rc<App>) {
    if active() { leave(app) } else { enter(app) }
}

fn enter(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !crate::player::playing(app) || active() || OWNER.load(Ordering::Acquire) != WINDOW {
        return;
    }
    if ui.get_player_fullscreen() {
        crate::chrome::set_bare(false);
        crate::chrome::full_screen(false, true);
        ui.set_player_fullscreen(false);
    }
    let Some(small) = small(app) else { return };
    ACTIVE.store(true, Ordering::Relaxed);
    app.pip.tucked.set(None);
    small.set_tucked(0);
    small.set_has_frame(false);
    small.set_video(Default::default());
    mirror(app);
    app.pip.mirror.start(slint::TimerMode::Repeated, Duration::from_millis(100), || crate::with_app(mirror));
    // The usual window gives the picture up at its next drawing.
    keep_vid();
    OWNER.store(WANTED, Ordering::Release);
    ui.set_pip_native(true);
    ui.window().request_redraw();
    // Where it goes: where it rested last time (its middle), on the screen
    // that is there now; the first time, the bottom right of the usual
    // window's screen. As wide as last time, the film's own shape (16:9
    // until known): 480 px on its long side (a tall one a little taller).
    let aspect = shape();
    crate::chrome::keep_shape(Some(aspect));
    let kept = crate::settings::get();
    let from = crate::chrome::rect().map_or((0, 0), middle);
    let at = if kept.pip_set { (kept.pip_x, kept.pip_y) } else { from };
    let Some((work, _)) = screen(at) else { return };
    let k = screen_scale(at).unwrap_or_else(crate::chrome::system_scale);
    let pw = if kept.pip_set && kept.pip_w >= 120. {
        kept.pip_w
    } else if aspect >= 1. {
        WIDTH
    } else {
        HEIGHT * aspect * 1.4
    };
    let size = fit(sized(pw * k, aspect), work, k);
    let point = if kept.pip_set { (kept.pip_x, kept.pip_y) } else { (work.2, work.3) };
    let (x, y) = edge(work, size, k, point);
    app.pip.width.set(size.0 as f32 / k);
    app.pip.scale.set(k);
    small.window().set_position(slint::PhysicalPosition::new(x, y));
    small.window().set_size(slint::PhysicalSize::new(size.0 as u32, size.1 as u32));
    let _ = small.show();
    // Its look (no frame, no buttons, off the taskbar) once it exists; then
    // exactly where it goes.
    let weak = small.as_weak();
    app.pip.install.start(slint::TimerMode::Repeated, Duration::from_millis(15), move || {
        let Some(small) = weak.upgrade() else { return };
        if crate::chrome::install_pip(small.window()) {
            crate::with_app(|app| app.pip.install.stop());
            crate::chrome::pip_place(x, y, size.0, size.1);
            small.window().request_redraw();
        }
    });
}

/// The small window: made (and wired) the first time.
fn small(app: &Rc<App>) -> Option<PipWindow> {
    if let Some(w) = app.pip.window.borrow().as_ref() {
        return Some(w.clone_strong());
    }
    let w = PipWindow::new().ok()?;
    let _ = SMALL.set(w.as_weak());
    w.on_toggle_pause(|| crate::with_app(crate::player::toggle_pause));
    w.on_seek(|t| crate::with_app(|app| crate::player::seek(app, t)));
    w.on_step(|d| crate::with_app(|app| crate::player::step(app, d)));
    w.on_retry(|| crate::with_app(crate::player::retry));
    w.on_back(|| crate::with_app(leave));
    w.on_drag_by(|dx, dy| crate::with_app(|app| drag(app, dx, dy)));
    w.on_dropped(|| crate::with_app(dropped));
    w.on_untuck(|| crate::with_app(untuck));
    w.on_hold_fast(|on| crate::with_app(|app| crate::player::hold_fast(app, on)));
    w.on_volume_by(|d| crate::with_app(|app| crate::player::volume(app, d)));
    w.on_toggle_mute(|| crate::with_app(crate::player::toggle_mute));
    w.on_set_volume(|v| crate::with_app(|app| crate::player::set_volume(app, v)));
    // The mouse anywhere over it (also over its buttons): its controls back.
    {
        use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
        let weak = w.as_weak();
        w.window().on_winit_window_event(move |_, e| {
            if matches!(e, WindowEvent::CursorMoved { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::MouseInput { .. })
                && let Some(w) = weak.upgrade()
            {
                w.set_wake(w.get_wake().wrapping_add(1));
            }
            EventResult::Propagate
        });
    }
    // Closed by the system (Alt+F4): back to the usual window.
    w.window().on_close_requested(|| {
        crate::with_app(leave);
        slint::CloseRequestResponse::KeepWindowShown
    });
    let r = w.window().set_rendering_notifier(|state, api| crate::with_app(|app| draw(app, state, api)));
    if let Err(e) = r {
        eprintln!("pip: no OpenGL rendering notifier: {e:?}");
        return None;
    }
    *app.pip.window.borrow_mut() = Some(w.clone_strong());
    Some(w)
}

/// The small window's drawing: mpv's picture into its own texture.
fn draw(app: &Rc<App>, state: slint::RenderingState, api: &slint::GraphicsAPI) {
    use slint::{GraphicsAPI, RenderingState};
    let p = &app.pip;
    match state {
        RenderingState::BeforeRendering => {
            let GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
            let Some(small) = p.window.borrow().as_ref().map(|w| w.clone_strong()) else { return };
            if p.gl.borrow().is_none() {
                *p.gl.borrow_mut() = crate::gl::Gl::load(get_proc_address);
            }
            let gl = p.gl.borrow();
            let Some(gl) = gl.as_ref() else { return };
            match OWNER.load(Ordering::Acquire) {
                // Back: its renderer dropped (this context is current), the
                // usual window draws again.
                BACK => {
                    keep_vid();
                    if let Some(f) = p.frame.borrow_mut().take() {
                        f.delete(gl);
                    }
                    p.render.borrow_mut().take();
                    small.set_video(Default::default());
                    small.set_has_frame(false);
                    OWNER.store(WINDOW, Ordering::Release);
                    slint::Timer::single_shot(Duration::ZERO, || crate::with_app(over));
                    return;
                }
                GIVEN => {}
                _ => return,
            }
            if p.render.borrow().is_none() {
                match crate::player::make_render(get_proc_address) {
                    Ok(r) => {
                        r.on_update(frame_due);
                        *p.render.borrow_mut() = Some(r);
                        restore_vid();
                    }
                    Err(e) => {
                        eprintln!("pip: {e}");
                        return;
                    }
                }
            }
            let render = p.render.borrow();
            let Some(r) = render.as_ref() else { return };
            let size = small.window().size();
            let (w, h) = (size.width.max(16), size.height.max(16));
            let mut frame = p.frame.borrow_mut();
            let new = frame.as_ref().is_none_or(|f| f.w != w || f.h != h);
            if new {
                if let Some(f) = frame.take() {
                    f.delete(gl);
                }
                *frame = Some(crate::gl::Frame::new(gl, w, h));
            }
            let Some(f) = frame.as_ref() else { return };
            if new || r.update() & 1 != 0 {
                crate::gl::around(gl, || r.draw(f.fbo, w as i32, h as i32));
                p.drawn.set(true);
                if !new && !small.get_has_frame() {
                    small.set_has_frame(true);
                }
            }
            if new && let Some(tex) = std::num::NonZeroU32::new(f.tex) {
                // SAFETY: the texture lives in this window's context until replaced.
                let image = unsafe { slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(tex, (w, h).into()) }.build();
                small.set_video(image);
            }
        }
        RenderingState::AfterRendering => {
            if p.drawn.replace(false)
                && let Some(r) = p.render.borrow().as_ref()
            {
                r.swapped();
            }
            // Until its first frame: drawn again soon (mpv may wait on a
            // drawing while it sets the video up).
            let waiting = OWNER.load(Ordering::Acquire) == GIVEN && p.window.borrow().as_ref().is_some_and(|w| !w.get_has_frame());
            if waiting {
                slint::Timer::single_shot(Duration::from_millis(16), || crate::with_app(redraw_small));
            }
        }
        RenderingState::RenderingTeardown => {
            if let (Some(gl), Some(f)) = (p.gl.borrow().as_ref(), p.frame.borrow_mut().take()) {
                f.delete(gl);
            }
            p.render.borrow_mut().take();
            p.gl.borrow_mut().take();
        }
        _ => {}
    }
}

/// mpv's thread: a frame is ready for the small window.
fn frame_due() {
    if let Some(w) = SMALL.get() {
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = w.upgrade() {
                w.window().request_redraw();
            }
        });
    }
}

/// The mouse over the small window's edges: its controls back.
pub fn wake() {
    crate::with_app(|app| {
        if let Some(w) = app.pip.window.borrow().as_ref() {
            w.set_wake(w.get_wake().wrapping_add(1));
        }
    });
}

/// The small window drawn again (over anything Windows painted on it).
pub fn repaint() {
    crate::with_app(redraw_small);
}

fn redraw_small(app: &Rc<App>) {
    if let Some(w) = app.pip.window.borrow().as_ref() {
        w.window().request_redraw();
    }
}

/// The player's state, as the usual window has it, onto the small one.
fn mirror(app: &Rc<App>) {
    let (Some(ui), Some(w)) = (app.ui.upgrade(), app.pip.window.borrow().as_ref().map(|w| w.clone_strong())) else { return };
    w.set_film(ui.get_player_title());
    w.set_time(ui.get_player_time());
    w.set_duration(ui.get_player_duration());
    w.set_paused(ui.get_player_paused());
    w.set_buffering(ui.get_player_buffering());
    w.set_error(ui.get_player_error());
    w.set_volume(ui.get_player_level());
    w.set_muted(ui.get_player_muted());
    w.set_cached(ui.get_player_cached());
    w.set_saved(ui.get_player_saved());
    w.set_still(ui.get_player_still());
    w.set_still_dim(ui.get_player_still_dim());
}

/// The pointer over the small window, or off it (its controls go).
pub fn pointer_in(yes: bool) {
    crate::with_app(|app| {
        if let Some(w) = app.pip.window.borrow().as_ref() {
            w.set_pointer_in(yes);
        }
    });
}

/// Back to the usual window (the player closed, back, the small window's
/// button): the small one gives the picture back at its next drawing.
pub fn leave(app: &Rc<App>) {
    if !active() {
        return;
    }
    app.pip.settle.stop();
    app.pip.install.stop();
    match OWNER.load(Ordering::Acquire) {
        GIVEN => {
            OWNER.store(BACK, Ordering::Release);
            redraw_small(app);
        }
        // Not handed over yet: nothing to give back.
        WANTED => {
            OWNER.store(WINDOW, Ordering::Release);
            over(app);
        }
        _ => {}
    }
}

/// As `leave` (full screen follows). False: not in it.
pub fn quit(app: &Rc<App>) -> bool {
    let was = active();
    leave(app);
    was
}

/// Picture in picture over: the small window hidden, the usual one up
/// and drawing the video again.
fn over(app: &Rc<App>) {
    app.pip.mirror.stop();
    ACTIVE.store(false, Ordering::Relaxed);
    app.pip.tucked.set(None);
    crate::chrome::keep_shape(None);
    if let Some(w) = app.pip.window.borrow().as_ref() {
        let _ = w.hide();
    }
    if crate::tray::hidden() {
        crate::tray::show(app);
    } else {
        crate::chrome::bring_forward();
    }
    if let Some(ui) = app.ui.upgrade() {
        ui.set_pip_native(false);
        ui.window().request_redraw();
    }
}

/// The scale of the small window's screen.
fn scale(w: &PipWindow) -> f32 {
    crate::chrome::pip_scale().unwrap_or_else(|| w.window().scale_factor())
}

/// The scale of the screen nearest `point` (before the window is there).
fn screen_scale(point: (i32, i32)) -> Option<f32> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: plain Win32 calls.
    let ok = unsafe { GetDpiForMonitor(MonitorFromPoint(POINT { x: point.0, y: point.1 }, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    (ok == 0 && x > 0).then(|| x as f32 / 96.)
}

/// A window `w` px wide of the shape `aspect`.
fn sized(w: f32, aspect: f32) -> (i32, i32) {
    (w.round() as i32, (w / aspect).round() as i32)
}

/// The video's shape (16:9 until known), width / height.
fn shape() -> f32 {
    crate::with_app_ret(|app| {
        let (w, h) = (app.player.video_w(), app.player.video_h());
        if w > 0. && h > 0. { w / h } else { WIDTH / HEIGHT }
    })
    .unwrap_or(WIDTH / HEIGHT)
    .clamp(0.4, 3.)
}

fn small_window(app: &Rc<App>) -> Option<PipWindow> {
    if !active() {
        return None;
    }
    app.pip.window.borrow().as_ref().map(|w| w.clone_strong())
}

/// The video's shape became known or changed (the next episode, a film
/// wider than its first seconds): the small window takes it, as wide as it
/// was (only its height follows), where it rests.
pub fn reshape(app: &Rc<App>) {
    let Some(w) = small_window(app) else { return };
    let aspect = shape();
    crate::chrome::keep_shape(Some(aspect));
    let Some(was) = crate::chrome::pip_rect() else { return };
    let (cw, ch) = (was.2 as f32, was.3 as f32);
    if ch <= 0. || (cw / ch - aspect).abs() < 0.01 {
        return;
    }
    let k = scale(&w);
    let Some((work, full)) = screen(middle(was)) else { return };
    let size = fit(sized(cw, aspect), work, k);
    app.pip.width.set(size.0 as f32 / k);
    let (x, y) = rest(app, work, full, size, k, middle(was));
    crate::chrome::pip_place(x, y, size.0, size.1);
}

/// The small window came onto a screen of another scale. Windows and
/// winit size it anew for a framed window, which it is not: each crossing
/// left it a little further from the picture's shape (black bars that
/// grew). Sized here instead: as wide as it was in logical px, in the
/// picture's shape.
pub fn rescaled(app: &Rc<App>) {
    let Some(w) = small_window(app) else { return };
    if app.pip.width.get() <= 0. {
        return;
    }
    let k = scale(&w);
    let Some(at) = crate::chrome::pip_rect() else { return };
    let size = sized(app.pip.width.get() * k, shape());
    app.pip.scale.set(k);
    if size != (at.2, at.3) {
        crate::chrome::pip_place(at.0, at.1, size.0, size.1);
    }
}

/// The pointer dragged the video by (dx, dy) logical px.
pub fn drag(app: &Rc<App>, dx: f32, dy: f32) {
    let Some(w) = small_window(app) else { return };
    app.pip.settle.stop();
    let k = w.window().scale_factor();
    if let Some((x, y, cw, ch)) = crate::chrome::pip_rect() {
        crate::chrome::pip_place(x + (dx * k) as i32, y + (dy * k) as i32, cw, ch);
    }
}

/// Let go: the video glides to the nearer side of its screen, as high as
/// it is; pushed a third past a side with no screen beyond, behind it.
pub fn dropped(app: &Rc<App>) {
    let Some(w) = small_window(app) else { return };
    let Some(mut from) = crate::chrome::pip_rect() else { return };
    let Some((work, full)) = screen(middle(from)) else { return };
    let k = scale(&w);
    // Its size: what the viewer stretched it to on this screen, or (come
    // from a screen of another scale) what it was there; the picture's shape.
    if (k - app.pip.scale.get()).abs() < 0.001 {
        app.pip.width.set(from.2 as f32 / k);
    }
    app.pip.scale.set(k);
    // Larger than the screen leaves room for (its margins): smaller.
    let size = fit(sized(app.pip.width.get() * k, shape()), work, k);
    app.pip.width.set(size.0 as f32 / k);
    if size != (from.2, from.3) {
        // (About the same middle; a side past the screen stays past it.)
        let m = middle(from);
        from = (m.0 - size.0 / 2, m.1 - size.1 / 2, size.0, size.1);
    }
    let past = from.2 / 3;
    let tucked = if from.0 < full.0 - past && !screen_beyond(full, false, middle(from).1) {
        Some(false)
    } else if from.0 + from.2 > full.2 + past && !screen_beyond(full, true, middle(from).1) {
        Some(true)
    } else {
        None
    };
    app.pip.tucked.set(tucked);
    w.set_tucked(tucked.map_or(0, |right| if right { 2 } else { 1 }));
    let to = rest(app, work, full, size, k, middle(from));
    // Kept for the next time: where it rests in sight (hidden, where it
    // would come out), and how wide.
    let shown = edge(work, size, k, inside(work, tucked, middle(from)));
    let mut s = crate::settings::copy();
    let at = (shown.0 + size.0 / 2, shown.1 + size.1 / 2, size.0 as f32 / k);
    if !s.pip_set || (s.pip_x, s.pip_y, s.pip_w) != at {
        (s.pip_set, s.pip_x, s.pip_y, s.pip_w) = (true, at.0, at.1, at.2);
        crate::settings::set(s);
    }
    glide(app, from, to);
}

/// A click on the tab of a hidden video: out to the side it hid behind.
pub fn untuck(app: &Rc<App>) {
    let Some(w) = small_window(app) else { return };
    let Some(tucked) = app.pip.tucked.take() else { return };
    w.set_tucked(0);
    let Some(from) = crate::chrome::pip_rect() else { return };
    let Some((work, _)) = screen(middle(from)) else { return };
    let to = edge(work, (from.2, from.3), scale(&w), inside(work, Some(tucked), middle(from)));
    glide(app, from, to);
}

/// `point`, or (for a video hidden past a side) a point of that side.
fn inside(work: Sides, tucked: Option<bool>, point: (i32, i32)) -> (i32, i32) {
    match tucked {
        Some(false) => (work.0, point.1),
        Some(true) => (work.2, point.1),
        None => point,
    }
}

/// Where the video rests, its middle at `point`: at a side of `work`, or
/// (hidden) past that side of the whole screen `full` but for its tab.
fn rest(app: &Rc<App>, work: Sides, full: Sides, size: (i32, i32), k: f32, point: (i32, i32)) -> (i32, i32) {
    let tucked = app.pip.tucked.get();
    let (x, y) = edge(work, size, k, inside(work, tucked, point));
    let tab = (TAB * k) as i32;
    match tucked {
        Some(false) => (full.0 - size.0 + tab, y),
        Some(true) => (full.2 - tab, y),
        None => (x, y),
    }
}

/// The small window from `from` to `to` (its size `from`'s), quick, then soft.
fn glide(app: &Rc<App>, from: Rect, to: (i32, i32)) {
    let start = std::time::Instant::now();
    app.pip.settle.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let t = (start.elapsed().as_secs_f32() / 0.22).min(1.);
        let e = 1. - (1. - t).powi(3);
        let at = |a: i32, b: i32| a + ((b - a) as f32 * e).round() as i32;
        crate::chrome::pip_place(at(from.0, to.0), at(from.1, to.1), from.2, from.3);
        if t >= 1. {
            crate::with_app(|app| app.pip.settle.stop());
        }
    });
}

/// `size` brought within `work` less the margins, its shape kept.
fn fit(size: (i32, i32), work: Sides, k: f32) -> (i32, i32) {
    let m = 2 * (MARGIN * k) as i32;
    let (room_w, room_h) = ((work.2 - work.0 - m).max(1), (work.3 - work.1 - m).max(1));
    let (w, h) = size;
    if w <= room_w && h <= room_h {
        return size;
    }
    let s = (room_w as f32 / w as f32).min(room_h as f32 / h as f32);
    ((w as f32 * s).round() as i32, (h as f32 * s).round() as i32)
}

/// The middle of a rect.
fn middle(r: Rect) -> (i32, i32) {
    (r.0 + r.2 / 2, r.1 + r.3 / 2)
}

/// Where a window of `size` rests in `work`, its middle let go at `point`:
/// at the nearer side, as high as it is (within the margins).
fn edge(work: Sides, size: (i32, i32), k: f32, point: (i32, i32)) -> (i32, i32) {
    let m = (MARGIN * k) as i32;
    let (l, t, r, b) = work;
    let x = if point.0 < (l + r) / 2 { l + m } else { r - m - size.0 };
    let y = (point.1 - size.1 / 2).clamp(t + m, (b - m - size.1).max(t + m));
    (x, y)
}

/// The screen nearest `point`: its usable part (no taskbar), and all of it.
fn screen(point: (i32, i32)) -> Option<(Sides, Sides)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    // SAFETY: plain Win32 calls with a sized struct.
    unsafe {
        let mon = MonitorFromPoint(POINT { x: point.0, y: point.1 }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) == 0 {
            return None;
        }
        let (w, f) = (info.rcWork, info.rcMonitor);
        Some(((w.left, w.top, w.right, w.bottom), (f.left, f.top, f.right, f.bottom)))
    }
}

/// Another screen lies past the left (or the right) side of `full` at the
/// height `y`: the video goes over to it, not behind the side.
fn screen_beyond(full: Sides, right: bool, y: i32) -> bool {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
    let x = if right { full.2 + 8 } else { full.0 - 8 };
    // SAFETY: a plain Win32 call.
    !unsafe { MonitorFromPoint(POINT { x, y: y.clamp(full.1, full.3 - 1) }, MONITOR_DEFAULTTONULL) }.is_null()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rests_at_the_nearer_side_as_high_as_let_go() {
        let work = (0, 0, 1920, 1040);
        let size = (480, 270);
        // Near a corner: the corner (the margins hold it).
        assert_eq!(edge(work, size, 1., (100, 100)), (20, 20));
        assert_eq!(edge(work, size, 1., (1500, 900)), (1420, 750));
        assert_eq!(edge(work, size, 1., (1500, 100)), (1420, 20));
        // Anywhere along the side: as high as it was let go.
        assert_eq!(edge(work, size, 1., (1500, 520)), (1420, 385));
        assert_eq!(edge(work, size, 1., (300, 400)), (20, 265));
        // Stretched past the screen: back within it, the same shape.
        assert_eq!(fit((480, 270), work, 1.), (480, 270));
        let big = fit((3200, 1800), work, 1.);
        assert!(big.0 <= work.2 - 40 && big.1 <= work.3 - 40 && (big.0 * 9 - big.1 * 16).abs() < 20);
    }

    #[test]
    fn a_hidden_video_comes_out_at_its_side() {
        let work = (0, 0, 1920, 1040);
        assert_eq!(inside(work, Some(true), (2100, 500)), (1920, 500));
        assert_eq!(inside(work, Some(false), (-200, 500)), (0, 500));
        assert_eq!(inside(work, None, (700, 500)), (700, 500));
        assert_eq!(sized(480., 16. / 9.), (480, 270));
    }
}
