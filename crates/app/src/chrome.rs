//! The window without Windows' title bar: the pages go to the very top, the
//! minimize / maximize / close buttons are drawn by the UI over the page's
//! top right corner (Windows 11's look), and Windows is told where they are
//! (WM_NCHITTEST), so it handles their clicks and shows its snap layouts
//! over «maximize». The resize edges stay; the page's bar drags the window
//! (`drag`). The frame's styles stay too: rounded corners, the shadow,
//! Windows' own animations — also in picture in picture.
use slint::winit_030::{WinitWindowAccessor, winit};
use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicIsize, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute},
        Gdi::ScreenToClient,
    },
    UI::{
        Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const ID: usize = 0x4b50_4348;
/// Styles of a framed window (snap, rounded corners, shadow, animations).
const FRAME_STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME;
/// A button, logical px (Windows 11's caption buttons).
pub const BUTTON_W: f32 = 46.;
pub const BUTTON_H: f32 = 32.;

static HWND_: AtomicIsize = AtomicIsize::new(0);
/// No buttons: picture in picture, full screen.
static BARE: AtomicBool = AtomicBool::new(false);
/// Full screen: no frame of any kind (corners, border, styles).
static FULL: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The button under the pointer and the one pressed (HTMINBUTTON…).
    static HOT: Cell<u32> = const { Cell::new(0) };
    static DOWN: Cell<u32> = const { Cell::new(0) };
}

fn handle(w: &winit::window::Window) -> Option<HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

/// How far a maximized window's frame hangs off the screen, px.
pub fn frame_inset() -> i32 {
    unsafe { GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER) }
}

fn scale(hwnd: HWND) -> f32 {
    unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32 / 96. }
}

/// What is at client point (x, y), px: a button, a resize edge, or the page.
unsafe fn hit(hwnd: HWND, x: i32, y: i32) -> u32 {
    let mut c: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut c) };
    let k = scale(hwnd);
    if !BARE.load(Ordering::Relaxed) {
        let (bw, bh) = ((BUTTON_W * k) as i32, (BUTTON_H * k) as i32);
        if y >= 0 && y < bh && x >= c.right - 3 * bw && x < c.right {
            return match (c.right - x - 1) / bw {
                0 => HTCLOSE,
                1 => HTMAXBUTTON,
                _ => HTMINBUTTON,
            };
        }
    }
    if unsafe { IsZoomed(hwnd) } != 0 {
        return HTCLIENT;
    }
    let e = (5. * k) as i32;
    let (l, r, t, b) = (x < e, x >= c.right - e, y < e, y >= c.bottom - e);
    match (l, r, t, b) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (.., true) => HTBOTTOM,
        _ => HTCLIENT,
    }
}

/// Back or forward, after this message (not inside the window's handler).
fn go(forward: bool) {
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        crate::with_app(|app| if forward { crate::nav::forward(app) } else { crate::nav::back(app) });
    });
}

fn is_button(h: u32) -> bool {
    matches!(h, HTMINBUTTON | HTMAXBUTTON | HTCLOSE)
}

/// The UI's buttons follow the pointer: 0 none, 1 minimize, 2 maximize, 3 close.
fn show_hot(h: u32, pressed: bool) {
    let n = match h {
        HTMINBUTTON => 1,
        HTMAXBUTTON => 2,
        HTCLOSE => 3,
        _ => 0,
    };
    crate::with_app(|app| {
        if let Some(ui) = app.ui.upgrade() {
            ui.set_caption_hot(n);
            ui.set_caption_pressed(pressed && n != 0);
        }
    });
}

