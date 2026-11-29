//! Posters and banners: fetched by a few workers, kept on disk
//! (%LOCALAPPDATA%\Kinopub\images, trimmed to `DISK_MAX` by last use),
//! decoded and scaled off the UI thread, and the last few hundred kept
//! decoded in memory; the UI thread only wraps the pixels into an image.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, SystemTime},
};

/// The disk cache's size: past it, the least recently used go.
const DISK_MAX: u64 = 1500 << 20;
const DISK_AFTER_TRIM: u64 = 1000 << 20;
/// Decoded pictures kept in memory (a poster at 340 px is ~0.7 MB, a
/// banner at 1920 px ~8 MB): at most so many, and so many bytes.
const MEMORY_ITEMS: usize = 400;
const MEMORY_BYTES: usize = 160 << 20;

/// The last decoded pictures by (url, width), least recent first.
#[derive(Default)]
struct Memory {
    map: HashMap<(String, u32), Pixels>,
    order: VecDeque<(String, u32)>,
    bytes: usize,
}

fn size(px: &Pixels) -> usize {
    px.width() as usize * px.height() as usize * 4
}

impl Memory {
    fn get(&mut self, key: &(String, u32)) -> Option<Pixels> {
        let px = self.map.get(key)?.clone();
        if let Some(at) = self.order.iter().position(|k| k == key) {
            let k = self.order.remove(at).unwrap();
            self.order.push_back(k);
        }
        Some(px)
    }
    fn put(&mut self, key: (String, u32), px: Pixels) {
        self.bytes += size(&px);
        match self.map.insert(key.clone(), px) {
            Some(old) => self.bytes -= size(&old),
            None => self.order.push_back(key),
        }
        while self.order.len() > MEMORY_ITEMS || (self.bytes > MEMORY_BYTES && self.order.len() > 1) {
            if let Some(old) = self.order.pop_front()
                && let Some(px) = self.map.remove(&old)
            {
                self.bytes -= size(&px);
            }
        }
    }
}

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
    memory: Arc<Mutex<Memory>>,
    /// The window's scale ×100 (see `fit`).
    scale: Arc<std::sync::atomic::AtomicU32>,
}

/// The widths asked for are for a screen at 200 % (a card twice its size
/// in pixels). On a screen at 100 % that is four times the memory for
/// nothing: cards' pictures (not the banners, as wide as the window) are
/// decoded for the scale there is, a little over for the card grown under
/// the pointer, in steps of 20 px.
fn fit(width: u32, scale: u32) -> u32 {
    if width > 1000 || scale >= 200 {
        return width;
    }
    let w = (width * scale.max(100) * 11).div_ceil(2000);
    w.div_ceil(20) * 20
}

impl Loader {
    pub fn new(workers: usize) -> Self {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let dir = cache_dir();
        let _ = std::fs::create_dir_all(&dir);
        {
            let dir = dir.clone();
            // Later: the first posters come off the same disk.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(30));
                trim(&dir, DISK_MAX, DISK_AFTER_TRIM)
            });
        }
        let memory = Arc::new(Mutex::new(Memory::default()));
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into();
        for _ in 0..workers {
            let (rx, dir, agent, memory) = (rx.clone(), dir.clone(), agent.clone(), memory.clone());
            std::thread::spawn(move || work(&rx, &dir, &agent, &memory));
        }
        Self { tx, memory, scale: Arc::new(std::sync::atomic::AtomicU32::new(200)) }
    }

    /// The window's scale (1.0 at 100 %), as it becomes known or changes.
    pub fn set_scale(&self, scale: f32) {
        self.scale.store((scale * 100.).round() as u32, std::sync::atomic::Ordering::Relaxed);
    }

    /// Loads `url` at most `width` px wide and calls `done` (on a worker:
    /// hop to the UI thread from there). Nothing is called on a failure.
    pub fn load(&self, url: &str, width: u32, done: impl FnOnce(Pixels) + Send + 'static) {
        if url.is_empty() {
            return;
        }
        let width = fit(width, self.scale.load(std::sync::atomic::Ordering::Relaxed));
        // Decoded before: no worker, no disk.
        let hit = self.memory.lock().unwrap().get(&(url.to_string(), width));
        if let Some(px) = hit {
            done(px);
            return;
        }
        let _ = self.tx.send(Job { url: url.to_string(), width, done: Box::new(done) });
    }
}

fn work(rx: &Mutex<Receiver<Job>>, dir: &Path, agent: &ureq::Agent, memory: &Mutex<Memory>) {
    loop {
        let Ok(job) = rx.lock().unwrap().recv() else { return };
        let key = (job.url.clone(), job.width);
        // Asked twice before the first was ready.
        if let Some(px) = memory.lock().unwrap().get(&key) {
            (job.done)(px);
            continue;
        }
        match fetch(&job.url, dir, agent).and_then(|bytes| decode(&bytes, job.width)) {
            Ok(px) => {
                memory.lock().unwrap().put(key, px.clone());
                (job.done)(px)
            }
            Err(e) => eprintln!("image {}: {e}", job.url),
        }
    }
}

/// Least recently used files out until the folder is under `to`, once it
/// is past `max`.
fn trim(dir: &Path, max: u64, to: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= to {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// The bytes from the disk cache, or downloaded and kept there.
fn fetch(url: &str, dir: &std::path::Path, agent: &ureq::Agent) -> Result<Vec<u8>, String> {
    let path = dir.join(format!("{:016x}", fnv(url)));
    if let Ok(b) = std::fs::read(&path) {
        // Used now: the trim keeps it (marked once a day, not every read).
        let old = std::fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d > Duration::from_secs(24 * 3600)));
        if old && let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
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
    let rgba = img.into_rgba8();
    Ok(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

fn cache_dir() -> PathBuf {
    crate::data_dir().join("images")
}

/// FNV-1a: a file name for a URL.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_pictures_follow_the_screens_scale() {
        // 200 %: as asked. 100 %: half and a little, in steps of 20.
        assert_eq!(fit(340, 200), 340);
        assert_eq!(fit(340, 100), 200);
        assert_eq!(fit(640, 100), 360);
        assert_eq!(fit(340, 150), 300);
        // A banner is as wide as the window whatever the scale.
        assert_eq!(fit(1920, 100), 1920);
    }

    #[test]
    fn memory_drops_the_least_recent() {
        let mut m = Memory::default();
        let px = || SharedPixelBuffer::<Rgba8Pixel>::new(1, 1);
        for i in 0..MEMORY_ITEMS + 1 {
            m.put((i.to_string(), 1), px());
            if i == 1 {
                // «0» used again: «1» is now the oldest.
                assert!(m.get(&("0".into(), 1)).is_some());
            }
        }
        assert!(m.get(&("0".into(), 1)).is_some());
        assert!(m.get(&("1".into(), 1)).is_none());
        assert_eq!(m.map.len(), MEMORY_ITEMS);
    }

    #[test]
    fn trim_keeps_the_newest() {
        let dir = std::env::temp_dir().join(format!("kinopub-trim-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (i, age) in [(0, 30u64), (1, 20), (2, 10)] {
            let p = dir.join(i.to_string());
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        trim(&dir, 250, 150);
        assert!(!dir.join("0").exists() && !dir.join("1").exists() && dir.join("2").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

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
