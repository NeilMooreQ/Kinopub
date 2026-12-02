//! Picture in picture: the window itself becomes a small frameless video
//! over every other window, dragged anywhere and settling at the nearer
//! side of its screen, as high as it was let go (as on macOS and iOS);
//! pushed past a side with no screen beyond, it hides there but for a tab
//! with an arrow. Where it rested is kept for the next time. Back to the
//! usual window, where that was, after.
use crate::{App, AppWindow};
use slint::ComponentHandle;
use std::{cell::Cell, rc::Rc, time::Duration};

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

#[derive(Default)]
pub struct State {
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

pub fn toggle(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if ui.get_pip() { leave(app) } else { enter(&ui) }
}

fn enter(ui: &AppWindow) {
    // The usual window is kept (by full screen, if it came from there).
    crate::chrome::remember_normal();
    if ui.get_player_fullscreen() {
        crate::chrome::full_screen(false, false);
        ui.set_player_fullscreen(false);
    }
    crate::chrome::unmaximize();
    ui.set_detail_scroll(0.);
    ui.set_pip(true);
    ui.set_pip_tucked(0);
    crate::chrome::set_bare(true);
    // A moment for the window to drop its minimum size (and its frame).
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(was) = crate::chrome::rect() else { return };
        // The film's own shape (16:9 until known): 480 px on its long side
        // (a tall one a little taller), the height from the width, so the
        // window is exactly the picture's shape. Or as wide as last time.
        let aspect = shape();
        crate::chrome::keep_shape(Some(aspect));
        let kept = crate::settings::get();
        // Where it rested last time (its middle), on the screen that is
        // there now; the first time, the bottom right of this screen.
        let Some((work, _)) = screen(if kept.pip_set { (kept.pip_x, kept.pip_y) } else { middle(was) }) else { return };
        let k = scale(&ui);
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
        crate::chrome::place(x, y, size.0, size.1);
        crate::with_app(|app| {
            app.pip.width.set(size.0 as f32 / k);
            app.pip.scale.set(k);
            app.pip.tucked.set(None);
        });
        // On a screen of another scale than the usual window's it is sized
        // anew there (`rescaled`): settled once more after that.
        slint::Timer::single_shot(Duration::from_millis(120), || crate::with_app(dropped));
    });
}

/// The scale of the screen the window is on now, asked of the system: Slint
/// learns of another screen's a turn of the loop later.
fn scale(ui: &AppWindow) -> f32 {
    crate::chrome::window_scale().unwrap_or_else(|| ui.window().scale_factor())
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

/// The video's shape became known or changed (the next episode): the
/// window takes it, as large as it was, where it rests.
pub fn reshape(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !ui.get_pip() {
        return;
    }
    let aspect = shape();
    crate::chrome::keep_shape(Some(aspect));
    let Some(was) = crate::chrome::rect() else { return };
    let (cw, ch) = (was.2 as f32, was.3 as f32);
    if ch <= 0. || (cw / ch - aspect).abs() < 0.01 {
        return;
    }
    let k = scale(&ui);
    let size = sized((cw * ch * aspect).sqrt(), aspect);
    app.pip.width.set(size.0 as f32 / k);
    if let Some((work, full)) = screen(middle(was)) {
        let (x, y) = rest(app, work, full, size, k, middle(was));
        crate::chrome::place(x, y, size.0, size.1);
    }
}

/// The window came onto a screen of another scale. Windows and winit size
/// it anew for a framed window, which it is not: each crossing left it a
/// little further from the picture's shape (black bars that grew). Sized
/// here instead: as wide as it was in logical px, in the picture's shape.
pub fn rescaled(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !ui.get_pip() || app.pip.width.get() <= 0. {
        return;
    }
    let k = scale(&ui);
    let Some(at) = crate::chrome::rect() else { return };
    let size = sized(app.pip.width.get() * k, shape());
    app.pip.scale.set(k);
    if size != (at.2, at.3) {
        crate::chrome::place(at.0, at.1, size.0, size.1);
    }
}

/// Back to the usual window, as and where it was.
pub fn leave(app: &Rc<App>) {
    if quit(app) {
        // A moment for the window to take its minimum size back.
        slint::Timer::single_shot(Duration::from_millis(60), crate::chrome::restore_normal);
    }
}

/// Out of picture in picture, the window left as it is (full screen
/// follows; the usual window stays kept for after it). False: not in it.
pub fn quit(app: &Rc<App>) -> bool {
    let Some(ui) = app.ui.upgrade() else { return false };
    if !ui.get_pip() {
        return false;
    }
    app.pip.settle.stop();
    app.pip.tucked.set(None);
    crate::chrome::keep_shape(None);
    ui.set_pip(false);
    ui.set_pip_tucked(0);
    crate::chrome::set_bare(false);
    true
}

/// The pointer dragged the video by (dx, dy) logical px.
pub fn drag(app: &Rc<App>, dx: f32, dy: f32) {
    let Some(ui) = app.ui.upgrade() else { return };
    app.pip.settle.stop();
    let k = ui.window().scale_factor();
    if let Some((x, y, w, h)) = crate::chrome::rect() {
        crate::chrome::place(x + (dx * k) as i32, y + (dy * k) as i32, w, h);
    }
}

/// Let go: the video glides to the nearer side of its screen, as high as
/// it is; pushed a third past a side with no screen beyond, behind it.
pub fn dropped(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !ui.get_pip() {
        return;
    }
    let Some(mut from) = crate::chrome::rect() else { return };
    let Some((work, full)) = screen(middle(from)) else { return };
    let k = scale(&ui);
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
    ui.set_pip_tucked(tucked.map_or(0, |right| if right { 2 } else { 1 }));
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
    let Some(ui) = app.ui.upgrade() else { return };
    let Some(tucked) = app.pip.tucked.take() else { return };
    ui.set_pip_tucked(0);
    let Some(from) = crate::chrome::rect() else { return };
    let Some((work, _)) = screen(middle(from)) else { return };
    let to = edge(work, (from.2, from.3), scale(&ui), inside(work, Some(tucked), middle(from)));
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

/// The window from `from` to `to` (its size `from`'s), quick, then soft.
fn glide(app: &Rc<App>, from: Rect, to: (i32, i32)) {
    let start = std::time::Instant::now();
    app.pip.settle.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let t = (start.elapsed().as_secs_f32() / 0.22).min(1.);
        let e = 1. - (1. - t).powi(3);
        let at = |a: i32, b: i32| a + ((b - a) as f32 * e).round() as i32;
        crate::chrome::place(at(from.0, to.0), at(from.1, to.1), from.2, from.3);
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

/// The screen nearest `point`: its usable part (no menu bar, no Dock), and
/// all of it.
#[cfg(target_os = "macos")]
fn screen(point: (i32, i32)) -> Option<(Sides, Sides)> {
    crate::chrome::screen(point)
}

/// Another screen lies past the left (or the right) side of `full` at the
/// height `y`.
#[cfg(target_os = "macos")]
fn screen_beyond(full: Sides, right: bool, y: i32) -> bool {
    let x = if right { full.2 + 8 } else { full.0 - 8 };
    crate::chrome::screen_has((x, y.clamp(full.1, full.3 - 1)))
}

/// The screen nearest `point`: its usable part (no taskbar), and all of it.
#[cfg(windows)]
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
#[cfg(windows)]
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