unsafe extern "system" fn subclass(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            // No title bar: all client area. Maximized, the frame hangs off
            // the screen: inset all round.
            // Maximized: exactly the monitor's usable part (the frame Windows
            // hangs off the screen is per monitor DPI; this needs no maths).
            WM_NCCALCSIZE if w != 0 => {
                // Full screen: the whole window is client (the monitor).
                if FULL.load(Ordering::Relaxed) {
                    return 0;
                }
                if IsZoomed(hwnd) != 0 {
                    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
                    let p = &mut *(l as *mut NCCALCSIZE_PARAMS);
                    let mut info: MONITORINFO = std::mem::zeroed();
                    info.cbSize = size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                        p.rgrc[0] = info.rcWork;
                    } else {
                        let f = frame_inset();
                        p.rgrc[0].left += f;
                        p.rgrc[0].right -= f;
                        p.rgrc[0].top += f;
                        p.rgrc[0].bottom -= f;
                    }
                }
                return 0;
            }
            // The mouse's side buttons and the keyboard's browser keys.
            // (Passed on too: the UI must see the button let go, or it
            // keeps the old page's press and loses the wheel.)
            WM_XBUTTONUP => {
                let forward = (w >> 16) & 0xffff == 2;
                go(forward);
            }
            // The keyboard's browser keys (the mouse's come as XBUTTONUP).
            WM_APPCOMMAND => {
                let from_mouse = (l >> 16) & 0xf000 == 0x8000;
                if !from_mouse {
                    match (l >> 16) & 0x0fff {
                        1 => go(false),
                        2 => go(true),
                        _ => {}
                    }
                }
                return 1;
            }
            // No system title bar drawn when the window loses focus (it
            // showed over a full screen); the frame's look stays DWM's.
            WM_NCACTIVATE => return DefSubclassProc(hwnd, msg, w, -1),
            WM_NCPAINT if FULL.load(Ordering::Relaxed) => return 0,
            WM_NCHITTEST => {
                let mut p = POINT { x: (l & 0xffff) as i16 as i32, y: ((l >> 16) & 0xffff) as i16 as i32 };
                ScreenToClient(hwnd, &mut p);
                return hit(hwnd, p.x, p.y) as LRESULT;
            }
            WM_NCMOUSEMOVE => {
                let h = w as u32;
                if is_button(h) {
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: hwnd, dwHoverTime: 0 };
                    TrackMouseEvent(&mut t);
                }
                if HOT.get() != h {
                    HOT.set(h);
                    show_hot(h, DOWN.get() == h);
                }
            }
            WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
                if HOT.get() != 0 {
                    HOT.set(0);
                    DOWN.set(0);
                    show_hot(0, false);
                }
            }
            // The buttons: pressed, then let go on the same one.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_button(w as u32) => {
                DOWN.set(w as u32);
                show_hot(w as u32, true);
                return 0;
            }
            WM_NCLBUTTONUP if is_button(w as u32) => {
                let h = w as u32;
                let was = DOWN.replace(0);
                show_hot(h, false);
                if was == h {
                    let cmd = match h {
                        HTMINBUTTON => SC_MINIMIZE,
                        HTMAXBUTTON if IsZoomed(hwnd) != 0 => SC_RESTORE,
                        HTMAXBUTTON => SC_MAXIMIZE,
                        _ => SC_CLOSE,
                    };
                    PostMessageW(hwnd, WM_SYSCOMMAND, cmd as WPARAM, 0);
                }
                return 0;
            }
            // winit recomputes styles (maximize, focus): keep the frame's.
            WM_STYLECHANGING if w as i32 == GWL_STYLE && !FULL.load(Ordering::Relaxed) => {
                let s = &mut *(l as *mut STYLESTRUCT);
                s.styleNew |= FRAME_STYLE;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

/// Once the window exists (false until then).
pub fn install(window: &slint::Window) -> bool {
    if HWND_.load(Ordering::Relaxed) != 0 {
        return true;
    }
    window.with_winit_window(|w| {
        let Some(hwnd) = handle(w) else { return };
        unsafe {
            if SetWindowSubclass(hwnd, Some(subclass), ID, 0) == 0 {
                return;
            }
            HWND_.store(hwnd as isize, Ordering::Relaxed);
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            SetWindowLongPtrW(hwnd, GWL_STYLE, style | FRAME_STYLE as isize);
            let dark: i32 = 1;
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
            // Windows' own rounded corners and shadow (a larger radius drawn
            // by the UI needs a see-through window: it froze the video,
            // showed the old frame while moving and lost the shadow).
            let round: i32 = 2; // DWMWCP_ROUND
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&round as *const i32).cast(), 4);
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    });
    HWND_.load(Ordering::Relaxed) != 0
}

