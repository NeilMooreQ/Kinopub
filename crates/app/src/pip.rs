//! Picture in picture: the window itself becomes a small frameless video
//! over every other window, dragged anywhere and settling into the nearest
//! corner of its screen (as on macOS and iOS); back to where it was after.
use crate::{App, AppWindow};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize};
use std::{cell::Cell, rc::Rc, time::Duration};

/// The video's size in picture in picture, logical px (16:9).
const WIDTH: f32 = 480.;
const HEIGHT: f32 = 270.;
/// From the screen's edges, logical px.
const MARGIN: f32 = 20.;

#[derive(Default)]
pub struct State {
    /// The window before: put back after.
    was: Cell<Option<(PhysicalPosition, PhysicalSize)>>,
    /// The settling into a corner.
    settle: slint::Timer,
}

pub fn toggle(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if ui.get_pip() { leave(app) } else { enter(app, &ui) }
}

fn enter(app: &Rc<App>, ui: &AppWindow) {
    let w = ui.window();
    if ui.get_player_fullscreen() {
        crate::chrome::set_full(false);
        w.set_fullscreen(false);
        ui.set_player_fullscreen(false);
    }
    app.pip.was.set(Some((w.position(), w.size())));
    ui.set_detail_scroll(0.);
    ui.set_pip(true);
    crate::chrome::set_bare(true);
    // A moment for the window to drop its minimum size (and its frame).
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(60), move || {
        let Some(ui) = weak.upgrade() else { return };
        let w = ui.window();
        let k = w.scale_factor();
        // The film's own shape (16:9 until known), 480 px on its long side.
        let aspect = crate::with_app_ret(|app| {
            let (w, h) = (app.player.video_w(), app.player.video_h());
            if w > 0. && h > 0. { w / h } else { WIDTH / HEIGHT }
        })
        .unwrap_or(WIDTH / HEIGHT)
        .clamp(0.5, 3.);
        let (pw, ph) = if aspect >= 1. { (WIDTH, WIDTH / aspect) } else { (HEIGHT * aspect * 1.4, HEIGHT * 1.4) };
        let size = PhysicalSize::new((pw * k) as u32, (ph * k) as u32);
        // The bottom right corner of the screen it was on.
        let work = work_area(w.position(), w.size());
        w.set_size(size);
        if let Some(work) = work {
            w.set_position(corner(work, size, k, (work.2, work.3)));
        }
    });
}

/// Back to the full window, where it was.
pub fn leave(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    if !ui.get_pip() {
        return;
    }
    app.pip.settle.stop();
    ui.set_pip(false);
    crate::chrome::set_bare(false);
    if let Some((pos, size)) = app.pip.was.take() {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(60), move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(size);
                ui.window().set_position(pos);
            }
        });
    }
}

/// The pointer dragged the video by (dx, dy) logical px.
pub fn drag(app: &Rc<App>, dx: f32, dy: f32) {
    let Some(ui) = app.ui.upgrade() else { return };
    app.pip.settle.stop();
    let w = ui.window();
    let k = w.scale_factor();
    let p = w.position();
    w.set_position(PhysicalPosition::new(p.x + (dx * k) as i32, p.y + (dy * k) as i32));
}

/// Let go: the video glides into the nearest corner.
pub fn dropped(app: &Rc<App>) {
    let Some(ui) = app.ui.upgrade() else { return };
    let w = ui.window();
    let (from, size, k) = (w.position(), w.size(), w.scale_factor());
    let Some(work) = work_area(from, size) else { return };
    let centre = (from.x + size.width as i32 / 2, from.y + size.height as i32 / 2);
    let to = corner(work, size, k, centre);
    let start = std::time::Instant::now();
    let weak = ui.as_weak();
    app.pip.settle.start(slint::TimerMode::Repeated, Duration::from_millis(8), move || {
        let Some(ui) = weak.upgrade() else { return };
        let t = (start.elapsed().as_secs_f32() / 0.22).min(1.);
        // Ease out: quick, then soft.
        let e = 1. - (1. - t).powi(3);
        let at = |a: i32, b: i32| a + ((b - a) as f32 * e).round() as i32;
        ui.window().set_position(PhysicalPosition::new(at(from.x, to.x), at(from.y, to.y)));
        if t >= 1. {
            crate::with_app(|app| app.pip.settle.stop());
        }
    });
}

/// The corner of `work` (left, top, right, bottom) nearest `point`.
fn corner(work: (i32, i32, i32, i32), size: PhysicalSize, k: f32, point: (i32, i32)) -> PhysicalPosition {
    let m = (MARGIN * k) as i32;
    let (l, t, r, b) = work;
    let x = if point.0 < (l + r) / 2 { l + m } else { r - m - size.width as i32 };
    let y = if point.1 < (t + b) / 2 { t + m } else { b - m - size.height as i32 };
    PhysicalPosition::new(x, y)
}

/// The usable part (no taskbar) of the screen under the window's middle.
fn work_area(pos: PhysicalPosition, size: PhysicalSize) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    let p = POINT { x: pos.x + size.width as i32 / 2, y: pos.y + size.height as i32 / 2 };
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
        let size = PhysicalSize::new(480, 270);
        assert_eq!(corner(work, size, 1., (100, 100)), PhysicalPosition::new(20, 20));
        assert_eq!(corner(work, size, 1., (1500, 900)), PhysicalPosition::new(1420, 750));
        assert_eq!(corner(work, size, 1., (1500, 100)), PhysicalPosition::new(1420, 20));
    }
}
