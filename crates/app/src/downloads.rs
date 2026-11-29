//! Preloaded videos that stay on disk between runs: the stream of what plays
//! (and of the next episode) is saved whole, segment by segment, into
//! `<preload folder>\videos` as one MPEG-TS file; a saved one plays from
//! the disk. A download stopped (the app closed) goes on from where it was
//! the next time the video plays. Up to the settings' size: the longest
//! unwatched go first.
use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

/// A video in a quality and a voice, as a file name: «82354-1-2-1080p-a1».
pub type Key = String;

struct Job {
    key: Key,
    url: String,
    /// Asked for by hand: saved even with preload off.
    forced: bool,
}

/// Downloads under way: segments done of all.
static PROGRESS: Mutex<Option<std::collections::HashMap<Key, (usize, usize)>>> = Mutex::new(None);

/// How much of a video is saved, 0..1 (1: whole), if any.
pub fn progress(key: &str) -> Option<f32> {
    if file(key, "ts").exists() {
        return Some(1.);
    }
    let p = PROGRESS.lock().unwrap();
    p.as_ref()?.get(key).map(|(d, t)| if *t > 0 { *d as f32 / *t as f32 } else { 0. })
}

/// What became of a video on disk (in any quality and voice).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dl {
    None,
    /// Waits its turn.
    Queued,
    /// Downloading: how much, 0..1.
    Active(f32),
    Saved,
}

impl Dl {
    /// For the episode cards: 0 none, 1 queued, 2 downloading, 3 saved;
    /// and how much.
    pub fn code(self) -> (i32, f32) {
        match self {
            Dl::None => (0, 0.),
            Dl::Queued => (1, 0.),
            Dl::Active(p) => (2, p),
            Dl::Saved => (3, 1.),
        }
    }
}

/// The saved videos' names, read again at most every two seconds (each
/// episode card asks).
static SAVED: Mutex<Option<(std::time::Instant, std::sync::Arc<Vec<String>>)>> = Mutex::new(None);

fn saved_names() -> std::sync::Arc<Vec<String>> {
    let mut s = SAVED.lock().unwrap();
    if let Some((at, names)) = s.as_ref()
        && at.elapsed() < Duration::from_secs(2)
    {
        return names.clone();
    }
    let names: Vec<String> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ts"))
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .collect();
    let names = std::sync::Arc::new(names);
    *s = Some((std::time::Instant::now(), names.clone()));
    names
}

/// The videos' states by their keys' starts («82354-1-2-»: title, season,
/// episode), for a season's episodes at once (one look at what downloads,
/// waits and is saved for all of them).
pub fn states_of(prefixes: &[String]) -> Vec<Dl> {
    let active = ACTIVE.lock().unwrap().clone();
    let progress = active.as_deref().and_then(|a| PROGRESS.lock().unwrap().as_ref().and_then(|p| p.get(a).copied()));
    let pending: Vec<Key> = PENDING.lock().unwrap().iter().flatten().cloned().collect();
    let saved = saved_names();
    prefixes.iter().map(|p| state_in(p, active.as_deref(), progress, &pending, &saved)).collect()
}

fn state_in(prefix: &str, active: Option<&str>, progress: Option<(usize, usize)>, pending: &[Key], saved: &[String]) -> Dl {
    if active.is_some_and(|a| a.starts_with(prefix)) {
        return Dl::Active(progress.map_or(0., |(d, t)| if t > 0 { d as f32 / t as f32 } else { 0. }));
    }
    if pending.iter().any(|k| k.starts_with(prefix)) {
        return Dl::Queued;
    }
    if saved.iter().any(|k| k.starts_with(prefix)) {
        return Dl::Saved;
    }
    Dl::None
}

/// The saved copies of a video in other qualities or voices than `keep`
/// (`prefix`: its title, season and number) go.
pub fn forget_others(prefix: &str, keep: &str) {
    let keep = file(keep, "ts").file_stem().map(|s| s.to_os_string());
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let path = e.path();
        let stem = path.file_stem().map(|s| s.to_os_string());
        let name = stem.as_ref().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with(prefix) && stem != keep && ACTIVE.lock().unwrap().as_deref() != Some(name) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Saves the video now (asked for by hand), whatever the preload setting.
pub fn fetch_now(key: Key, url: String) {
    queue(key, url, true);
}

static QUEUE: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
/// Queued or downloading (one job per video).
static PENDING: Mutex<Option<HashSet<Key>>> = Mutex::new(None);
/// Downloading now (not evicted for room).
static ACTIVE: Mutex<Option<Key>> = Mutex::new(None);

pub fn dir() -> PathBuf {
    Path::new(&crate::settings::get().preload_dir).join("videos")
}

fn file(key: &str, ext: &str) -> PathBuf {
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    dir().join(format!("{safe}.{ext}"))
}

/// The saved video, if whole (and marked used: the last to be evicted).
pub fn local(key: &str) -> Option<PathBuf> {
    let f = file(key, "ts");
    let meta = std::fs::metadata(&f).ok()?;
    if meta.len() == 0 {
        return None;
    }
    if let Ok(h) = std::fs::File::options().write(true).open(&f) {
        let _ = h.set_modified(std::time::SystemTime::now());
    }
    Some(f)
}

/// Saves the video behind `url` (an HLS master or media playlist) unless
/// it is saved or on its way. In the background, one at a time.
pub fn fetch(key: Key, url: String) {
    queue(key, url, false);
}

fn queue(key: Key, url: String, forced: bool) {
    if url.is_empty() || local(&key).is_some() {
        return;
    }
    {
        let mut p = PENDING.lock().unwrap();
        if !p.get_or_insert_with(HashSet::new).insert(key.clone()) {
            return;
        }
    }
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("downloads".into())
            .spawn(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
                for job in rx {
                    *ACTIVE.lock().unwrap() = Some(job.key.clone());
                    if let Err(e) = download(&agent, &job) {
                        eprintln!("downloads: {}: {e}", job.key);
                    }
                    *ACTIVE.lock().unwrap() = None;
                    if let Some(p) = PENDING.lock().unwrap().as_mut() {
                        p.remove(&job.key);
                    }
                }
            })
            .expect("downloads thread");
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(Job { key, url, forced });
}

