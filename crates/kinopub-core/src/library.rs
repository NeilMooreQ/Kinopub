//! The catalog on this computer (SQLite, %LOCALAPPDATA%\Kinopub\library.db):
//! every title's card from kino.pub's lists, searched locally (FTS5) and
//! opened at once; and what is the viewer's own — where they stopped, what
//! they watched, their bookmark folders — written here first and sent to
//! kino.pub by an outbox. Videos, trailers and pictures are not kept here.
use crate::{Item, Result, Error};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub struct Library {
    db: Mutex<Connection>,
}

/// The catalog's kinds kept in sync.
pub const KINDS: &[&str] = &["movie", "serial", "tvshow", "docuserial", "documovie", "concert", "3d", "4k"];

/// Where a kind's sync is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncState {
    /// The newest `updated_at` seen (unix s): the next sync stops there.
    pub newest: i64,
    /// The first pass is through.
    pub done: bool,
    /// The first pass's next page (to go on after a restart).
    pub page: u32,
    pub pages: u32,
}

/// Where the viewer is in a video (series: a season and an episode).
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub item: i64,
    pub season: i32,
    pub video: i32,
    pub time: i64,
    pub duration: i64,
    pub watched: bool,
    /// Unix s.
    pub changed: i64,
}

/// An action for kino.pub, kept until it goes through.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub seq: i64,
    pub path: String,
    pub query: Vec<(String, String)>,
}

fn db_err(e: rusqlite::Error) -> Error {
    Error::Store(format!("library: {e}"))
}

/// The fields a card and a title page's head use; the rest of a list
/// entry (comments, tracklist…) is dropped.
const KEEP: &[&str] = &[
    "id", "title", "type", "subtype", "year", "plot", "cast", "director", "genres", "countries", "posters",
    "imdb_rating", "kinopoisk_rating", "rating", "rating_votes", "views", "quality", "duration", "finished",
    "voice", "ac3", "langs", "updated_at", "created_at", "trailer", "imdb", "kinopoisk",
];

