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
