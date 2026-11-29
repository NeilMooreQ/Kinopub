//! A video's last frame kept as a picture (shown while it loads again), and the checks' screenshots.
use super::*;

pub(super) fn stills_dir() -> std::path::PathBuf {
    crate::data_dir().join("frames")
}

/// A video's still: title, season, episode.
pub(super) fn still_key(n: &Now) -> String {
    format!("{}-{}-{}", n.item.id, n.season.unwrap_or(0), n.video.number)
}

/// The still saved (960 px wide), the oldest gone past 300.
pub(super) fn save_still(key: &str, px: Vec<u8>, w: u32, h: u32) {
    let Some(img) = image::RgbaImage::from_raw(w, h, px) else { return };
    // A black frame (nothing shown yet) is no still.
    if img.pixels().step_by(97).all(|p| p[0] < 12 && p[1] < 12 && p[2] < 12) {
        return;
    }
    let img = if w > 960 { image::imageops::resize(&img, 960, h * 960 / w, image::imageops::FilterType::Triangle) } else { img };
    let dir = stills_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = image::DynamicImage::ImageRgba8(img).to_rgb8().save(dir.join(format!("{key}.jpg")));
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() > 300 {
        files.sort();
        for (_, p) in files.iter().take(files.len() - 300) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The still kept for a video (shown while it opens), if any.
pub(super) fn load_still(key: &str) -> Option<slint::Image> {
    let img = image::open(stills_dir().join(format!("{key}.jpg"))).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
    Some(slint::Image::from_rgba8(buf))
}

/// A picture of the next frame as drawn (video and UI), for checks: Slint's
/// own snapshot draws the UI alone.
/// A picture of the window to save on the next frame; and then quit.
pub(super) static GL_SHOT: Mutex<Option<(std::ffi::OsString, bool)>> = Mutex::new(None);

pub fn shot_frame(ui: &AppWindow, path: &std::ffi::OsStr) {
    // And mpv's own picture of the decoded frame, beside it.
    let raw = std::path::Path::new(path).with_extension("mpv.png").to_string_lossy().into_owned();
    send(move |mpv| {
        let _ = mpv.command(&["screenshot-to-file", &raw, "video"]);
    });
    *GL_SHOT.lock().unwrap() = Some((path.to_owned(), true));
    ui.window().request_redraw();
}

/// A picture of the window as drawn (any screen) on the next frame; the
/// app goes on (checks).
pub fn shot_window(ui: &AppWindow, path: &std::ffi::OsStr) {
    *GL_SHOT.lock().unwrap() = Some((path.to_owned(), false));
    ui.window().request_redraw();
}

pub(super) fn read_frame(gpa: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void, w: u32, h: u32, path: &std::ffi::OsStr) {
    type ReadPixels = unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut std::ffi::c_void);
    let f = gpa(c"glReadPixels");
    if f.is_null() {
        return;
    }
    // SAFETY: glReadPixels' signature; the buffer holds w×h RGBA.
    let read: ReadPixels = unsafe { std::mem::transmute(f) };
    let mut px = vec![0u8; (w * h * 4) as usize];
    unsafe { read(0, 0, w as i32, h as i32, 0x1908, 0x1401, px.as_mut_ptr().cast()) };
    // OpenGL's rows go bottom up.
    let row = (w * 4) as usize;
    let flipped: Vec<u8> = px.chunks(row).rev().flatten().copied().collect();
    if let Some(img) = image::RgbaImage::from_raw(w, h, flipped)
        && let Err(e) = img.save(path)
    {
        eprintln!("shot: {e}");
    }
}
