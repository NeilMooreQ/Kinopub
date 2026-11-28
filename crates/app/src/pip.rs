//! Picture in picture: the window itself becomes a small frameless video
//! over every other window, dragged anywhere and settling into the nearest
//! corner of its screen (as on macOS and iOS); back to where it was after.
use crate::{App, AppWindow};
use slint::ComponentHandle;
use std::{rc::Rc, time::Duration};

/// The video's size in picture in picture, logical px (16:9).
const WIDTH: f32 = 480.;
const HEIGHT: f32 = 270.;
/// From the screen's edges, logical px.
const MARGIN: f32 = 20.;

#[derive(Default)]
pub struct State {
    /// The settling into a corner.
    settle: slint::Timer,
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
    crate::chrome::set_bare(true);
    // A moment for the window to drop its minimum size (and its frame).
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(was) = crate::chrome::rect() else { return };
        let k = ui.window().scale_factor();
        // The film's own shape (16:9 until known): 480 px on its long side
        // (a tall one a little taller), the height from the width, so the
        // window is exactly the picture's shape.
        let aspect = shape();
        crate::chrome::keep_shape(Some(aspect));
        let pw = if aspect >= 1. { WIDTH } else { HEIGHT * aspect * 1.4 };
        let size = ((pw * k).round() as i32, (pw * k / aspect).round() as i32);
        // The bottom right corner of the screen it was on.
        if let Some(work) = work_area(was) {
            let (x, y) = corner(work, size, k, (work.2, work.3));
            crate::chrome::place(x, y, size.0, size.1);
        }
    });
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
/// window takes it, as large as it was, in the same corner.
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
    let nw = (cw * ch * aspect).sqrt();
    let size = (nw.round() as i32, (nw / aspect).round() as i32);
    if let Some(work) = work_area(was) {
        let (x, y) = corner(work, size, ui.window().scale_factor(), middle(was));
        crate::chrome::place(x, y, size.0, size.1);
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
    crate::chrome::keep_shape(None);
    ui.set_pip(false);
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

/// Let go: the video glides into the nearest corner.
pub fn dropped(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let Some(mut from) = crate::chrome::rect() else { return };
    let Some(work) = work_area(from) else { return };
    let k = ui.window().scale_factor();
    // Larger than the screen leaves room for (its margins): smaller, its shape kept.
    let fit = fit((from.2, from.3), work, k);
    if fit != (from.2, from.3) {
        let m = middle(from);
        from = (m.0 - fit.0 / 2, m.1 - fit.1 / 2, fit.0, fit.1);
    }
    let to = corner(work, (from.2, from.3), k, middle(from));
    let start = std::time::Instant::now();
    app.pip.settle.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let t = (start.elapsed().as_secs_f32() / 0.22).min(1.);
        // Ease out: quick, then soft.
        let e = 1. - (1. - t).powi(3);
        let at = |a: i32, b: i32| a + ((b - a) as f32 * e).round() as i32;
        crate::chrome::place(at(from.0, to.0), at(from.1, to.1), from.2, from.3);
        if t >= 1. {
            crate::with_app(|app| app.pip.settle.stop());
        }
    });
}

/// `size` brought within `work` (left, top, right, bottom) less the
/// margins, its shape kept.
fn fit(size: (i32, i32), work: (i32, i32, i32, i32), k: f32) -> (i32, i32) {
    let m = 2 * (MARGIN * k) as i32;
    let (room_w, room_h) = ((work.2 - work.0 - m).max(1), (work.3 - work.1 - m).max(1));
    let (w, h) = size;
    if w <= room_w && h <= room_h {
        return size;
    }
    let s = (room_w as f32 / w as f32).min(room_h as f32 / h as f32);
    ((w as f32 * s).round() as i32, (h as f32 * s).round() as i32)
}

/// The middle of a rect (left, top, width, height).
fn middle(r: (i32, i32, i32, i32)) -> (i32, i32) {
    (r.0 + r.2 / 2, r.1 + r.3 / 2)
}

/// Where a window of `size` sits in the corner of `work` (left, top,
/// right, bottom) nearest `point`.
fn corner(work: (i32, i32, i32, i32), size: (i32, i32), k: f32, point: (i32, i32)) -> (i32, i32) {
    let m = (MARGIN * k) as i32;
    let (l, t, r, b) = work;
    let x = if point.0 < (l + r) / 2 { l + m } else { r - m - size.0 };
    let y = if point.1 < (t + b) / 2 { t + m } else { b - m - size.1 };
    (x, y)
}

/// The usable part (no taskbar) of the screen under the window's middle.
fn work_area(rect: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    let (x, y) = middle(rect);
    let p = POINT { x, y };
    // SAFETY: plain Win32 calls with a sized struct.
    unsafe {
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) == 0 {
            return None;
        }
        let r = info.rcWork;
        Some((r.left, r.top, r.right, r.bottom))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_corner() {
        let work = (0, 0, 1920, 1040);
        let size = (480, 270);
        assert_eq!(corner(work, size, 1., (100, 100)), (20, 20));
        assert_eq!(corner(work, size, 1., (1500, 900)), (1420, 750));
        assert_eq!(corner(work, size, 1., (1500, 100)), (1420, 20));
        // Stretched past the screen: back within it, the same shape.
        assert_eq!(fit((480, 270), work, 1.), (480, 270));
        let big = fit((3200, 1800), work, 1.);
        assert!(big.0 <= work.2 - 40 && big.1 <= work.3 - 40 && (big.0 * 9 - big.1 * 16).abs() < 20);
    }
}
