//! The window without Windows' title bar: the pages go to the very top, the
//! minimize / maximize / close buttons are drawn by the UI over the page's
//! top right corner (Windows 11's look), and Windows is told where they are
//! (WM_NCHITTEST), so it handles their clicks and shows its snap layouts
//! over «maximize». The resize edges stay; the page's bar drags the window
//! (`drag`). The frame's styles stay too: rounded corners, the shadow,
//! Windows' own animations. Picture in picture is a window of its own,
//! handled here the same way (`install_pip`): no buttons, the video's shape
//! kept while resized, no taskbar button.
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
/// Picture in picture's own window, once it is up.
static PIP_HWND: AtomicIsize = AtomicIsize::new(0);
/// The subclass' data for picture in picture's window.
const PIP: usize = 1;
/// Picture in picture's styles: resized by its edges, rounded, a shadow
/// (no caption buttons, no maximizing).
const PIP_STYLE: u32 = WS_CAPTION | WS_THICKFRAME;
/// No buttons: full screen.
static BARE: AtomicBool = AtomicBool::new(false);
/// Full screen: no frame of any kind (corners, border, styles).
static FULL: AtomicBool = AtomicBool::new(false);
/// Picture in picture: the shape its window keeps while resized (the
/// video's width / height, as f32 bits; 0: any).
static SHAPE: AtomicU32 = AtomicU32::new(0);

/// The scale of the screen picture in picture's window is on.
pub fn pip_scale() -> Option<f32> {
    let h = pip_own()?;
    // SAFETY: our own window's DPI.
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(h) };
    (dpi > 0).then(|| dpi as f32 / 96.)
}

/// Picture in picture's window keeps this shape (width / height) while
/// resized; none: any.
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
unsafe fn hit(hwnd: HWND, x: i32, y: i32, pip: bool) -> u32 {
    let mut c: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut c) };
    let k = scale(hwnd);
    if !pip && !BARE.load(Ordering::Relaxed) {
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
    if unsafe { IsZoomed(hwnd) } != 0 || (!pip && FULL.load(Ordering::Relaxed)) {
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

/// The pointer came over a window or left it: told to its page (after
/// the procedure returns; only a change is).
fn pointer_in(pip: bool, yes: bool) {
    static IN: AtomicBool = AtomicBool::new(true);
    static PIP_IN: AtomicBool = AtomicBool::new(true);
    if (if pip { &PIP_IN } else { &IN }).swap(yes, Ordering::Relaxed) != yes {
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if pip {
                crate::pip::pointer_in(yes);
                return;
            }
            crate::with_app(|app| {
                if let Some(ui) = app.ui.upgrade() {
                    ui.set_pointer_in(yes);
                }
            })
        });
    }
}

