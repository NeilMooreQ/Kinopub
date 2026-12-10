//! The catalog on this computer (SQLite, %LOCALAPPDATA%\Kinopub\library.db):
//! every title's card from kino.pub's lists, searched locally (FTS5) and
//! opened at once; and what is the viewer's own — where they stopped, what
//! they watched, their bookmark folders — written here first and sent to
//! kino.pub by an outbox. Videos, trailers and pictures are not kept here.
use crate::{Item, Result, Error};
use rusqlite::{Connection, OptionalExtension, params};
use std::{path::Path, sync::Mutex};

pub struct Library {
    /// Writes, and reads of a library in memory.
    db: Mutex<Connection>,
    /// Reads, on a connection of their own: with the journal (WAL) a
    /// reader does not wait for a catalog batch being written.
    read: Option<Mutex<Connection>>,
}

/// Each connection's own: prepared statements kept, 16 MB of pages, the
/// file mapped (reads without a copy), sorts in memory, a wait instead of
/// «busy» while the other connection commits.
fn tune(db: &Connection) {
    db.set_prepared_statement_cache_capacity(96);
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
    let _ = db.execute_batch("PRAGMA cache_size = -16000; PRAGMA mmap_size = 268435456; PRAGMA temp_store = MEMORY;");
}

/// The connection, held; with `KINOPUB_TRACE`, the wait and the hold are
/// timed by the caller's line.
struct Held<'a> {
    guard: std::sync::MutexGuard<'a, Connection>,
    at: Option<(std::time::Instant, &'static std::panic::Location<'static>)>,
}

impl std::ops::Deref for Held<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.guard
    }
}

impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.guard
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some((t, loc)) = self.at {
            crate::trace::held(&format!("library.rs:{}", loc.line()), t.elapsed());
        }
    }
}

impl Library {
    /// The writing connection.
    #[track_caller]
    fn lock(&self) -> Held<'_> {
        Self::hold(&self.db)
    }

    /// The reading connection (what was committed; the writing one for a
    /// library in memory).
    #[track_caller]
    fn reader(&self) -> Held<'_> {
        Self::hold(self.read.as_ref().unwrap_or(&self.db))
    }

    #[track_caller]
    fn hold(db: &Mutex<Connection>) -> Held<'_> {
        if !crate::trace::on() {
            return Held { guard: db.lock().unwrap(), at: None };
        }
        let loc = std::panic::Location::caller();
        let t = std::time::Instant::now();
        let guard = db.lock().unwrap();
        crate::trace::waited(&format!("library.rs:{}", loc.line()), t.elapsed());
        Held { guard, at: Some((std::time::Instant::now(), loc)) }
    }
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

/// A list of the viewer's own making («Нолан», «С друзьями: документалки»).
/// What is in it is in `lists` under [`UserList::key`]; a removed list is
/// kept as removed (`present` false), so other computers learn of it.
#[derive(Clone, Debug, PartialEq)]
pub struct UserList {
    /// Made from the time and chance: no two computers make the same.
    pub id: i64,
    pub title: String,
    /// The order among the lists (the least first).
    pub pos: i64,
    /// The watched shown too (dimmed, at the end).
    pub show_watched: bool,
    pub present: bool,
    /// Unix s; of two versions the later wins.
    pub changed: i64,
}

impl UserList {
    /// The key of what is in list `id` (in `lists`).
    pub fn key(id: i64) -> String {
        format!("u/{id}")
    }

    /// The list a `lists` key means, if it is an own list's.
    pub fn id_of(key: &str) -> Option<i64> {
        key.strip_prefix("u/").and_then(|d| d.parse().ok()).filter(|id| *id > 0)
    }
}

/// A new own list's id: the time in ms and twelve bits of chance (unique
/// between computers, and below 2^53).
fn new_list_id() -> i64 {
    use std::hash::BuildHasher;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let chance = std::collections::hash_map::RandomState::new().hash_one(std::time::Instant::now()) as i64 & 0xFFF;
    (ms << 12) | chance
}

