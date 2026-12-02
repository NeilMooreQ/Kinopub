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
    sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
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
/// Picture in picture: the shape the window keeps while resized (the
/// video's width / height, as f32 bits; 0: any).
static SHAPE: AtomicU32 = AtomicU32::new(0);

/// The scale of the screen the window is on (1.0 at 100 %).
pub fn window_scale() -> Option<f32> {
    let h = own()?;
    // SAFETY: our own window's DPI.
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(h) };
    (dpi > 0).then(|| dpi as f32 / 96.)
}

/// The window keeps this shape (width / height) while resized; none: any.
pub fn keep_shape(aspect: Option<f32>) {
    SHAPE.store(aspect.filter(|a| a.is_finite() && *a > 0.).map_or(0, f32::to_bits), Ordering::Relaxed);
}

/// `r` resized by its `edge` (WMSZ_*) brought to the shape `a`: by a side,
/// the other dimension follows; by a corner, the one moved more leads.
fn shaped(r: &mut RECT, edge: u32, a: f32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let h_of = |w: i32| (w as f32 / a).round() as i32;
    let w_of = |h: i32| (h as f32 * a).round() as i32;
    let top = matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT);
    let left = matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT);
    let set_h = |r: &mut RECT, h: i32| if top { r.top = r.bottom - h } else { r.bottom = r.top + h };
    let set_w = |r: &mut RECT, w: i32| if left { r.left = r.right - w } else { r.right = r.left + w };
    match edge {
        WMSZ_LEFT | WMSZ_RIGHT => set_h(r, h_of(w)),
        WMSZ_TOP | WMSZ_BOTTOM => set_w(r, w_of(h)),
        _ if h_of(w) >= h => set_h(r, h_of(w)),
        _ => set_w(r, w_of(h)),
    }
}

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
    // Maximized or full screen: no edges to resize by.
    if unsafe { IsZoomed(hwnd) } != 0 || FULL.load(Ordering::Relaxed) {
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

/// The pointer came over the window or left it: told to the pages (after
/// the procedure returns; only a change is).
fn pointer_in(yes: bool) {
    static IN: AtomicBool = AtomicBool::new(true);
    if IN.swap(yes, Ordering::Relaxed) != yes {
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            crate::with_app(|app| {
                if let Some(ui) = app.ui.upgrade() {
                    ui.set_pointer_in(yes);
                }
            })
        });
    }
}

