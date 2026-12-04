//! mpv's picture into the window: a texture drawn before each of the UI's frames.
use super::*;

/// Waiting for a file's first frame: until then the window keeps drawing
/// (mpv's core may wait on a render call while it sets the video up).
pub(super) static WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
                #[cfg(target_os = "macos")]
                {
                    crate::floating::before_frame(app);
                    crate::stage::follow(app);
                    crate::pip::follow();
                }
                let Some(ui) = weak.upgrade() else { return };
                let GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
                keep_and_clear(app, &ui);
                if ui.get_screen() != 3 && !app.player.trailers.trailer.get() {
                    return;
                }
                let mut gl = app.player.draw.gl.borrow_mut();
                if gl.is_none() {
                    *gl = crate::gl::Gl::load(get_proc_address);
                }
                let Some(gl) = gl.as_ref() else { return };
                crate::pip::note_gl();
                let mut render = app.player.draw.render.borrow_mut();
                // Picture in picture draws it (macOS): the renderer given up.
                if crate::pip::renders_elsewhere() {
                    render.take();
                    crate::pip::handed_over();
                    if let Some(url) = app.player.draw.pending.borrow_mut().take() {
                        load(url);
                    }
                    return;
                }
                if render.is_none()
                    && let Ok(mpv) = mpv_get()
                {
                    match mpv.render_context(get_proc_address) {
                        Ok(r) => {
                            r.on_update(frame_due);
                            *render = Some(r);
                            crate::pip::window_renderer_made();
                        }
                        Err(e) => ui.set_player_error(e.into()),
                    }
                }
                let Some(r) = render.as_ref() else { return };
                if let Some(url) = app.player.draw.pending.borrow_mut().take() {
                    load(url);
                }
                // The texture as big as where the video shows, in pixels.
                let (w, h) = video_size(&ui, app);
                let mut frame = app.player.draw.frame.borrow_mut();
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
                    if app.player.trailers.trailer.get() && app.player.trailers.trailer_screen.get() == 4 {
                        ui.set_video_tick(ui.get_video_tick().wrapping_add(1));
                    }
                    app.player.draw.drawn.set(true);
                    if new {
                        app.player.draw.bars.borrow_mut().clear();
                        ui.set_video_crop_top(0);
                        ui.set_video_crop_bottom(0);
                    }
                    // A trailer's baked-in bars: looked for once a second,
                    // cut off as the last three looks agree (the smallest).
                    let due = app.player.draw.bars_at.get().is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(1));
                    if app.player.trailers.trailer.get() && due {
                        app.player.draw.bars_at.set(Some(std::time::Instant::now()));
                        let mut seen = app.player.draw.bars.borrow_mut();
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
                if app.player.draw.drawn.replace(false)
                    && let Some(r) = app.player.draw.render.borrow().as_ref()
                {
                    r.swapped();
                }
                let active = weak.upgrade().is_some_and(|ui| ui.get_screen() == 3) || app.player.trailers.trailer.get();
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
                if let (Some(gl), Some(f)) = (app.player.draw.gl.borrow().as_ref(), app.player.draw.frame.borrow_mut().take()) {
                    f.delete(gl);
                }
                app.player.draw.render.borrow_mut().take();
                app.player.draw.gl.borrow_mut().take();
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
pub(super) fn keep_and_clear(app: &Rc<App>, ui: &AppWindow) {
    let key = app.player.draw.still_key.borrow_mut().take();
    if key.is_none() && !app.player.draw.clear_frame.get() {
        return;
    }
    let gl = app.player.draw.gl.borrow();
    let Some(gl) = gl.as_ref() else {
        app.player.draw.clear_frame.set(false);
        return;
    };
    if let Some(key) = key
        && let Some(f) = app.player.draw.frame.borrow().as_ref()
    {
        let (px, w, h) = (crate::gl::read_rgba(gl, f), f.w, f.h);
        std::thread::spawn(move || save_still(&key, px, w, h));
    }
    if app.player.draw.clear_frame.replace(false) {
        if let Some(f) = app.player.draw.frame.borrow_mut().take() {
            f.delete(gl);
        }
        ui.set_video_frame(Default::default());
        app.player.draw.video_w.set(0.);
        app.player.draw.video_h.set(0.);
    }
}

/// KINOPUB_FPS: once a second, the UI's frames and the slowest video draw.
pub(super) fn fps_note(draw: std::time::Duration) {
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

/// The video's texture size, px, in the picture's own shape: fitted into
/// the window for the player; as wide as the window for a trailer (the
/// banner crops it to fill). Never past 1920 wide: lighter.
pub(super) fn video_size(ui: &AppWindow, app: &Rc<App>) -> (u32, u32) {
    let win = ui.window().size();
    let (vw, vh) = (app.player.draw.video_w.get(), app.player.draw.video_h.get());
    let aspect = if vw > 0. && vh > 0. { vw / vh } else { 16. / 9. };
    let (ww, wh) = (win.width.max(1) as f32, win.height.max(1) as f32);
    let (w, h) = if ui.get_screen() == 3 && !app.player.trailers.trailer.get() {
        if ww / wh > aspect { (wh * aspect, wh) } else { (ww, ww / aspect) }
    } else if app.player.trailers.trailer_screen.get() == 4 {
        // A card (300 × 380 px, cropped): enough for it at 200 %.
        let h = 760. * ui.window().scale_factor().min(2.) / 2.;
        (h * aspect, h)
    } else {
        (ww, ww / aspect)
    };
    let k = (1920. / w).min(1.);
    (((w * k) as u32).max(16), ((h * k) as u32).max(16))
}
