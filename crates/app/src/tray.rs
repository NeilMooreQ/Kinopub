//! The icon in the notification area: the window's close button hides the
//! window there (a film goes on, heard and not seen), a click on the icon
//! brings it back, «Выход» in its menu ends the app.
//!
//! The icon lives on a hidden window of its own (not Slint's): it works
//! when the app starts hidden (`--hidden`), hears Explorer's restart
//! («TaskbarCreated») and lets a second start find this one by its class.
use crate::{App, data_dir, with_app};
use slint::ComponentHandle;
use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

/// The icon's messages (clicks).
const WM_TRAY: u32 = WM_APP + 1;
/// From a second start: the window up.
pub const WM_SHOW: u32 = WM_APP + 2;
const OPEN: usize = 1;
const QUIT: usize = 2;

static HWND_: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// The window is hidden in the tray.
static HIDDEN: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// This data folder's tray window class (one app per data folder).
pub fn class_name() -> Vec<u16> {
    wide(&format!("KinopubTray-{:x}", kinopub_core::cache::fnv(&data_dir().to_string_lossy())))
}

/// The hidden window and the icon (on the UI thread, before the loop runs).
pub fn install(hidden: bool) {
    HIDDEN.store(hidden, Ordering::Relaxed);
    // SAFETY: a window class and a window of this process, on this thread.
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = class_name();
        let wc = WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let title = wide("Kinopub tray");
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if h.is_null() {
            return;
        }
        HWND_.store(h as isize, Ordering::Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        add(h);
    }
}

fn icon_data(h: HWND) -> NOTIFYICONDATAW {
    // SAFETY: a plain struct, zero is its empty value.
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = h;
    d.uID = 1;
    d
}

fn add(h: HWND) {
    let mut d = icon_data(h);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    // SAFETY: the exe's own icon resource, small size; its id as a pointer
    // (MAKEINTRESOURCE(1): id 1 of icon/kinopub.rc, the number itself).
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        d.hIcon = LoadImageW(inst, std::ptr::without_provenance::<u16>(1), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR) as HICON;
    }
    for (slot, c) in d.szTip.iter_mut().zip("Kinopub".encode_utf16()) {
        *slot = c;
    }
    // SAFETY: the icon of our own window.
    unsafe { Shell_NotifyIconW(NIM_ADD, &d) };
}

/// The icon off (on quitting).
pub fn remove() {
    let h = HWND_.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        // SAFETY: our own icon.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(h)) };
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match (l as u32) & 0xFFFF {
                WM_LBUTTONUP => later(show),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(h),
                _ => {}
            }
            0
        }
        WM_SHOW => {
            later(show);
            0
        }
        // Explorer started again: the icon anew.
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            add(h);
            0
        }
        // SAFETY: the default handling of our own window.
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

/// After the window procedure returns (Slint is not entered from inside it).
fn later(f: fn(&Rc<App>)) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

fn menu(h: HWND) {
    // SAFETY: a menu made, shown and destroyed here.
    unsafe {
        let m = CreatePopupMenu();
        let (open_text, quit_text) = (wide("Открыть Kinopub"), wide("Выход"));
        AppendMenuW(m, MF_STRING, OPEN, open_text.as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(m, MF_STRING, QUIT, quit_text.as_ptr());
        SetMenuDefaultItem(m, OPEN as u32, 0);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // So the menu closes on a click elsewhere.
        SetForegroundWindow(h);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, h, std::ptr::null());
        PostMessageW(h, WM_NULL, 0, 0);
        DestroyMenu(m);
        match cmd as usize {
            OPEN => later(show),
            QUIT => later(quit),
            _ => {}
        }
    }
}

pub fn hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

/// The window back, in front.
pub fn show(app: &Rc<App>) {
    HIDDEN.store(false, Ordering::Relaxed);
    if let Some(ui) = app.ui.upgrade() {
        let _ = ui.show();
        crate::chrome::bring_forward();
    }
    crate::eco::apply(app);
}

/// The close button: into the tray; a film goes on playing.
pub fn hide(app: &Rc<App>) {
    crate::player::before_hide(app);
    HIDDEN.store(true, Ordering::Relaxed);
    crate::eco::apply(app);
}

/// «Выход»: the place kept, the icon off, the app ends.
pub fn quit(app: &Rc<App>) {
    crate::player::before_hide(app);
    remove();
    let _ = slint::quit_event_loop();
}

/// A new version waits (quiet updates) and nobody looks (or the app has
/// only just started, nothing played yet): start it now, hidden or shown
/// as this one, and leave.
pub fn restart_if_idle(app: &Rc<App>, just_started: bool) {
    if !(hidden() || just_started) || crate::player::playing(app) {
        return;
    }
    let pid = std::process::id().to_string();
    let mut args = vec!["--after", pid.as_str()];
    if hidden() {
        args.push("--hidden");
    }
    let started = std::process::Command::new(crate::update::app_path()).args(&args).spawn().is_ok();
    if started {
        quit(app);
    }
}
