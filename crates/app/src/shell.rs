//! Small things asked of Windows: a text into the clipboard, a link opened
//! in the browser, the system's name; and a QR code drawn for a link.
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// `text` into the clipboard; false when Windows would not take it.
pub fn copy(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let w = wide(text);
    // SAFETY: a block of our own, filled and handed to the clipboard (which
    // owns it from then on; freed here only if it was not taken).
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let block = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        let mut taken = false;
        if !block.is_null() {
            let to = GlobalLock(block) as *mut u16;
            if !to.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), to, w.len());
                GlobalUnlock(block);
                taken = !SetClipboardData(CF_UNICODETEXT, block as HANDLE).is_null();
            }
            if !taken {
                GlobalFree(block);
            }
        }
        CloseClipboard();
        taken
    }
}

/// A web link in the viewer's browser (nothing else is opened this way).
pub fn open(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let (verb, url) = (wide("open"), wide(url));
    // SAFETY: two strings of ours, alive for the call.
    unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), url.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
}

/// «Windows 11» / «Windows 10» with the build: the true one (the
/// documented calls answer for an older Windows without a manifest).
pub fn windows() -> String {
    #[repr(C)]
    struct Version {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        pack: [u16; 128],
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(v: *mut Version) -> i32;
    }
    let mut v = Version { size: size_of::<Version>() as u32, major: 0, minor: 0, build: 0, platform: 0, pack: [0; 128] };
    // SAFETY: the struct RtlGetVersion fills (RTL_OSVERSIONINFOW), its size set.
    if unsafe { RtlGetVersion(&mut v) } != 0 || v.major == 0 {
        return "Windows".into();
    }
    let name = if v.major == 10 && v.build >= 22000 { "11".to_string() } else { v.major.to_string() };
    format!("Windows {name} ({})", v.build)
}

/// While a video plays: the screen does not dim or turn off and the
/// computer does not go to sleep by itself (mpv does this only for a window
/// of its own, which it has not got here). Called on the UI thread: the
/// request is the thread's, and ends with `false`.
pub fn keep_awake(on: bool) {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if ON.swap(on, std::sync::atomic::Ordering::Relaxed) == on {
        return;
    }
    // SAFETY: a plain Win32 call.
    unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
}

/// A QR code of `text`: dark on white, with its quiet edge.
pub fn qr(text: &str) -> Option<slint::Image> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let (n, scale, quiet) = (code.size(), 8, 3);
    let side = ((n + 2 * quiet) * scale) as u32;
    let mut px = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(side, side);
    for (i, p) in px.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i as u32 % side) as i32 / scale - quiet, (i as u32 / side) as i32 / scale - quiet);
        let v = if code.get_module(x, y) { 0x14 } else { 0xff };
        *p = slint::Rgba8Pixel { r: v, g: v, b: v, a: 0xff };
    }
    Some(slint::Image::from_rgba8(px))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_has_a_name_and_a_build() {
        let w = super::windows();
        assert!(w.starts_with("Windows ") && w.ends_with(')'), "{w}");
    }

    #[test]
    fn a_link_makes_a_code() {
        let image = super::qr("https://kino.watch/device").unwrap();
        // 25 modules (version 2) and the quiet edge, 8 px each.
        assert_eq!(image.size().width, (25 + 6) * 8);
    }
}