pub fn trim(v: &serde_json::Value) -> serde_json::Value {
    match v.as_object() {
        Some(o) => serde_json::Value::Object(o.iter().filter(|(k, _)| KEEP.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()),
        None => v.clone(),
    }
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = Connection::open(path).map_err(db_err)?;
        Self::init(db)
    }

    /// A library in memory (tests).
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS items(
                 id INTEGER PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, year INTEGER,
                 updated INTEGER NOT NULL, rating REAL, views INTEGER, json TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS items_kind_updated ON items(kind, updated DESC);
             CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
                 title, people, content = '', contentless_delete = 1, tokenize = 'unicode61 remove_diacritics 2');
             CREATE TABLE IF NOT EXISTS details(id INTEGER PRIMARY KEY, json TEXT NOT NULL, fetched INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS sync(kind TEXT PRIMARY KEY, newest INTEGER NOT NULL, done INTEGER NOT NULL,
                 page INTEGER NOT NULL, pages INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS progress(item INTEGER NOT NULL, season INTEGER NOT NULL, video INTEGER NOT NULL,
                 time INTEGER NOT NULL, duration INTEGER NOT NULL, watched INTEGER NOT NULL, changed INTEGER NOT NULL,
                 PRIMARY KEY(item, season, video));
             CREATE INDEX IF NOT EXISTS progress_changed ON progress(changed DESC);
             CREATE TABLE IF NOT EXISTS folders(id INTEGER PRIMARY KEY, title TEXT NOT NULL, pos INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS folder_items(folder INTEGER NOT NULL, item INTEGER NOT NULL, pos INTEGER NOT NULL,
                 PRIMARY KEY(folder, item));
             CREATE TABLE IF NOT EXISTS posters(imdb INTEGER PRIMARY KEY, url TEXT NOT NULL, fetched INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS outbox(seq INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL, query TEXT NOT NULL);",
        )
        .map_err(db_err)?;
        Ok(Self { db: Mutex::new(db) })
    }

    // ---- the catalog ----

    /// List entries (as kino.pub sends them) into the catalog.
    pub fn put_items(&self, items: &[serde_json::Value]) -> Result<usize> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction().map_err(db_err)?;
        let mut n = 0;
        for v in items {
            let Some(id) = v["id"].as_i64() else { continue };
            let t = trim(v);
            let title = v["title"].as_str().unwrap_or("");
            let people = format!("{} {}", v["cast"].as_str().unwrap_or(""), v["director"].as_str().unwrap_or(""));
            let num = |k: &str| v[k].as_f64().or_else(|| v[k].as_str().and_then(|s| s.parse().ok()));
            let rating = num("imdb_rating").or(num("kinopoisk_rating"));
            tx.execute(
                "INSERT INTO items(id, kind, title, year, updated, rating, views, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET kind = ?2, title = ?3, year = ?4, updated = ?5, rating = ?6, views = ?7, json = ?8",
                params![
                    id,
                    v["type"].as_str().unwrap_or(""),
                    title,
                    num("year").map(|y| y as i64),
                    num("updated_at").unwrap_or(0.) as i64,
                    rating,
                    num("views").map(|y| y as i64),
                    t.to_string()
                ],
            )
            .map_err(db_err)?;
            tx.execute("DELETE FROM items_fts WHERE rowid = ?1", params![id]).map_err(db_err)?;
            tx.execute("INSERT INTO items_fts(rowid, title, people) VALUES (?1, ?2, ?3)", params![id, title, people])
                .map_err(db_err)?;
            n += 1;
        }
        tx.commit().map_err(db_err)?;
        Ok(n)
    }

    /// A title's card from the catalog.
    pub fn item(&self, id: i64) -> Option<Item> {
        let db = self.db.lock().unwrap();
        let json: String = db.query_row("SELECT json FROM items WHERE id = ?1", params![id], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&json).ok()
    }

    /// Titles by words of their name (or their people's), each word as a
    /// prefix: «дом дра» finds «Дом дракона». Popular first.
    pub fn search(&self, text: &str, limit: usize) -> Vec<Item> {
        let query = fts_query(text);
        if query.is_empty() {
            return vec![];
        }
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(
            "SELECT items.id, items.json FROM items_fts JOIN items ON items.id = items_fts.rowid
             WHERE items_fts MATCH ?1 ORDER BY items.views DESC LIMIT ?2",
        ) else {
            return vec![];
        };
        // Name matches first, then the people's.
        let mut seen = std::collections::HashSet::new();
        let mut out = vec![];
        for q in [format!("title : ({query})"), query] {
            let Ok(rows) = st.query_map(params![q, limit as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else {
                continue;
            };
            for (id, json) in rows.flatten() {
                if out.len() < limit && seen.insert(id)
                    && let Ok(item) = serde_json::from_str(&json)
                {
                    out.push(item);
                }
            }
        }
        out
    }

    /// The newest of a kind (by kino.pub's update time).
    pub fn latest(&self, kind: &str, limit: usize) -> Vec<Item> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT json FROM items WHERE kind = ?1 ORDER BY updated DESC LIMIT ?2") else { return vec![] };
        st.query_map(params![kind, limit as i64], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
            .unwrap_or_default()
    }

    pub fn count(&self) -> i64 {
        self.db.lock().unwrap().query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap_or(0)
    }

    /// A title's full answer (seasons, episodes) as last fetched.
    pub fn detail(&self, id: i64) -> Option<Item> {
        let db = self.db.lock().unwrap();
        let json: String = db.query_row("SELECT json FROM details WHERE id = ?1", params![id], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&json).ok()
    }

    pub fn put_detail(&self, id: i64, json: &serde_json::Value) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO details(id, json, fetched) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET json = ?2, fetched = ?3",
            params![id, json.to_string(), now()],
        );
    }

    // ---- posters ----

    /// IMDb's posters known for these titles (by IMDb number); an empty url
    /// means IMDb has none.
    pub fn posters(&self, imdb: &[i64]) -> std::collections::HashMap<i64, String> {
        let db = self.db.lock().unwrap();
        let mut out = std::collections::HashMap::new();
        let Ok(mut q) = db.prepare_cached("SELECT url FROM posters WHERE imdb = ?1") else { return out };
        for &id in imdb {
            if let Ok(Some(url)) = q.query_row(params![id], |r| r.get::<_, String>(0)).optional() {
                out.insert(id, url);
            }
        }
        out
    }

    pub fn put_posters(&self, posters: &[(i64, String)]) {
        let mut db = self.db.lock().unwrap();
        let Ok(tx) = db.transaction() else { return };
        for (id, url) in posters {
            let _ = tx.execute(
                "INSERT INTO posters(imdb, url, fetched) VALUES (?1, ?2, ?3) ON CONFLICT(imdb) DO UPDATE SET url = ?2, fetched = ?3",
                params![id, url, now()],
            );
        }
        let _ = tx.commit();
    }

    // ---- sync ----

    pub fn sync_state(&self, kind: &str) -> SyncState {
        let db = self.db.lock().unwrap();
        db.query_row("SELECT newest, done, page, pages FROM sync WHERE kind = ?1", params![kind], |r| {
            Ok(SyncState { newest: r.get(0)?, done: r.get::<_, i64>(1)? != 0, page: r.get(2)?, pages: r.get(3)? })
        })
        .optional()
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    pub fn set_sync_state(&self, kind: &str, s: &SyncState) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO sync(kind, newest, done, page, pages) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(kind) DO UPDATE SET newest = ?2, done = ?3, page = ?4, pages = ?5",
            params![kind, s.newest, s.done as i64, s.page, s.pages],
        );
    }

    // ---- the viewer's own ----

    pub fn put_progress(&self, p: &Progress) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO progress(item, season, video, time, duration, watched, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(item, season, video) DO UPDATE SET time = ?4, duration = ?5, watched = ?6, changed = ?7",
            params![p.item, p.season, p.video, p.time, p.duration, p.watched as i64, p.changed],
        );
    }

    /// Where the viewer is in each video of a title.
    pub fn progress(&self, item: i64) -> Vec<Progress> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT season, video, time, duration, watched, changed FROM progress WHERE item = ?1") else {
            return vec![];
        };
        st.query_map(params![item], |r| {
            Ok(Progress {
                item,
                season: r.get(0)?,
                video: r.get(1)?,
                time: r.get(2)?,
                duration: r.get(3)?,
                watched: r.get::<_, i64>(4)? != 0,
                changed: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Titles watched on this computer, newest first (each once, its last
    /// video); marks copied from kino.pub (changed 0) are not among them.
    pub fn recent(&self, limit: usize) -> Vec<(i64, Progress)> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(
            "SELECT item, season, video, time, duration, watched, max(changed) FROM progress
             WHERE changed > 0 GROUP BY item ORDER BY max(changed) DESC LIMIT ?1",
        ) else {
            return vec![];
        };
        st.query_map(params![limit as i64], |r| {
            let item: i64 = r.get(0)?;
            Ok((
                item,
                Progress {
                    item,
                    season: r.get(1)?,
                    video: r.get(2)?,
                    time: r.get(3)?,
                    duration: r.get(4)?,
                    watched: r.get::<_, i64>(5)? != 0,
                    changed: r.get(6)?,
                },
            ))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// The bookmark folders as kino.pub has them (replacing what was kept).
    pub fn put_folders(&self, folders: &[(i64, String)]) {
        let mut db = self.db.lock().unwrap();
        let Ok(tx) = db.transaction() else { return };
        let _ = tx.execute("DELETE FROM folders", []);
        for (pos, (id, title)) in folders.iter().enumerate() {
            let _ = tx.execute("INSERT INTO folders(id, title, pos) VALUES (?1, ?2, ?3)", params![id, title, pos as i64]);
        }
        let ids: Vec<String> = folders.iter().map(|f| f.0.to_string()).collect();
        let _ = tx.execute(&format!("DELETE FROM folder_items WHERE folder NOT IN ({})", if ids.is_empty() { "0".into() } else { ids.join(",") }), []);
        let _ = tx.commit();
    }

    pub fn folders(&self) -> Vec<(i64, String)> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT id, title FROM folders ORDER BY pos") else { return vec![] };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// A folder's titles (replacing what was kept).
    pub fn put_folder_items(&self, folder: i64, items: &[i64]) {
        let mut db = self.db.lock().unwrap();
        let Ok(tx) = db.transaction() else { return };
        let _ = tx.execute("DELETE FROM folder_items WHERE folder = ?1", params![folder]);
        for (pos, id) in items.iter().enumerate() {
            let _ = tx.execute("INSERT OR IGNORE INTO folder_items(folder, item, pos) VALUES (?1, ?2, ?3)", params![folder, id, pos as i64]);
        }
        let _ = tx.commit();
    }

    pub fn folder_items(&self, folder: i64) -> Vec<Item> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(
            "SELECT items.json FROM folder_items JOIN items ON items.id = folder_items.item WHERE folder = ?1 ORDER BY pos",
        ) else {
            return vec![];
        };
        st.query_map(params![folder], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
            .unwrap_or_default()
    }

    /// The folders a title is in.
    pub fn folders_of(&self, item: i64) -> Vec<i64> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT folder FROM folder_items WHERE item = ?1") else { return vec![] };
        st.query_map(params![item], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn set_in_folder(&self, folder: i64, item: i64, inside: bool) {
        let db = self.db.lock().unwrap();
        let _ = if inside {
            db.execute(
                "INSERT OR IGNORE INTO folder_items(folder, item, pos) VALUES (?1, ?2, (SELECT coalesce(min(pos), 0) - 1 FROM folder_items WHERE folder = ?1))",
                params![folder, item],
            )
        } else {
            db.execute("DELETE FROM folder_items WHERE folder = ?1 AND item = ?2", params![folder, item])
        };
    }

    // ---- the outbox ----

    pub fn queue(&self, path: &str, query: &[(&str, String)]) {
        let q = serde_json::to_string(&query.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>()).unwrap_or_default();
        let db = self.db.lock().unwrap();
        // The newest mark of a video replaces the older one waiting.
        if path == "watching/marktime" {
            let _ = db.execute("DELETE FROM outbox WHERE path = ?1 AND query LIKE ?2", params![path, like_prefix(query)]);
        }
        let _ = db.execute("INSERT INTO outbox(path, query) VALUES (?1, ?2)", params![path, q]);
    }

    pub fn pending(&self, limit: usize) -> Vec<Outgoing> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare("SELECT seq, path, query FROM outbox ORDER BY seq LIMIT ?1") else { return vec![] };
        st.query_map(params![limit as i64], |r| {
            let q: String = r.get(2)?;
            Ok(Outgoing { seq: r.get(0)?, path: r.get(1)?, query: serde_json::from_str(&q).unwrap_or_default() })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn sent(&self, seq: i64) {
        let _ = self.db.lock().unwrap().execute("DELETE FROM outbox WHERE seq = ?1", params![seq]);
    }
}

/// The JSON start of a mark's query with its id, video and season (time
/// left out), for LIKE: the same video's older marks.
fn like_prefix(query: &[(&str, String)]) -> String {
    let key: Vec<(String, String)> = query.iter().filter(|(k, _)| *k != "time").map(|(k, v)| (k.to_string(), v.clone())).collect();
    let s = serde_json::to_string(&key).unwrap_or_default();
    format!("{}%", &s[..s.len().saturating_sub(1)])
}

/// Words as FTS5 prefixes, quoted (no operators from the text).
fn fts_query(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{}\"*", w.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, title: &str, kind: &str, updated: i64) -> serde_json::Value {
        serde_json::json!({"id": id, "title": title, "type": kind, "year": 2022, "updated_at": updated,
            "cast": "Мэтт Смит", "director": "", "comments": 5, "views": id, "posters": {"big": "b"}})
    }

    #[test]
    fn searches_by_word_starts_in_any_case() {
        let lib = Library::in_memory().unwrap();
        lib.put_items(&[entry(1, "Дом дракона / House of the Dragon", "serial", 10), entry(2, "Драконы", "movie", 20), entry(3, "Дом", "movie", 30)])
            .unwrap();
        let ids = |q: &str| lib.search(q, 10).iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids("дом дра"), vec![1]);
        assert_eq!(ids("ДРАКОН").len(), 2);
        assert_eq!(ids("house"), vec![1]);
        assert_eq!(ids("смит").len(), 3, "people are searched too");
        assert!(ids("\"; DROP").is_empty());
        // Updating a title keeps one entry.
        lib.put_items(&[entry(3, "Дом 2", "movie", 31)]).unwrap();
        assert_eq!(lib.count(), 3);
        assert_eq!(lib.item(3).unwrap().title, "Дом 2");
        assert_eq!(lib.latest("movie", 1)[0].id, 3);
    }

    #[test]
    fn list_entries_lose_what_cards_dont_use() {
        let t = trim(&entry(1, "x", "movie", 1));
        assert!(t.get("comments").is_none() && t.get("posters").is_some());
    }

    #[test]
    fn progress_and_folders_are_kept() {
        let lib = Library::in_memory().unwrap();
        lib.put_items(&[entry(1, "A", "movie", 1), entry(2, "B", "serial", 2)]).unwrap();
        lib.put_progress(&Progress { item: 2, season: 1, video: 3, time: 100, duration: 3000, watched: false, changed: 5 });
        lib.put_progress(&Progress { item: 2, season: 1, video: 3, time: 200, duration: 3000, watched: false, changed: 6 });
        lib.put_progress(&Progress { item: 1, season: 0, video: 1, time: 50, duration: 6000, watched: false, changed: 4 });
        assert_eq!(lib.progress(2).len(), 1);
        assert_eq!(lib.progress(2)[0].time, 200);
        assert_eq!(lib.recent(10).iter().map(|r| r.0).collect::<Vec<_>>(), vec![2, 1]);
        lib.put_folders(&[(7, "Позже".into())]);
        lib.put_folder_items(7, &[1]);
        lib.set_in_folder(7, 2, true);
        assert_eq!(lib.folder_items(7).iter().map(|i| i.id).collect::<Vec<_>>(), vec![2, 1], "added first");
        assert_eq!(lib.folders_of(2), vec![7]);
        lib.set_in_folder(7, 2, false);
        assert_eq!(lib.folder_items(7).len(), 1);
    }

    #[test]
    fn the_outbox_keeps_one_mark_per_video() {
        let lib = Library::in_memory().unwrap();
        let mark = |t: i64| vec![("id", "2".to_string()), ("video", "3".into()), ("season", "1".into()), ("time", t.to_string())];
        lib.queue("watching/marktime", &mark(100));
        lib.queue("watching/marktime", &mark(130));
        lib.queue("watching/toggle", &[("id", "2".to_string()), ("video", "3".into())]);
        let p = lib.pending(10);
        assert_eq!(p.len(), 2);
        assert!(p[0].query.contains(&("time".into(), "130".into())));
        lib.sent(p[0].seq);
        assert_eq!(lib.pending(10).len(), 1);
    }

    #[test]
    fn sync_state_round_trips() {
        let lib = Library::in_memory().unwrap();
        assert_eq!(lib.sync_state("movie"), SyncState::default());
        let s = SyncState { newest: 5, done: true, page: 3, pages: 9 };
        lib.set_sync_state("movie", &s);
        assert_eq!(lib.sync_state("movie"), s);
    }
}
