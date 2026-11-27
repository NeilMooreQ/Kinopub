//! Posters and banners: fetched by a few workers, kept on disk
//! (%LOCALAPPDATA%\Kinopub\images), decoded and scaled off the UI thread;
//! the UI thread only wraps the pixels into an image.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    time::Duration,
};

/// Pixels ready for `slint::Image::from_rgba8`.
pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

type Done = Box<dyn FnOnce(Pixels) + Send>;

struct Job {
    url: String,
    /// Scaled down to this width (never up).
    width: u32,
    done: Done,
}

#[derive(Clone)]
pub struct Loader {
    tx: Sender<Job>,
}

impl Loader {
    pub fn new(workers: usize) -> Self {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let dir = cache_dir();
        let _ = std::fs::create_dir_all(&dir);
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
        for _ in 0..workers {
            let (rx, dir, agent) = (rx.clone(), dir.clone(), agent.clone());
            std::thread::spawn(move || work(&rx, &dir, &agent));
        }
        Self { tx }
    }

    /// Loads `url` at most `width` px wide and calls `done` (on a worker:
    /// hop to the UI thread from there). Nothing is called on a failure.
    pub fn load(&self, url: &str, width: u32, done: impl FnOnce(Pixels) + Send + 'static) {
        if url.is_empty() {
            return;
        }
        let _ = self.tx.send(Job { url: url.to_string(), width, done: Box::new(done) });
    }
}

fn work(rx: &Mutex<Receiver<Job>>, dir: &std::path::Path, agent: &ureq::Agent) {
    loop {
        let Ok(job) = rx.lock().unwrap().recv() else { return };
        match fetch(&job.url, dir, agent).and_then(|bytes| decode(&bytes, job.width)) {
            Ok(px) => (job.done)(px),
            Err(e) => eprintln!("image {}: {e}", job.url),
        }
    }
}

/// The bytes from the disk cache, or downloaded and kept there.
fn fetch(url: &str, dir: &std::path::Path, agent: &ureq::Agent) -> Result<Vec<u8>, String> {
    let path = dir.join(format!("{:016x}", fnv(url)));
    if let Ok(b) = std::fs::read(&path) {
        return Ok(b);
    }
    let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let bytes = resp.body_mut().with_config().limit(20 << 20).read_to_vec().map_err(|e| e.to_string())?;
    // Written whole, then renamed: a half file never looks cached.
    let tmp = path.with_extension("part");
    if std::fs::write(&tmp, &bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    Ok(bytes)
}

fn decode(bytes: &[u8], width: u32) -> Result<Pixels, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let img = if img.width() > width {
        let h = (u64::from(img.height()) * u64::from(width) / u64::from(img.width())).max(1) as u32;
        img.resize_exact(width, h, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("Kinopub").join("images")
}

/// FNV-1a: a file name for a URL.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

#[cfg(test)]
mod tests {
    #[test]
    fn scales_down_not_up() {
        let mut png = Vec::new();
        image::RgbaImage::new(400, 600)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let px = super::decode(&png, 200).unwrap();
        assert_eq!((px.width(), px.height()), (200, 300));
        let px = super::decode(&png, 800).unwrap();
        assert_eq!((px.width(), px.height()), (400, 600));
    }
}
