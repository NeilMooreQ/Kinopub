//! The API's answers kept on disk, to show a page at once (then refresh it
//! from the network). One file per request: the path and its query, sorted.
//! Stream links in a kept title expire (signed for about a day): play from a
//! fresh answer.
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let _ = std::fs::create_dir_all(&dir);
        Self { dir }
    }

    fn file(&self, path: &str, query: &[(&str, String)]) -> PathBuf {
        self.dir.join(format!("{:016x}.json", fnv(&key(path, query))))
    }

    /// The kept answer, if any (and not older than a month).
    pub fn get(&self, path: &str, query: &[(&str, String)]) -> Option<String> {
        let f = self.file(path, query);
        let age = std::fs::metadata(&f).ok()?.modified().ok()?.elapsed().unwrap_or_default();
        if age > Duration::from_secs(30 * 24 * 3600) {
            return None;
        }
        std::fs::read_to_string(f).ok()
    }

    pub fn put(&self, path: &str, query: &[(&str, String)], body: &str) {
        let f = self.file(path, query);
        write_whole(&f, body.as_bytes());
    }

    /// Everything kept (on logging out: another account's lists).
    pub fn clear(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Whether an answer is worth keeping: lists and titles, not actions.
pub fn keepable(path: &str) -> bool {
    // Catalog pages go to the library, searches change with every key.
    !(path == "items"
        || path == "items/search"
        || path.starts_with("watching/marktime")
        || path.starts_with("watching/toggle")
        || path.starts_with("device/")
        || path.starts_with("bookmarks/add")
        || path.starts_with("bookmarks/remove"))
}

/// «items/fresh?page=1&type=movie», the query sorted.
fn key(path: &str, query: &[(&str, String)]) -> String {
    let mut q: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
    q.sort();
    format!("{path}?{}", q.join("&"))
}

/// Written whole, then renamed: a half file never looks kept.
pub fn write_whole(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension(format!("{}.part", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos())));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_by_request_whatever_the_query_order() {
        let dir = std::env::temp_dir().join(format!("kinopub-cache-test-{}", std::process::id()));
        let c = Cache::new(&dir);
        c.put("items/fresh", &[("type", "movie".into()), ("page", "1".into())], "{\"a\":1}");
        assert_eq!(c.get("items/fresh", &[("page", "1".into()), ("type", "movie".into())]).as_deref(), Some("{\"a\":1}"));
        assert!(c.get("items/fresh", &[("page", "2".into())]).is_none());
        c.clear();
        assert!(c.get("items/fresh", &[("type", "movie".into()), ("page", "1".into())]).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn actions_are_not_kept() {
        assert!(keepable("items/fresh"));
        assert!(keepable("items/123"));
        assert!(!keepable("watching/marktime"));
        assert!(!keepable("device/notify"));
    }
}