fn text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent.get(url).call().map_err(|e| e.to_string())?.body_mut().read_to_string().map_err(|e| e.to_string())
}

/// `uri` as seen from the playlist at `base`.
fn resolve(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    let base = base.split('?').next().unwrap_or(base);
    if let Some(rest) = uri.strip_prefix('/') {
        let host_end = base.find("://").map(|i| i + 3).and_then(|i| base[i..].find('/').map(|j| i + j)).unwrap_or(base.len());
        return format!("{}/{rest}", &base[..host_end]);
    }
    match base.rfind('/') {
        Some(i) => format!("{}/{uri}", &base[..i]),
        None => uri.to_string(),
    }
}

/// The playlist's entries (segments, or a master's variants).
fn entries(playlist: &str) -> Vec<&str> {
    playlist.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
}

/// The segments of the stream at `url` (a master's first variant).
fn segments(agent: &ureq::Agent, url: &str) -> Result<Vec<String>, String> {
    let mut url = url.to_string();
    for _ in 0..3 {
        let body = text(agent, &url)?;
        let list = entries(&body);
        if body.contains("#EXT-X-STREAM-INF") {
            url = resolve(&url, list.first().ok_or("an empty master")?);
            continue;
        }
        return Ok(list.into_iter().map(|s| resolve(&url, s)).collect());
    }
    Err("too many masters".into())
}

fn download(agent: &ureq::Agent, job: &Job) -> Result<(), String> {
    if !job.forced && !crate::settings::get().preload {
        return Ok(());
    }
    let _ = std::fs::create_dir_all(dir());
    let (part, done_file, whole) = (file(&job.key, "part"), file(&job.key, "done"), file(&job.key, "ts"));
    let segs = segments(agent, &job.url)?;
    // Segments saved before, and their bytes (a half-written one after
    // them is cut off).
    let (mut done, mut bytes_done) = std::fs::read_to_string(&done_file)
        .ok()
        .and_then(|s| {
            let mut it = s.split_whitespace().map(|x| x.parse::<u64>().ok());
            Some((it.next()?? as usize, it.next()??))
        })
        .unwrap_or((0, 0));
    // Write access (not append-only: Windows then refuses the cut).
    let mut out = std::fs::File::options().create(true).write(true).truncate(false).open(&part).map_err(|e| e.to_string())?;
    out.set_len(bytes_done).map_err(|e| e.to_string())?;
    std::io::Seek::seek(&mut out, std::io::SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let mut checked = None;
    while done < segs.len() {
        if !job.forced && !crate::settings::get().preload {
            return Ok(());
        }
        PROGRESS.lock().unwrap().get_or_insert_with(Default::default).insert(job.key.clone(), (done, segs.len()));
        // The folder's size: looked at every half a minute, not a segment.
        if checked.is_none_or(|t: std::time::Instant| t.elapsed() > Duration::from_secs(30)) {
            if !room() {
                return Err("no room left (the settings' size)".into());
            }
            checked = Some(std::time::Instant::now());
        }
        let mut tries = 0;
        let bytes = loop {
            match agent.get(&segs[done]).call().and_then(|mut r| r.body_mut().with_config().limit(256 << 20).read_to_vec()) {
                Ok(b) => break b,
                Err(e) if tries < 3 => {
                    tries += 1;
                    eprintln!("downloads: retry {}: {e}", segs[done]);
                    std::thread::sleep(Duration::from_secs(2 * tries));
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        out.write_all(&bytes).map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
        done += 1;
        bytes_done += bytes.len() as u64;
        let _ = std::fs::write(&done_file, format!("{done} {bytes_done}"));
    }
    drop(out);
    if let Some(p) = PROGRESS.lock().unwrap().as_mut() {
        p.remove(&job.key);
    }
    std::fs::rename(&part, &whole).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&done_file);
    Ok(())
}

/// Under the settings' size, evicting the least recently used others first;
/// false if the one downloading alone is past it.
fn room() -> bool {
    let limit = (crate::settings::get().preload_gb.max(0.5) as f64 * 1024. * 1024. * 1024.) as u64;
    let active = ACTIVE.lock().unwrap().clone().unwrap_or_default();
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem == active || path.extension().is_some_and(|e| e == "done") {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            // A part goes with its count.
            let _ = std::fs::remove_file(path.with_extension("done"));
        }
    }
    total <= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_uris() {
        let base = "https://a.net/hls/x/master-v1a1.m3u8?loc=1";
        assert_eq!(resolve(base, "index-v1-a1.m3u8"), "https://a.net/hls/x/index-v1-a1.m3u8");
        assert_eq!(resolve(base, "/y/seg.ts"), "https://a.net/y/seg.ts");
        assert_eq!(resolve(base, "https://b.net/s.ts"), "https://b.net/s.ts");
    }

    #[test]
    fn playlist_entries() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a/index.m3u8\n\n#EXT-X-I-FRAME-STREAM-INF:URI=\"x\"\n";
        assert_eq!(entries(m), ["https://a/index.m3u8"]);
    }
}