unsafe extern "system" fn subclass(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, data: usize) -> LRESULT {
    let pip = data == PIP;
    match msg {
        WM_MOUSEMOVE => pointer_in(pip, true),
        0x02A3 /* WM_MOUSELEAVE */ => pointer_in(pip, false),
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
                if pip || FULL.load(Ordering::Relaxed) {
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
            WM_XBUTTONUP if !pip => {
                let forward = (w >> 16) & 0xffff == 2;
                go(forward);
            }
            // The keyboard's browser keys (the mouse's come as XBUTTONUP).
            WM_APPCOMMAND if !pip => {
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
            // (Focus in or out.) With a visual style Windows ignores the
            // -1 («don't repaint») and paints its old caption anyway, for a
            // moment, over the page: hidden from painting meanwhile, as for
            // a new title below. The rest (winit's focus) goes on as usual.
            WM_NCACTIVATE => {
                let r = hidden_from_painting(hwnd, || DefSubclassProc(hwnd, msg, w, -1));
                repaint(pip);
                return r;
            }
            // In use or not: the sparing mode follows.
            WM_ACTIVATE if !pip => crate::eco::active(w & 0xFFFF != 0),
            // A new title or icon (winit sets them again with any of the
            // window's properties: picture in picture, full screen): Windows
            // paints its old, Windows 7 like title bar over the page for a
            // moment. Not while it is hidden from painting.
            WM_SETTEXT | WM_SETICON => {
                let r = hidden_from_painting(hwnd, || DefSubclassProc(hwnd, msg, w, l));
                repaint(pip);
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
            // The window has no frame of its own to paint (it is all page):
            // Windows' painting of one is never let through. (DWM draws the
            // shadow and the border by itself; this is only Windows' GDI
            // frame, the old look, painted over the page.)
            WM_NCPAINT => {
                repaint(pip);
                return 0;
            }
            // Windows took the frame from the compositor or gave it back
            // (full screen, a driver's own full screen): whatever it painted
            // meanwhile goes under the page again.
            0x031F /* WM_DWMNCRENDERINGCHANGED */ => repaint(pip),
            WM_NCHITTEST => {
                let mut p = POINT { x: (l & 0xffff) as i16 as i32, y: ((l >> 16) & 0xffff) as i16 as i32 };
                ScreenToClient(hwnd, &mut p);
                return hit(hwnd, p.x, p.y, pip) as LRESULT;
            }
            WM_NCMOUSEMOVE => {
                // (The player hears it too: its controls come back.)
                let mut at = POINT { x: (l & 0xffff) as i16 as i32, y: ((l >> 16) & 0xffff) as i16 as i32 };
                ScreenToClient(hwnd, &mut at);
                let k = scale(hwnd);
                if pip {
                    crate::pip::wake();
                } else {
                    crate::frame_mouse_moved(at.x as f32 / k, at.y as f32 / k);
                }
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
            WM_SIZING if pip && SHAPE.load(Ordering::Relaxed) != 0 => {
                shaped(&mut *(l as *mut RECT), w as u32, f32::from_bits(SHAPE.load(Ordering::Relaxed)));
                return 1;
            }
            // Picture in picture resized: back into its corner, whole on
            // the screen (stretched past an edge, it hung off it).
            WM_EXITSIZEMOVE if pip => {
                slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(crate::pip::dropped));
            }
            // Picture in picture on a screen of another scale: winit sizes
            // it first (for a framed window), then it is sized as it is.
            0x02E0 /* WM_DPICHANGED */ if pip => {
                let r = DefSubclassProc(hwnd, msg, w, l);
                slint::Timer::single_shot(std::time::Duration::ZERO, || crate::with_app(crate::pip::rescaled));
                return r;
            }
            // winit recomputes styles (maximize, focus): keep the frame's.
            WM_STYLECHANGING if w as i32 == GWL_STYLE && (pip || !FULL.load(Ordering::Relaxed)) => {
                let s = &mut *(l as *mut STYLESTRUCT);
                s.styleNew |= if pip { PIP_STYLE } else { FRAME_STYLE };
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
    window.on_winit_window_event(|w, e| {
        crate::window_input(e, w.scale_factor());
        slint::winit_030::EventResult::Propagate
    });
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
            composed_frame(hwnd);
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    });
    HWND_.load(Ordering::Relaxed) != 0
}

/// Picture in picture's window, once it is up (false until then): the
/// main window's look without its buttons; off the taskbar.
pub fn install_pip(window: &slint::Window) -> bool {
    if PIP_HWND.load(Ordering::Relaxed) != 0 {
        return true;
    }
    window.with_winit_window(|w| {
        use winit::platform::windows::WindowExtWindows;
        let Some(hwnd) = handle(w) else { return };
        w.set_skip_taskbar(true);
        unsafe {
            if SetWindowSubclass(hwnd, Some(subclass), ID, PIP) == 0 {
                return;
            }
            PIP_HWND.store(hwnd as isize, Ordering::Relaxed);
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            SetWindowLongPtrW(hwnd, GWL_STYLE, ((style & !(WS_MAXIMIZEBOX | WS_MINIMIZEBOX)) | PIP_STYLE) as isize);
            let dark: i32 = 1;
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
            let round: i32 = 2; // DWMWCP_ROUND
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&round as *const i32).cast(), 4);
            composed_frame(hwnd);
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    });
    PIP_HWND.load(Ordering::Relaxed) != 0
}

fn pip_own() -> Option<HWND> {
    let h = PIP_HWND.load(Ordering::Relaxed) as HWND;
    (!h.is_null()).then_some(h)
}

/// Picture in picture's window placed at this outer rect, px.
pub fn pip_place(x: i32, y: i32, w: i32, h: i32) {
    let Some(hwnd) = pip_own() else { return };
    // SAFETY: our own window.
    unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER) };
}

/// Picture in picture's window's outer rect (left, top, width, height), px.
pub fn pip_rect() -> Option<(i32, i32, i32, i32)> {
    let hwnd = pip_own()?;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: our own window; a RECT to fill.
    (unsafe { GetWindowRect(hwnd, &mut r) } != 0).then(|| (r.left, r.top, r.right - r.left, r.bottom - r.top))
}

/// The window's frame is always the compositor's (DWM's), whatever its
/// styles. By default that follows the styles: full screen takes the
/// frame's styles off, and from then until they are back and settled
/// Windows itself paints a frame whenever it thinks one is due — its old
/// one, title bar and all (the Windows 7 look), over the page. On a paused
/// video nothing drew over it again: it stayed.
unsafe fn composed_frame(hwnd: HWND) {
    // KINOPUB_NC_BASIC=1 (checks): the frame left to Windows itself, as in
    // its worst moments — every way it could paint one shows.
    let basic = std::env::var_os("KINOPUB_NC_BASIC").is_some();
    let policy: i32 = if basic { 1 /* DWMNCRP_DISABLED */ } else { 2 /* DWMNCRP_ENABLED */ };
    unsafe { DwmSetWindowAttribute(hwnd, 2 /* DWMWA_NCRENDERING_POLICY */, (&policy as *const i32).cast(), 4) };
}

/// `f` with the window's WS_VISIBLE off: Windows paints no frame or
/// caption on a window it takes for hidden (the window does not go out of
/// sight: only the style's bit changes, and back).
unsafe fn hidden_from_painting(hwnd: HWND, f: impl FnOnce() -> LRESULT) -> LRESULT {
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    if style & WS_VISIBLE as isize == 0 {
        return f();
    }
    unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_VISIBLE as isize)) };
    let r = f();
    unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, style) };
    r
}

/// The page drawn again at once (over anything Windows painted on the
/// window: a paused video draws nothing by itself). After the message.
fn repaint(pip: bool) {
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if pip {
            crate::pip::repaint();
            return;
        }
        crate::with_app(|app| {
            if let Some(ui) = app.ui.upgrade() {
                slint::ComponentHandle::window(&ui).request_redraw();
            }
        })
    });
}

/// The page drawn again now and a few times soon (after full screen: over
/// anything Windows painted on it meanwhile, also while a video is paused).
fn redraw_soon() {
    for ms in [0u64, 120, 400, 900] {
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), || {
            crate::with_app(|app| {
                if let Some(ui) = app.ui.upgrade() {
                    slint::ComponentHandle::window(&ui).request_redraw();
                }
            })
        });
    }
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
            redraw_soon();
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