unsafe extern "system" fn subclass(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => pointer_in(true),
        0x02A3 /* WM_MOUSELEAVE */ => pointer_in(false),
        _ => {}
    }
    unsafe {
        match msg {
            // No title bar: all client area. Maximized, the frame hangs off
            // the screen: inset all round.
            // Maximized: exactly the monitor's usable part (the frame Windows
            // hangs off the screen is per monitor DPI; this needs no maths).
            // (Both forms: without the flag Windows would count its own
            // frame, and the client would shrink by it until the next.)
            WM_NCCALCSIZE => {
                // Full screen: the whole window is client (the monitor).
                if FULL.load(Ordering::Relaxed) {
                    return 0;
                }
                if IsZoomed(hwnd) != 0 {
                    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
                    // The first rect either way (NCCALCSIZE_PARAMS starts with it).
                    let p = &mut *(l as *mut RECT);
                    let mut info: MONITORINFO = std::mem::zeroed();
                    info.cbSize = size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                        *p = info.rcWork;
                    } else {
                        let f = frame_inset();
                        p.left += f;
                        p.right -= f;
                        p.top += f;
                        p.bottom -= f;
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
            // In use or not: the sparing mode follows.
            WM_ACTIVATE => crate::eco::active(w & 0xFFFF != 0),
            // A new title or icon (winit sets them again with any of the
            // window's properties: picture in picture, full screen): Windows
            // paints its old, Windows 7 like title bar over the page for a
            // moment. Not while it is hidden from painting.
            WM_SETTEXT | WM_SETICON => {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                if style & WS_VISIBLE as isize == 0 {
                    return DefSubclassProc(hwnd, msg, w, l);
                }
                SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_VISIBLE as isize));
                let r = DefSubclassProc(hwnd, msg, w, l);
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                return r;
            }
            // The themes' own drawing of a title bar and a frame: none here.
            0x00AE /* WM_NCUAHDRAWCAPTION */ | 0x00AF /* WM_NCUAHDRAWFRAME */ => return 0,
            // The smallest window never past the screen's usable part
            // (else, on a small or scaled screen, Windows and the UI pull
            // the window's size back and forth: it shakes).
            WM_GETMINMAXINFO => {
                let r = DefSubclassProc(hwnd, msg, w, l);
                let m = &mut *(l as *mut MINMAXINFO);
                use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                    let work = info.rcWork;
                    m.ptMinTrackSize.x = m.ptMinTrackSize.x.min(work.right - work.left);
                    m.ptMinTrackSize.y = m.ptMinTrackSize.y.min(work.bottom - work.top);
                }
                return r;
            }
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
            // Picture in picture: resized, still the video's shape (no bars).
            WM_SIZING if SHAPE.load(Ordering::Relaxed) != 0 => {
                shaped(&mut *(l as *mut RECT), w as u32, f32::from_bits(SHAPE.load(Ordering::Relaxed)));
                return 1;
            }
            // Picture in picture resized: back into its corner, whole on
            // the screen (stretched past an edge, it hung off it).
            WM_EXITSIZEMOVE if SHAPE.load(Ordering::Relaxed) != 0 => {
                slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(crate::pip::dropped));
            }
            // Picture in picture on a screen of another scale: winit sizes
            // it first (for a framed window), then it is sized as it is.
            0x02E0 /* WM_DPICHANGED */ if SHAPE.load(Ordering::Relaxed) != 0 => {
                let r = DefSubclassProc(hwnd, msg, w, l);
                slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(crate::pip::rescaled));
                return r;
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

/// This app's window, once it is up.
fn own() -> Option<HWND> {
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    (!h.is_null()).then_some(h)
}

/// Full screen (or back): square corners, no border line, the frame's
/// styles not kept (Windows' own full screen popup).
pub fn set_full(full: bool) {
    FULL.store(full, Ordering::Relaxed);
    let Some(h) = own() else { return };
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
    let Some(h) = own() else { return };
    // SAFETY: our own window.
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h);
    }
}

/// The window in the middle of its screen's usable part.
pub fn centre() {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let Some(h) = own() else { return };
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

/// The window as it was before full screen or picture in picture (its
/// style and placement: where, how big, maximized or not): put back when
/// both are left, whichever way between them the viewer went.
static NORMAL: std::sync::Mutex<Option<(isize, WINDOWPLACEMENT)>> = std::sync::Mutex::new(None);

/// Keeps the window as it is now (if it is the usual window: nothing kept yet).
pub fn remember_normal() {
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    let mut kept = NORMAL.lock().unwrap();
    if h.is_null() || kept.is_some() {
        return;
    }
    // SAFETY: this window's own style and placement.
    unsafe {
        let mut place: WINDOWPLACEMENT = std::mem::zeroed();
        place.length = size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(h, &mut place) != 0 {
            *kept = Some((GetWindowLongPtrW(h, GWL_STYLE), place));
        }
    }
}

/// The usual window again, as and where it was (on a screen that is still
/// there: else in the middle of the nearest).
pub fn restore_normal() {
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    let Some((style, mut place)) = NORMAL.lock().unwrap().take() else { return };
    if h.is_null() {
        return;
    }
    // SAFETY: plain Win32 calls on this window's own style and placement.
    let gone = unsafe { MonitorFromRect(&place.rcNormalPosition, MONITOR_DEFAULTTONULL).is_null() };
    unsafe {
        SetWindowLongPtrW(h, GWL_STYLE, style);
        if gone {
            place.showCmd = SW_SHOWNORMAL as u32;
        }
        SetWindowPlacement(h, &place);
        SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER);
    }
    if gone {
        centre();
    }
}

