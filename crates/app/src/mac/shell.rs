//! Small things asked of macOS: a text into the clipboard, a link opened in
//! the browser, the system's name; and a QR code drawn for a link.
use objc2::MainThreadMarker;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSProcessInfo, NSString, NSURL};

/// `text` into the clipboard; false when it would not take it.
pub fn copy(text: &str) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    // SAFETY: AppKit's own constant for plain text.
    board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

/// A web link in the viewer's browser (nothing else is opened this way).
pub fn open(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    if let Some(u) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

/// «macOS 15.2» and the like.
pub fn windows() -> String {
    let v = NSProcessInfo::processInfo().operatingSystemVersion();
    if v.patchVersion > 0 {
        format!("macOS {}.{}.{}", v.majorVersion, v.minorVersion, v.patchVersion)
    } else {
        format!("macOS {}.{}", v.majorVersion, v.minorVersion)
    }
}

thread_local! {
    /// The system's token for «a video plays» (see `keep_awake`).
    static AWAKE: std::cell::RefCell<Option<objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>>> = const { std::cell::RefCell::new(None) };
}

/// While a video plays: the screen does not dim or turn off and the Mac
/// does not go to sleep by itself (mpv does this only for a window of its
/// own, which it has not got here). An activity of the process, begun and
/// ended on the UI thread.
pub fn keep_awake(on: bool) {
    use objc2_foundation::NSActivityOptions;
    AWAKE.with(|a| {
        let mut a = a.borrow_mut();
        if on == a.is_some() {
            return;
        }
        let info = NSProcessInfo::processInfo();
        if on {
            let options = NSActivityOptions::IdleDisplaySleepDisabled | NSActivityOptions::IdleSystemSleepDisabled;
            *a = Some(info.beginActivityWithOptions_reason(options, &NSString::from_str("Kinopub plays a video")));
        } else if let Some(token) = a.take() {
            // SAFETY: the token `beginActivityWithOptions:reason:` gave.
            unsafe { info.endActivity(&token) };
        }
    });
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
    fn the_system_has_a_name() {
        assert!(super::windows().starts_with("macOS "));
    }

    #[test]
    fn a_link_makes_a_code() {
        let image = super::qr("https://kino.watch/device").unwrap();
        assert_eq!(image.size().width, (25 + 6) * 8);
    }
}