/// Full screen (or back): square corners, no border line, the frame's
/// styles not kept (Windows' own full screen popup).
pub fn set_full(full: bool) {
    FULL.store(full, Ordering::Relaxed);
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return;
    }
    let corner: i32 = if full { 1 } else { 2 }; // DONOTROUND / ROUND
    let border: u32 = if full { 0xFFFF_FFFE } else { 0xFFFF_FFFF }; // none / default
    unsafe {
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&corner as *const i32).cast(), 4);
        DwmSetWindowAttribute(h, 34 /* DWMWA_BORDER_COLOR */, (&border as *const u32).cast(), 4);
    }
}

/// The window in front (back from the tray, or asked by a second start):
/// restored if minimized.
pub fn bring_forward() {
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return;
    }
    // SAFETY: our own window.
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h);
    }
}

/// The pointer over the window, as shares of its client area (none when
/// outside it).
pub fn pointer_share() -> Option<(f32, f32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos};
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return None;
    }
    // SAFETY: our own window's geometry.
    unsafe {
        let mut p = POINT { x: 0, y: 0 };
        let mut r: RECT = std::mem::zeroed();
        if GetCursorPos(&mut p) == 0 || GetClientRect(h, &mut r) == 0 {
            return None;
        }
        ScreenToClient(h, &mut p);
        let (w, hh) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
        if w <= 0. || hh <= 0. || p.x < 0 || p.y < 0 || p.x as f32 > w || p.y as f32 > hh {
            return None;
        }
        Some((p.x as f32 / w, p.y as f32 / hh))
    }
}

/// The window in the middle of its screen's usable part.
pub fn centre() {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return;
    }
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let mut r: RECT = std::mem::zeroed();
        if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0 || GetWindowRect(h, &mut r) == 0 {
            return;
        }
        let w = info.rcWork;
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let x = w.left + ((w.right - w.left) - ww).max(0) / 2;
        let y = w.top + ((w.bottom - w.top) - wh).max(0) / 2;
        SetWindowPos(h, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The window's style and place before full screen.
static SAVED: std::sync::Mutex<Option<(isize, WINDOWPLACEMENT)>> = std::sync::Mutex::new(None);

/// Real full screen (as a browser's): a popup over the whole monitor,
/// taskbar included, whatever the window was (a maximized one kept to the
/// usable part before); back, the window returns as and where it was.
pub fn full_screen(on: bool) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if h.is_null() {
        return;
    }
    // SAFETY: this window's own style and placement.
    unsafe {
        if on {
            if FULL.load(Ordering::Relaxed) && SAVED.lock().unwrap().is_some() {
                return;
            }
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            let mut place: WINDOWPLACEMENT = std::mem::zeroed();
            place.length = size_of::<WINDOWPLACEMENT>() as u32;
            GetWindowPlacement(h, &mut place);
            *SAVED.lock().unwrap() = Some((style, place));
            set_full(true);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
                return;
            }
            let m = info.rcMonitor;
            SetWindowLongPtrW(h, GWL_STYLE, ((style as u32 & !(FRAME_STYLE | WS_MAXIMIZE)) | WS_POPUP | WS_VISIBLE) as isize);
            SetWindowPos(h, HWND_TOP, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        } else {
            set_full(false);
            let Some((style, place)) = SAVED.lock().unwrap().take() else { return };
            SetWindowLongPtrW(h, GWL_STYLE, style);
            SetWindowPlacement(h, &place);
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER);
        }
    }
}

/// No buttons (picture in picture, full screen), or back.
pub fn set_bare(bare: bool) {
    BARE.store(bare, Ordering::Relaxed);
}

/// The page's bar pressed: the window follows the pointer (Windows' move).
pub fn drag(window: &slint::Window) {
    window.with_winit_window(|w| {
        let _ = w.drag_window();
    });
}

/// The bar double-clicked: maximized, or back.
pub fn toggle_maximized(window: &slint::Window) {
    window.with_winit_window(|w| w.set_maximized(!w.is_maximized()));
}