/// The window's outer rect (px) exactly: picture in picture sizes it so.
/// (Slint's size is winit's inner size, which counts a frame this window
/// has not got: the window came out taller than the picture.)
pub fn place(x: i32, y: i32, w: i32, h: i32) {
    let Some(hwnd) = own() else { return };
    // SAFETY: this window.
    unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER) };
}

/// The main screen's scale (1.0 at 100 %): known before the window is up.
pub fn system_scale() -> f32 {
    // SAFETY: no arguments, no pointers.
    unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as f32 / 96. }
}

/// As if the viewer resized the window to this rect (checks): placed, then
/// the end of a resize told.
pub fn resized_to(x: i32, y: i32, w: i32, h: i32) {
    place(x, y, w, h);
    let Some(hwnd) = own() else { return };
    // SAFETY: this window.
    unsafe { SendMessageW(hwnd, WM_EXITSIZEMOVE, 0, 0) };
}

/// The window's outer rect (left, top, width, height), px.
pub fn rect() -> Option<(i32, i32, i32, i32)> {
    let hwnd = HWND_.load(Ordering::Relaxed) as HWND;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: this window; a RECT to fill.
    (!hwnd.is_null() && unsafe { GetWindowRect(hwnd, &mut r) } != 0).then(|| (r.left, r.top, r.right - r.left, r.bottom - r.top))
}

/// The client area's size, px (checks).
pub fn client() -> Option<(i32, i32)> {
    let hwnd = HWND_.load(Ordering::Relaxed) as HWND;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: this window; a RECT to fill.
    (!hwnd.is_null() && unsafe { GetClientRect(hwnd, &mut r) } != 0).then_some((r.right, r.bottom))
}

/// Not maximized (picture in picture sizes the window itself).
pub fn unmaximize() {
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    // SAFETY: this window.
    unsafe {
        if !h.is_null() && IsZoomed(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
    }
}

/// Real full screen (as a browser's): a popup over the whole monitor,
/// taskbar included, whatever the window was (a maximized one kept to the
/// usable part before). Off: `restore` puts the usual window back (else
/// only the frame comes back: picture in picture follows).
pub fn full_screen(on: bool, restore: bool) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let Some(h) = own() else { return };
    // SAFETY: this window's own style and placement.
    unsafe {
        if on {
            if FULL.load(Ordering::Relaxed) {
                return;
            }
            remember_normal();
            let style = GetWindowLongPtrW(h, GWL_STYLE);
            set_full(true);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
                return;
            }
            let m = info.rcMonitor;
            SetWindowLongPtrW(h, GWL_STYLE, ((style as u32 & !(FRAME_STYLE | WS_MAXIMIZE)) | WS_POPUP | WS_VISIBLE) as isize);
            // A pixel taller than the monitor: an OpenGL window exactly over
            // a whole monitor is taken by some drivers for an exclusive full
            // screen, past Windows' compositor (DWM) — switching in and out
            // froze the desktop on some machines and showed old frames.
            SetWindowPos(h, HWND_TOP, m.left, m.top, m.right - m.left, m.bottom - m.top + 1, SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
        } else {
            if !FULL.load(Ordering::Relaxed) {
                return;
            }
            set_full(false);
            if restore {
                restore_normal();
            } else {
                let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
                SetWindowLongPtrW(h, GWL_STYLE, ((style & !WS_POPUP) | FRAME_STYLE | WS_VISIBLE) as isize);
                SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corner_keeps_the_shape() {
        let mut r = RECT { left: 0, top: 0, right: 640, bottom: 300 };
        shaped(&mut r, WMSZ_BOTTOMRIGHT, 16. / 9.);
        assert_eq!((r.right, r.bottom), (640, 360));
        let mut r = RECT { left: 100, top: 100, right: 580, bottom: 500 };
        shaped(&mut r, WMSZ_TOP, 16. / 9.);
        assert_eq!((r.left, r.right, r.bottom), (100, 811, 500));
        let mut r = RECT { left: 100, top: 100, right: 580, bottom: 400 };
        shaped(&mut r, WMSZ_TOPLEFT, 2.);
        assert_eq!((r.left, r.top, r.right, r.bottom), (-20, 100, 580, 400));
    }
}