fn db_err(e: rusqlite::Error) -> Error {
    Error::Library(e.to_string())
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
    /// The library at `path`; a damaged one is set aside (renamed
    /// `*.broken-<time>`) and what can be read of it moves into a new one:
    /// the viewer's own (progress, folders, the outbox, title pages, posters)
    /// — the catalog comes again from kino.pub.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_checked(path, true)
    }

    /// As `open`, the whole-file check only when `check` (it reads every
    /// page: seconds for a large catalog on a cold disk — the app asks for
    /// it after a run that did not end cleanly).
    pub fn open_checked(path: &Path, check: bool) -> Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = Connection::open(path).map_err(db_err)?;
        if check && !Self::sound(&db) {
            drop(db);
            return Self::rebuild(path);
        }
        Self::init(db).map(|l| l.with_reader(path))
    }

    fn with_reader(mut self, path: &Path) -> Self {
        self.read = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .ok()
            .map(|db| {
                tune(&db);
                Mutex::new(db)
            });
        self
    }

    /// A look at every page on a connection of its own (readers do not
    /// wait for the app's, nor it for them): false when the file is damaged.
    pub fn check_file(path: &Path) -> bool {
        let Ok(db) = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return true };
        Self::sound(&db)
    }

    /// The file reads through (a quick look at every page; ~1 s for the
    /// whole catalog).
    fn sound(db: &Connection) -> bool {
        db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)).map_or(true, |s| s == "ok")
    }

    fn rebuild(path: &Path) -> Result<Self> {
        let stamp = now();
        let aside = |ext: &str| {
            let from = path.with_extension(ext);
            let to = path.with_extension(format!("broken-{stamp}.{ext}"));
            if from.exists() {
                let _ = std::fs::rename(&from, &to);
            }
            to
        };
        let old = aside("db");
        aside("db-wal");
        aside("db-shm");
        eprintln!("library: damaged, set aside as {}; rebuilding", old.display());
        let fresh = Self::init(Connection::open(path).map_err(db_err)?)?.with_reader(path);
        {
            let db = fresh.db.lock().unwrap();
            if db.execute("ATTACH DATABASE ?1 AS old", params![old.to_string_lossy()]).is_ok() {
                for t in ["progress", "folders", "folder_items", "outbox", "details", "posters", "lists", "user_lists", "meta"] {
                    if let Err(e) = db.execute(&format!("INSERT OR IGNORE INTO main.{t} SELECT * FROM old.{t}"), []) {
                        eprintln!("library: {t} not saved: {e}");
                    }
                }
                let _ = db.execute("DETACH DATABASE old", []);
                // The catalog itself is not carried over: fetched again.
                let _ = db.execute("DELETE FROM meta WHERE key IN ('catalog_seq', 'pages_fetched', 'pages_id')", []);
            }
        }
        Ok(fresh)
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
             CREATE TABLE IF NOT EXISTS item_tags(kind INTEGER NOT NULL, tag TEXT NOT NULL, item INTEGER NOT NULL,
                 PRIMARY KEY(kind, tag, item)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS prefs(item INTEGER PRIMARY KEY, voice TEXT NOT NULL, quality TEXT NOT NULL, sub TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS posters(imdb INTEGER PRIMARY KEY, url TEXT NOT NULL, fetched INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS outbox(seq INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL, query TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS lists(list TEXT NOT NULL, item INTEGER NOT NULL, present INTEGER NOT NULL, changed INTEGER NOT NULL, PRIMARY KEY(list, item));
             CREATE TABLE IF NOT EXISTS user_lists(id INTEGER PRIMARY KEY, title TEXT NOT NULL, pos INTEGER NOT NULL,
                 show_watched INTEGER NOT NULL, present INTEGER NOT NULL, changed INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS items_updated_id ON items(updated, id);
             CREATE INDEX IF NOT EXISTS details_fetched_id ON details(fetched, id);
             CREATE INDEX IF NOT EXISTS item_tags_item ON item_tags(item);
             CREATE INDEX IF NOT EXISTS folder_items_item ON folder_items(item);
             CREATE INDEX IF NOT EXISTS items_views ON items(views DESC);
             CREATE INDEX IF NOT EXISTS items_rating ON items(rating DESC, views DESC);
             CREATE INDEX IF NOT EXISTS items_year ON items(year DESC, views DESC);",
        )
        .map_err(db_err)?;
        tune(&db);
        Ok(Self { db: Mutex::new(db), read: None })
    }

    // ---- the catalog ----

    /// List entries (as kino.pub sends them) into the catalog.
    /// In transactions of 64: the lock is let go between them, so a
    /// write of the viewer's own (where they stopped) does not wait for a
    /// whole batch. Returns how many were new or changed (a card kept as it
    /// is costs one read).
    pub fn put_items(&self, items: &[serde_json::Value]) -> Result<usize> {
        let mut n = 0;
        for chunk in items.chunks(64) {
            n += self.put_chunk(chunk)?;
            // A moment for a waiting writer (the lock is not fair: taken
            // again at once, it would keep the other waiting all along).
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Ok(n)
    }

    fn put_chunk(&self, items: &[serde_json::Value]) -> Result<usize> {
        let mut db = self.lock();
        let tx = db.transaction().map_err(db_err)?;
        let mut n = 0;
        {
            let mut kept = tx.prepare_cached("SELECT json FROM items WHERE id = ?1").map_err(db_err)?;
            let mut put = tx
                .prepare_cached(
                    "INSERT INTO items(id, kind, title, year, updated, rating, views, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(id) DO UPDATE SET kind = ?2, title = ?3, year = ?4, updated = ?5, rating = ?6, views = ?7, json = ?8",
                )
                .map_err(db_err)?;
            let mut untag = tx.prepare_cached("DELETE FROM item_tags WHERE item = ?1 AND kind IN (0, 1)").map_err(db_err)?;
            let mut tag = tx.prepare_cached("INSERT OR IGNORE INTO item_tags(kind, tag, item) VALUES (?1, ?2, ?3)").map_err(db_err)?;
            let mut unword = tx.prepare_cached("DELETE FROM items_fts WHERE rowid = ?1").map_err(db_err)?;
            let mut word = tx.prepare_cached("INSERT INTO items_fts(rowid, title, people) VALUES (?1, ?2, ?3)").map_err(db_err)?;
            for v in items {
                let Some(id) = v["id"].as_i64() else { continue };
                let json = trim(v).to_string();
                // As kept (every column, the tags and the words come from
                // these fields): nothing to write, and no change to number.
                if kept.query_row(params![id], |r| r.get::<_, String>(0)).optional().map_err(db_err)?.is_some_and(|k| k == json) {
                    continue;
                }
                let title = v["title"].as_str().unwrap_or("");
                let people = format!("{} {}", v["cast"].as_str().unwrap_or(""), v["director"].as_str().unwrap_or(""));
                let num = |k: &str| v[k].as_f64().or_else(|| v[k].as_str().and_then(|s| s.parse().ok()));
                let rating = num("imdb_rating").or(num("kinopoisk_rating"));
                put.execute(params![
                    id,
                    v["type"].as_str().unwrap_or(""),
                    title,
                    num("year").map(|y| y as i64),
                    num("updated_at").unwrap_or(0.) as i64,
                    rating,
                    num("views").map(|y| y as i64),
                    json
                ])
                .map_err(db_err)?;
                // Genres (0) and countries (1), for quick filters.
                untag.execute(params![id]).map_err(db_err)?;
                for (kind, key) in [(0, "genres"), (1, "countries")] {
                    for t in v[key].as_array().into_iter().flatten().filter_map(|g| g["title"].as_str()).filter(|t| !t.is_empty()) {
                        tag.execute(params![kind, t, id]).map_err(db_err)?;
                    }
                }
                unword.execute(params![id]).map_err(db_err)?;
                word.execute(params![id, title, people]).map_err(db_err)?;
                n += 1;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(n)
    }

    /// A title's card from the catalog.
    pub fn item(&self, id: i64) -> Option<Item> {
        let db = self.reader();
        let json: String = db.query_row("SELECT json FROM items WHERE id = ?1", params![id], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&json).ok()
    }

    /// A title's IMDb number from its card (0: none), without reading the
    /// whole card.
    pub fn imdb_of(&self, id: i64) -> i64 {
        self.reader().query_row("SELECT CAST(json_extract(json, '$.imdb') AS INTEGER) FROM items WHERE id = ?1", params![id], |r| r.get::<_, Option<i64>>(0)).ok().flatten().unwrap_or(0)
    }

    /// Titles by words of their name (or their people's), each word as a
    /// prefix: «дом дра» finds «Дом дракона». Popular first.
    pub fn search(&self, text: &str, limit: usize) -> Vec<Item> {
        let query = fts_query(text);
        if query.is_empty() {
            return vec![];
        }
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached(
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

    /// Titles by name (optional) and by what they are: kinds, a genre, a
    /// country, years, the least IMDb rating; in `sort`'s order (by name:
    /// title matches first, then the people's).
    pub fn find(&self, text: &str, f: &Filter, limit: usize) -> Vec<Item> {
        let query = fts_query(text);
        let mut wh: Vec<String> = Vec::new();
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        let arg = |v: rusqlite::types::Value, args: &mut Vec<rusqlite::types::Value>| {
            args.push(v);
            format!("?{}", args.len())
        };
        if !f.kinds.is_empty() {
            let marks: Vec<String> = f.kinds.iter().map(|k| arg(k.clone().into(), &mut args)).collect();
            wh.push(format!("items.kind IN ({})", marks.join(", ")));
        }
        if !f.genre.is_empty() {
            let m = arg(f.genre.clone().into(), &mut args);
            wh.push(format!("items.id IN (SELECT item FROM item_tags WHERE kind = 0 AND tag = {m})"));
        }
        if !f.country.is_empty() {
            let m = arg(f.country.clone().into(), &mut args);
            wh.push(format!("items.id IN (SELECT item FROM item_tags WHERE kind = 1 AND tag = {m})"));
        }
        if f.year_from > 0 {
            let m = arg(i64::from(f.year_from).into(), &mut args);
            wh.push(format!("items.year >= {m}"));
        }
        if f.year_to > 0 {
            let m = arg(i64::from(f.year_to).into(), &mut args);
            wh.push(format!("items.year <= {m}"));
        }
        if f.min_rating > 0. {
            let m = arg(f64::from(f.min_rating).into(), &mut args);
            wh.push(format!("items.rating >= {m}"));
        }
        let order = match f.sort {
            Sort::Rating => "items.rating DESC NULLS LAST, items.views DESC",
            Sort::Year => "items.year DESC NULLS LAST, items.views DESC",
            Sort::Updated => "items.updated DESC",
            Sort::Popular | Sort::Relevance => "items.views DESC NULLS LAST",
        };
        let db = self.reader();
        let mut out = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut run = |sql: String, args: &[rusqlite::types::Value], out: &mut Vec<Item>| {
            let Ok(mut st) = db.prepare_cached(&sql) else { return };
            let Ok(rows) = st.query_map(rusqlite::params_from_iter(args.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) else {
                return;
            };
            for (id, json) in rows.flatten() {
                if out.len() < limit
                    && seen.insert(id)
                    && let Ok(item) = serde_json::from_str(&json)
                {
                    out.push(item);
                }
            }
        };
        let limit_sql = format!(" LIMIT {limit}");
        if query.is_empty() {
            let cond = if wh.is_empty() { String::new() } else { format!(" WHERE {}", wh.join(" AND ")) };
            run(format!("SELECT items.id, items.json FROM items{cond} ORDER BY {order}{limit_sql}"), &args, &mut out);
            return out;
        }
        // By name: the name's matches first (with relevance), then anyone's.
        let phases = if f.sort == Sort::Relevance { vec![format!("title : ({query})"), query] } else { vec![query] };
        for q in phases {
            let mut a = args.clone();
            a.push(q.into());
            let m = format!("?{}", a.len());
            let mut cond = wh.clone();
            cond.push(format!("items_fts MATCH {m}"));
            run(
                format!(
                    "SELECT items.id, items.json FROM items_fts JOIN items ON items.id = items_fts.rowid WHERE {} ORDER BY {order}{limit_sql}",
                    cond.join(" AND ")
                ),
                &a,
                &mut out,
            );
        }
        out
    }

    /// The genres and the countries in the catalog, the most common first.
    pub fn facets(&self) -> (Vec<String>, Vec<String>) {
        let db = self.reader();
        let list = |kind: i64| -> Vec<String> {
            let Ok(mut st) = db.prepare_cached("SELECT tag FROM item_tags WHERE kind = ?1 GROUP BY tag ORDER BY count(*) DESC LIMIT 80") else {
                return vec![];
            };
            st.query_map(params![kind], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
        };
        (list(0), list(1))
    }

    /// Genres and countries of a catalog kept before they had their own
    /// table: filled once (a few seconds; in the background).
    /// In slices of ids, the library let go between them (the UI reads it
    /// meanwhile).
    pub fn fill_tags(&self) {
        let (empty, top): (bool, i64) = {
            let db = self.lock();
            (
                db.query_row("SELECT NOT EXISTS (SELECT 1 FROM item_tags)", [], |r| r.get(0)).unwrap_or(false),
                db.query_row("SELECT COALESCE(MAX(id), 0) FROM items", [], |r| r.get(0)).unwrap_or(0),
            )
        };
        if !empty {
            return;
        }
        const SLICE: i64 = 2000;
        let mut from = 0;
        while from <= top {
            let to = from + SLICE - 1;
            let db = self.lock();
            let _ = db.execute_batch(&format!(
                "BEGIN;
                 INSERT OR IGNORE INTO item_tags(kind, tag, item)
                     SELECT 0, json_extract(value, '$.title'), items.id FROM items, json_each(items.json, '$.genres')
                     WHERE items.id BETWEEN {from} AND {to} AND json_extract(value, '$.title') IS NOT NULL AND json_extract(value, '$.title') != '';
                 INSERT OR IGNORE INTO item_tags(kind, tag, item)
                     SELECT 1, json_extract(value, '$.title'), items.id FROM items, json_each(items.json, '$.countries')
                     WHERE items.id BETWEEN {from} AND {to} AND json_extract(value, '$.title') IS NOT NULL AND json_extract(value, '$.title') != '';
                 COMMIT;"
            ));
            drop(db);
            from += SLICE;
        }
    }

    /// The newest of a kind (by kino.pub's update time).
    pub fn latest(&self, kind: &str, limit: usize) -> Vec<Item> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT json FROM items WHERE kind = ?1 ORDER BY updated DESC LIMIT ?2") else { return vec![] };
        st.query_map(params![kind, limit as i64], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
            .unwrap_or_default()
    }

    pub fn count(&self) -> i64 {
        self.reader().query_row("SELECT count(*) FROM items", [], |r| r.get(0)).unwrap_or(0)
    }

    /// The titles kept of one kind.
    pub fn count_kind(&self, kind: &str) -> i64 {
        self.reader().query_row("SELECT count(*) FROM items WHERE kind = ?1", params![kind], |r| r.get(0)).unwrap_or(0)
    }

    /// A title's full answer (seasons, episodes) as last fetched.
    pub fn detail(&self, id: i64) -> Option<Item> {
        let db = self.reader();
        let json: String = db.query_row("SELECT json FROM details WHERE id = ?1", params![id], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&json).ok()
    }

    /// Numbers every change of a catalog card from now on (the household
    /// server's catalog: its apps pull what changed after a number, in the
    /// order it was stored here — not kino.pub's update time, which a first
    /// pass going from new to old does not follow). Cards already kept get
    /// numbers once. (The trigger deletes, then inserts: inside a trigger
    /// the upsert's own conflict rule would replace an «OR REPLACE».)
    pub fn track_changes(&self) {
        let db = self.lock();
        let _ = db.execute_batch(
            "CREATE TABLE IF NOT EXISTS item_changes(seq INTEGER PRIMARY KEY AUTOINCREMENT, item INTEGER NOT NULL UNIQUE);
             CREATE TRIGGER IF NOT EXISTS items_added AFTER INSERT ON items BEGIN
                 DELETE FROM item_changes WHERE item = new.id;
                 INSERT INTO item_changes(item) VALUES (new.id); END;
             CREATE TRIGGER IF NOT EXISTS items_changed AFTER UPDATE ON items BEGIN
                 DELETE FROM item_changes WHERE item = new.id;
                 INSERT INTO item_changes(item) VALUES (new.id); END;
             INSERT OR IGNORE INTO item_changes(item) SELECT id FROM items ORDER BY updated;",
        );
    }

    /// Catalog cards changed after change number `seq` (see
    /// `track_changes`): (number, the kept JSON), in order.
    pub fn changes_since(&self, seq: i64, limit: usize) -> Vec<(i64, String)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached(
            "SELECT c.seq, i.json FROM item_changes c JOIN items i ON i.id = c.item WHERE c.seq > ?1 ORDER BY c.seq LIMIT ?2",
        ) else {
            return vec![];
        };
        st.query_map(params![seq, limit as i64], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Title pages fetched after the cursor (fetch time, then the id):
    /// (id, fetched, the JSON), in cursor order.
    pub fn details_after(&self, fetched: i64, id: i64, limit: usize) -> Vec<(i64, i64, String)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached(
            "SELECT id, fetched, json FROM details WHERE fetched > ?1 OR (fetched = ?1 AND id > ?2) ORDER BY fetched, id LIMIT ?3",
        ) else {
            return vec![];
        };
        st.query_map(params![fetched, id, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// The catalog's index by IMDb number (for TMDB's similar titles): made
    /// once, a second or two on the whole catalog, so off the UI thread.
    pub fn index_imdb(&self) {
        let db = self.lock();
        let _ = db.execute("CREATE INDEX IF NOT EXISTS items_imdb ON items(json_extract(json, '$.imdb'))", []);
    }

    /// Catalog titles by IMDb number (those kino.pub has), in the order asked
    /// (by the index of `index_imdb` when it is there).
    pub fn items_by_imdb(&self, ids: &[i64]) -> Vec<Item> {
        if ids.is_empty() {
            return vec![];
        }
        let db = self.reader();
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let Ok(mut st) = db.prepare_cached(&format!("SELECT json FROM items WHERE json_extract(json, '$.imdb') IN ({list})")) else { return vec![] };
        let found: Vec<Item> = st
            .query_map([], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect())
            .unwrap_or_default();
        ids.iter().filter_map(|n| found.iter().find(|i| i.imdb == *n).cloned()).collect()
    }

    /// A title page as kept, raw, with when it was fetched (unix s).
    pub fn detail_raw(&self, id: i64) -> Option<(String, i64)> {
        let db = self.reader();
        db.query_row("SELECT json, fetched FROM details WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok()?
    }

    /// A title page from elsewhere (the household server), kept only if
    /// newer than this computer's.
    pub fn put_detail_at(&self, id: i64, json: &str, fetched: i64) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO details(id, json, fetched) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET json = ?2, fetched = ?3 WHERE ?3 > details.fetched",
            params![id, json, fetched],
        );
    }

    /// Title pages from elsewhere, as `put_detail_at`, in one write.
    pub fn put_details_at(&self, pages: &[(i64, String, i64)]) {
        let mut db = self.lock();
        let Ok(tx) = db.transaction() else { return };
        if let Ok(mut put) = tx.prepare_cached(
            "INSERT INTO details(id, json, fetched) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET json = ?2, fetched = ?3 WHERE ?3 > details.fetched",
        ) {
            for (id, json, fetched) in pages {
                let _ = put.execute(params![id, json, fetched]);
            }
        }
        let _ = tx.commit();
    }

    pub fn put_detail(&self, id: i64, json: &serde_json::Value) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO details(id, json, fetched) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET json = ?2, fetched = ?3",
            params![id, json.to_string(), now()],
        );
    }

    // ---- what the viewer picks per title ----

    /// The voice (studio), quality and subtitles picked for a title.
    pub fn pref(&self, item: i64) -> Option<(String, String, String)> {
        let db = self.reader();
        db.query_row("SELECT voice, quality, sub FROM prefs WHERE item = ?1", params![item], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .ok()
            .flatten()
    }

    pub fn put_pref(&self, item: i64, voice: &str, quality: &str, sub: &str) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO prefs(item, voice, quality, sub) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(item) DO UPDATE SET voice = ?2, quality = ?3, sub = ?4",
            params![item, voice, quality, sub],
        );
    }

    // ---- posters ----

    /// IMDb's posters known for these titles (by IMDb number); an empty url
    /// means IMDb has none.
    pub fn posters(&self, imdb: &[i64]) -> std::collections::HashMap<i64, String> {
        let db = self.reader();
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
        let mut db = self.lock();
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
        let db = self.reader();
        db.query_row("SELECT newest, done, page, pages FROM sync WHERE kind = ?1", params![kind], |r| {
            Ok(SyncState { newest: r.get(0)?, done: r.get::<_, i64>(1)? != 0, page: r.get(2)?, pages: r.get(3)? })
        })
        .optional()
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    pub fn set_sync_state(&self, kind: &str, s: &SyncState) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO sync(kind, newest, done, page, pages) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(kind) DO UPDATE SET newest = ?2, done = ?3, page = ?4, pages = ?5",
            params![kind, s.newest, s.done as i64, s.page, s.pages],
        );
    }

    // ---- the viewer's own ----

    pub fn put_progress(&self, p: &Progress) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO progress(item, season, video, time, duration, watched, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(item, season, video) DO UPDATE SET time = ?4, duration = ?5, watched = ?6, changed = ?7",
            params![p.item, p.season, p.video, p.time, p.duration, p.watched as i64, p.changed],
        );
    }

    /// Where the viewer is in each video of a title.
    pub fn progress(&self, item: i64) -> Vec<Progress> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT season, video, time, duration, watched, changed FROM progress WHERE item = ?1") else {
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

    /// Places changed after `t` (unix s; marks copied from kino.pub, changed
    /// 0, never).
    pub fn progress_since(&self, t: i64) -> Vec<Progress> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT item, season, video, time, duration, watched, changed FROM progress WHERE changed > ?1 AND changed > 0") else {
            return vec![];
        };
        st.query_map(params![t], |r| {
            Ok(Progress {
                item: r.get(0)?,
                season: r.get(1)?,
                video: r.get(2)?,
                time: r.get(3)?,
                duration: r.get(4)?,
                watched: r.get::<_, i64>(5)? != 0,
                changed: r.get(6)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// A place from elsewhere (the household server), kept only if newer
    /// than this computer's: true if it was.
    pub fn put_progress_newer(&self, p: &Progress) -> bool {
        let db = self.lock();
        db.execute(
            "INSERT INTO progress(item, season, video, time, duration, watched, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(item, season, video) DO UPDATE SET time = ?4, duration = ?5, watched = ?6, changed = ?7
             WHERE ?7 > progress.changed",
            params![p.item, p.season, p.video, p.time, p.duration, p.watched as i64, p.changed],
        )
        .unwrap_or(0)
            > 0
    }

    /// In the viewer's own list (`follows`: series followed, `saved`:
    /// for later) or out of it.
    pub fn set_listed(&self, list: &str, item: i64, present: bool) {
        let db = self.lock();
        let _ = db.execute(
            "INSERT INTO lists(list, item, present, changed) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(list, item) DO UPDATE SET present = ?3, changed = max(?4, lists.changed + 1)",
            params![list, item, present as i64, now()],
        );
    }

    /// A list's titles, the last added first.
    pub fn listed(&self, list: &str) -> Vec<i64> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT item FROM lists WHERE list = ?1 AND present = 1 ORDER BY changed DESC") else { return vec![] };
        st.query_map(params![list], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn is_listed(&self, list: &str, item: i64) -> bool {
        let db = self.reader();
        db.query_row("SELECT present FROM lists WHERE list = ?1 AND item = ?2", params![list, item], |r| r.get::<_, i64>(0)).is_ok_and(|p| p != 0)
    }

    /// A list's changes after `t`: (item, present, changed).
    pub fn list_since(&self, list: &str, t: i64) -> Vec<(i64, bool, i64)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT item, present, changed FROM lists WHERE list = ?1 AND changed > ?2") else { return vec![] };
        st.query_map(params![list, t], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// A list's entry from elsewhere, kept only if newer: true if it was.
    pub fn put_listed_newer(&self, list: &str, item: i64, present: bool, changed: i64) -> bool {
        let db = self.lock();
        db.execute(
            "INSERT INTO lists(list, item, present, changed) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(list, item) DO UPDATE SET present = ?3, changed = ?4 WHERE ?4 > lists.changed",
            params![list, item, present as i64, changed],
        )
        .unwrap_or(0)
            > 0
    }

    // ---- the viewer's own lists ----

    /// A new own list (first among the lists): its id.
    pub fn create_list(&self, title: &str) -> i64 {
        let id = new_list_id();
        let db = self.lock();
        let first: i64 = db.query_row("SELECT COALESCE(MIN(pos), 1) FROM user_lists WHERE present = 1", [], |r| r.get(0)).unwrap_or(1);
        let _ = db.execute(
            "INSERT INTO user_lists(id, title, pos, show_watched, present, changed) VALUES (?1, ?2, ?3, 0, 1, ?4)",
            params![id, title.trim(), first - 1, now()],
        );
        id
    }

    /// A list's name, view or presence changed here (its `changed` moves on,
    /// past any version from elsewhere).
    fn change_list(&self, id: i64, set: &str, value: &dyn rusqlite::ToSql) {
        let db = self.lock();
        let _ = db.execute(&format!("UPDATE user_lists SET {set} = ?2, changed = max(?3, changed + 1) WHERE id = ?1"), params![id, value, now()]);
    }

    pub fn rename_list(&self, id: i64, title: &str) {
        self.change_list(id, "title", &title.trim());
    }

    pub fn set_show_watched(&self, id: i64, on: bool) {
        self.change_list(id, "show_watched", &on);
    }

    /// The list goes (kept as removed), and what was in it is taken out (the
    /// titles themselves stay where else they are).
    pub fn remove_list(&self, id: i64) {
        self.change_list(id, "present", &false);
        let db = self.lock();
        let _ = db.execute(
            "UPDATE lists SET present = 0, changed = max(?2, changed + 1) WHERE list = ?1 AND present = 1",
            params![UserList::key(id), now()],
        );
    }

    fn user_list_row(r: &rusqlite::Row) -> rusqlite::Result<UserList> {
        Ok(UserList {
            id: r.get(0)?,
            title: r.get(1)?,
            pos: r.get(2)?,
            show_watched: r.get::<_, i64>(3)? != 0,
            present: r.get::<_, i64>(4)? != 0,
            changed: r.get(5)?,
        })
    }

    /// The own lists, in their order (the newest first among equals).
    pub fn user_lists(&self) -> Vec<UserList> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT id, title, pos, show_watched, present, changed FROM user_lists WHERE present = 1 ORDER BY pos, changed DESC") else {
            return vec![];
        };
        st.query_map([], Self::user_list_row).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn user_list(&self, id: i64) -> Option<UserList> {
        let db = self.reader();
        db.query_row("SELECT id, title, pos, show_watched, present, changed FROM user_lists WHERE id = ?1 AND present = 1", params![id], Self::user_list_row).ok()
    }

    /// What is in list `id`: (title, when it was put there), the last put
    /// first (of two in the same second, the one written later).
    pub fn list_members(&self, id: i64) -> Vec<(i64, i64)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT item, changed FROM lists WHERE list = ?1 AND present = 1 ORDER BY changed DESC, rowid DESC") else {
            return vec![];
        };
        st.query_map(params![UserList::key(id)], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// The own lists a title is in.
    pub fn lists_of(&self, item: i64) -> Vec<i64> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT list FROM lists WHERE item = ?1 AND present = 1 AND list LIKE 'u/%'") else { return vec![] };
        st.query_map(params![item], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().filter_map(|k| UserList::id_of(&k)).collect()).unwrap_or_default()
    }

    /// The own lists changed after `t` (the removed too).
    pub fn user_lists_since(&self, t: i64) -> Vec<UserList> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT id, title, pos, show_watched, present, changed FROM user_lists WHERE changed > ?1") else { return vec![] };
        st.query_map(params![t], Self::user_list_row).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// An own list from elsewhere, kept only if newer: true if it was.
    pub fn put_user_list_newer(&self, l: &UserList) -> bool {
        let db = self.lock();
        db.execute(
            "INSERT INTO user_lists(id, title, pos, show_watched, present, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET title = ?2, pos = ?3, show_watched = ?4, present = ?5, changed = ?6 WHERE ?6 > user_lists.changed",
            params![l.id, l.title, l.pos, l.show_watched as i64, l.present as i64, l.changed],
        )
        .unwrap_or(0)
            > 0
    }

    /// What went in or out of the own lists after `t`: (key, title, present,
    /// changed).
    pub fn members_since(&self, t: i64) -> Vec<(String, i64, bool, i64)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT list, item, present, changed FROM lists WHERE list LIKE 'u/%' AND changed > ?1") else { return vec![] };
        st.query_map(params![t], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Films watched to the end, the last first.
    pub fn watched_films(&self, limit: usize) -> Vec<i64> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT item FROM progress WHERE season = 0 AND watched = 1 AND changed > 0 GROUP BY item ORDER BY max(changed) DESC LIMIT ?1") else {
            return vec![];
        };
        st.query_map(params![limit as i64], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        let db = self.reader();
        db.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| r.get(0)).ok()
    }

    pub fn set_meta(&self, key: &str, value: &str) {
        let db = self.lock();
        let _ = db.execute("INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", params![key, value]);
    }

    /// Someone else at this computer (another name on the household
    /// server): the places, the lists and what was synced go.
    pub fn clear_mine(&self) {
        let db = self.lock();
        let _ = db.execute_batch("DELETE FROM progress; DELETE FROM lists; DELETE FROM user_lists; DELETE FROM meta WHERE key LIKE 'me_%';");
    }

    /// Titles watched on this computer, newest first (each once, its last
    /// video); marks copied from kino.pub (changed 0) are not among them.
    pub fn recent(&self, limit: usize) -> Vec<(i64, Progress)> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached(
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
        let mut db = self.lock();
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
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT id, title FROM folders ORDER BY pos") else { return vec![] };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// A folder's titles (replacing what was kept).
    pub fn put_folder_items(&self, folder: i64, items: &[i64]) {
        let mut db = self.lock();
        let Ok(tx) = db.transaction() else { return };
        let _ = tx.execute("DELETE FROM folder_items WHERE folder = ?1", params![folder]);
        for (pos, id) in items.iter().enumerate() {
            let _ = tx.execute("INSERT OR IGNORE INTO folder_items(folder, item, pos) VALUES (?1, ?2, ?3)", params![folder, id, pos as i64]);
        }
        let _ = tx.commit();
    }

    pub fn folder_items(&self, folder: i64) -> Vec<Item> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached(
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
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT folder FROM folder_items WHERE item = ?1") else { return vec![] };
        st.query_map(params![item], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn set_in_folder(&self, folder: i64, item: i64, inside: bool) {
        let db = self.lock();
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
        let db = self.lock();
        // The newest mark of a video replaces the older one waiting.
        if path == "watching/marktime" {
            let _ = db.execute("DELETE FROM outbox WHERE path = ?1 AND query LIKE ?2", params![path, like_prefix(query)]);
        }
        let _ = db.execute("INSERT INTO outbox(path, query) VALUES (?1, ?2)", params![path, q]);
    }

    pub fn pending(&self, limit: usize) -> Vec<Outgoing> {
        let db = self.reader();
        let Ok(mut st) = db.prepare_cached("SELECT seq, path, query FROM outbox ORDER BY seq LIMIT ?1") else { return vec![] };
        st.query_map(params![limit as i64], |r| {
            let q: String = r.get(2)?;
            Ok(Outgoing { seq: r.get(0)?, path: r.get(1)?, query: serde_json::from_str(&q).unwrap_or_default() })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn sent(&self, seq: i64) {
        let _ = self.lock().execute("DELETE FROM outbox WHERE seq = ?1", params![seq]);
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
/// What a search keeps (`Library::find`; `accepts` for kino.pub's own
/// answers).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// kino.pub's types («movie», «serial», …); empty: all.
    pub kinds: Vec<String>,
    pub genre: String,
    pub country: String,
    /// Years, inclusive; 0: open.
    pub year_from: i32,
    pub year_to: i32,
    /// The least IMDb rating; 0: any.
    pub min_rating: f32,
    pub sort: Sort,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By name: the name's matches first; without a name: the popular.
    #[default]
    Relevance,
    Popular,
    Rating,
    Year,
    /// Recently added or updated on kino.pub.
    Updated,
}

impl Filter {
    /// Nothing but a name (or nothing at all).
    pub fn is_open(&self) -> bool {
        *self == Filter { sort: self.sort, ..Default::default() }
    }

    pub fn accepts(&self, i: &Item) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&i.kind))
            && (self.genre.is_empty() || i.genres.iter().any(|g| g.title == self.genre))
            && (self.country.is_empty() || i.countries.iter().any(|c| c.title == self.country))
            && (self.year_from == 0 || i.year >= self.year_from)
            && (self.year_to == 0 || i.year <= self.year_to)
            && (self.min_rating <= 0. || i.imdb_rating.is_some_and(|r| r >= self.min_rating))
    }
}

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
mod mine_tests {
    use super::*;

    #[test]
    fn changes_come_in_the_order_stored() {
        let lib = Library::in_memory().unwrap();
        let item = |id: i64, updated: i64| serde_json::json!({"id": id, "title": format!("t{id}"), "type": "movie", "updated_at": updated, "cast": "A"});
        lib.put_items(&[item(3, 10)]).unwrap();
        lib.track_changes();
        // Older by kino.pub's time, but stored later: still after.
        lib.put_items(&[item(1, 2), item(2, 5)]).unwrap();
        let has3 = |json: &str| json.contains("\"id\":3");
        let all = lib.changes_since(0, 10);
        assert_eq!(all.len(), 3);
        assert!(has3(&all[0].1));
        assert_eq!(lib.changes_since(all[0].0, 10).len(), 2);
        // A card changed again moves to the end.
        lib.put_items(&[item(3, 11)]).unwrap();
        let last = lib.changes_since(0, 10);
        assert_eq!(last.len(), 3);
        assert!(has3(&last[2].1));
        lib.put_detail_at(7, "{}", 100);
        lib.put_detail_at(7, "{\"old\":1}", 50);
        assert_eq!(lib.detail_raw(7).unwrap(), ("{}".to_string(), 100));
        assert_eq!(lib.details_after(99, 0, 5).len(), 1);
    }

    #[test]
    fn lists_and_places_merge_by_the_later_change() {
        let lib = Library::in_memory().unwrap();
        lib.set_listed("follows", 5, true);
        assert!(lib.is_listed("follows", 5));
        assert_eq!(lib.listed("follows"), vec![5]);
        // An older change from elsewhere loses; a newer one wins.
        assert!(!lib.put_listed_newer("follows", 5, false, 1));
        assert!(lib.put_listed_newer("follows", 5, false, now() + 100));
        assert!(lib.listed("follows").is_empty());
        let p = Progress { item: 1, season: 1, video: 2, time: 300, duration: 1500, watched: false, changed: 50 };
        assert!(lib.put_progress_newer(&p));
        assert!(!lib.put_progress_newer(&Progress { time: 10, changed: 40, ..p.clone() }));
        assert_eq!(lib.progress(1)[0].time, 300);
        assert_eq!(lib.progress_since(49).len(), 1);
        assert!(lib.progress_since(50).is_empty());
        lib.clear_mine();
        assert!(lib.progress(1).is_empty());
    }

    #[test]
    fn own_lists_are_made_named_and_removed() {
        let lib = Library::in_memory().unwrap();
        let nolan = lib.create_list("  Нолан ");
        let docs = lib.create_list("С друзьями: документалки");
        assert_ne!(nolan, docs);
        assert!(nolan > 0 && nolan < 1 << 53);
        // The newest first; names trimmed.
        let names: Vec<String> = lib.user_lists().into_iter().map(|l| l.title).collect();
        assert_eq!(names, vec!["С друзьями: документалки", "Нолан"]);
        lib.rename_list(nolan, "Нолан и аниме");
        lib.set_show_watched(nolan, true);
        let l = lib.user_list(nolan).unwrap();
        assert_eq!((l.title.as_str(), l.show_watched), ("Нолан и аниме", true));
        // What is in a list: the last put first; a title can be in several.
        lib.set_listed(&UserList::key(nolan), 10, true);
        lib.set_listed(&UserList::key(nolan), 11, true);
        lib.set_listed(&UserList::key(docs), 10, true);
        assert_eq!(lib.list_members(nolan).iter().map(|m| m.0).collect::<Vec<_>>(), vec![11, 10]);
        let mut of10 = lib.lists_of(10);
        of10.sort();
        let mut both = vec![nolan, docs];
        both.sort();
        assert_eq!(of10, both);
        // Removed: gone from the lists, its titles out of it, kept as removed.
        lib.remove_list(nolan);
        assert!(lib.user_list(nolan).is_none());
        assert_eq!(lib.user_lists().len(), 1);
        assert!(lib.list_members(nolan).is_empty());
        assert_eq!(lib.lists_of(10), vec![docs]);
        assert!(lib.user_lists_since(0).iter().any(|l| l.id == nolan && !l.present));
        assert!(lib.members_since(0).iter().any(|m| m.0 == UserList::key(nolan) && m.1 == 10 && !m.2));
        // Someone else at this computer: none of it.
        lib.clear_mine();
        assert!(lib.user_lists_since(0).is_empty());
        assert!(lib.members_since(0).is_empty());
    }

    #[test]
    fn own_lists_merge_by_the_later_change() {
        let lib = Library::in_memory().unwrap();
        let id = lib.create_list("Мелодрамы");
        let mine = lib.user_list(id).unwrap();
        // An older version from elsewhere loses; a newer one wins.
        assert!(!lib.put_user_list_newer(&UserList { title: "Старое".into(), changed: mine.changed - 10, ..mine.clone() }));
        assert_eq!(lib.user_list(id).unwrap().title, "Мелодрамы");
        assert!(lib.put_user_list_newer(&UserList { title: "С женой".into(), changed: mine.changed + 10, ..mine.clone() }));
        assert_eq!(lib.user_list(id).unwrap().title, "С женой");
        // A list made elsewhere comes in whole.
        let there = UserList { id: 42, title: "Аниме".into(), pos: 5, show_watched: false, present: true, changed: 7 };
        assert!(lib.put_user_list_newer(&there));
        assert_eq!(lib.user_list(42), Some(there));
        // A change here after one from elsewhere still moves past it.
        assert!(lib.put_user_list_newer(&UserList { title: "Будущее".into(), changed: now() + 100, ..lib.user_list(id).unwrap() }));
        lib.rename_list(id, "Сейчас");
        let l = lib.user_list(id).unwrap();
        assert_eq!(l.title, "Сейчас");
        assert!(l.changed > now() + 100);
        assert_eq!(UserList::id_of(&UserList::key(id)), Some(id));
        assert_eq!(UserList::id_of("follows"), None);
        assert_eq!(UserList::id_of("u/x"), None);
    }

    #[test]
    fn own_lists_survive_a_rebuild() {
        let dir = std::env::temp_dir().join(format!("kinopub-lists-{}", new_list_id()));
        let path = dir.join("library.db");
        {
            let lib = Library::open(&path).unwrap();
            let id = lib.create_list("Нолан");
            lib.set_listed(&UserList::key(id), 10, true);
        }
        let lib = Library::rebuild(&path).unwrap();
        let lists = lib.user_lists();
        assert_eq!(lists.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(), vec!["Нолан"]);
        assert_eq!(lib.list_members(lists[0].id).iter().map(|m| m.0).collect::<Vec<_>>(), vec![10]);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, title: &str, kind: &str, updated: i64) -> serde_json::Value {
        serde_json::json!({"id": id, "title": title, "type": kind, "year": 2022, "updated_at": updated,
            "cast": "Мэтт Смит", "director": "", "comments": 5, "views": id, "posters": {"big": "b"}})
    }

    #[test]
    fn a_card_kept_as_it_is_is_not_written_again() {
        let lib = Library::in_memory().unwrap();
        lib.track_changes();
        assert_eq!(lib.put_items(&[entry(1, "Дом", "movie", 10), entry(2, "Сад", "movie", 20)]).unwrap(), 2);
        let top = lib.changes_since(0, 10).last().unwrap().0;
        // The same again: nothing written, no new change numbers.
        assert_eq!(lib.put_items(&[entry(1, "Дом", "movie", 10), entry(2, "Сад", "movie", 20)]).unwrap(), 0);
        assert!(lib.changes_since(top, 10).is_empty());
        // One changed: only it.
        assert_eq!(lib.put_items(&[entry(1, "Дом", "movie", 10), entry(2, "Сад 2", "movie", 21)]).unwrap(), 1);
        assert_eq!(lib.changes_since(top, 10).len(), 1);
        assert_eq!(lib.item(2).unwrap().title, "Сад 2");
        assert_eq!(lib.imdb_of(2), 0);
    }

    #[test]
    fn the_reading_connection_sees_what_was_written() {
        let dir = std::env::temp_dir().join(format!("kinopub-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir.join("library.db")).unwrap();
        assert!(lib.read.is_some());
        lib.put_items(&[entry(1, "Дом", "movie", 10)]).unwrap();
        assert_eq!(lib.count(), 1);
        assert_eq!(lib.find("", &Filter::default(), 10).len(), 1);
        lib.put_details_at(&[(1, "{}".into(), 5)]);
        assert_eq!(lib.detail_raw(1).unwrap().1, 5);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// KINOPUB_BENCH_DB=<a copy of library.db>: how long the searches and a
    /// re-put of 500 cards take (`cargo test -p kinopub-core bench -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn bench_on_a_real_catalog() {
        let Some(path) = std::env::var_os("KINOPUB_BENCH_DB") else { return };
        let t = std::time::Instant::now();
        let lib = Library::open_checked(Path::new(&path), false).unwrap();
        eprintln!("open {:?}, {} titles", t.elapsed(), lib.count());
        let timed = |what: &str, f: &dyn Fn() -> usize| {
            let t = std::time::Instant::now();
            let n = f();
            eprintln!("{what}: {n} in {:?}", t.elapsed());
        };
        for sort in [Sort::Popular, Sort::Rating, Sort::Year, Sort::Updated] {
            timed(&format!("find all by {sort:?}"), &|| lib.find("", &Filter { sort, ..Default::default() }, 240).len());
        }
        timed("find movies by Popular", &|| lib.find("", &Filter { kinds: vec!["movie".into()], ..Default::default() }, 240).len());
        timed("find «м»", &|| lib.find("м", &Filter::default(), 60).len());
        timed("find «матр»", &|| lib.find("матр", &Filter::default(), 60).len());
        let rows: Vec<serde_json::Value> = {
            let db = lib.reader();
            let mut st = db.prepare("SELECT json FROM items ORDER BY id LIMIT 500").unwrap();
            st.query_map([], |r| r.get::<_, String>(0)).unwrap().flatten().filter_map(|j| serde_json::from_str(&j).ok()).collect()
        };
        timed("put 500 kept as they are", &|| lib.put_items(&rows).unwrap());
        let changed: Vec<serde_json::Value> = rows
            .iter()
            .cloned()
            .map(|mut v| {
                v["views"] = serde_json::json!(v["views"].as_i64().unwrap_or(0) + 1);
                v
            })
            .collect();
        timed("put 500 changed", &|| lib.put_items(&changed).unwrap());
        timed("put 500 back", &|| lib.put_items(&rows).unwrap());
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
