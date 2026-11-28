//! The catalog into the library: a first pass over every page of each kind
//! (by number, oldest first: what is added or changed meanwhile moves no
//! page; resumed after a restart), then only what kino.pub updated since;
//! once a day the count of each kind against kino.pub's, a short one walked
//! again. And the outbox: the viewer's actions, sent when the
//! network allows.
use crate::{
    Client, Error, Result,
    library::{Library, SyncState},
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// What a sync step reports: the kind, pages done, pages in all.
pub type Report<'a> = &'a mut dyn FnMut(&str, u32, u32);

/// Brings one kind up to date. A stop returns Ok early (it goes on next time).
pub fn sync_kind(client: &Client, lib: &Library, kind: &str, stop: &AtomicBool, report: Report) -> Result<()> {
    let mut s = lib.sync_state(kind);
    let first_pass = !s.done;
    let mut page = if first_pass { s.page.max(1) } else { 1 };
    // A first pass from its start: the newest change now is where the
    // next sync stops (what changes meanwhile, it catches).
    if first_pass && page == 1 {
        let v = client.get_json("items", &[("type", kind.into()), ("sort", "updated-".into()), ("perpage", "1".into())])?;
        s.newest = v["items"][0]["updated_at"].as_i64().unwrap_or(s.newest);
    }
    let since = s.newest;
    let mut newest = s.newest;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let sort = if first_pass { "id" } else { "updated-" };
        let v = client.get_json("items", &[("type", kind.into()), ("sort", sort.into()), ("perpage", "50".into()), ("page", page.to_string())])?;
        let items = v["items"].as_array().cloned().unwrap_or_default();
        let pages = v["pagination"]["total"].as_u64().unwrap_or(0) as u32;
        lib.put_items(&items)?;
        let updated: Vec<i64> = items.iter().filter_map(|i| i["updated_at"].as_i64()).collect();
        if let Some(top) = updated.iter().max()
            && !first_pass
        {
            newest = newest.max(*top);
        }
        let last = items.is_empty() || page >= pages;
        if first_pass {
            s = SyncState { newest, done: last, page: page + 1, pages };
            lib.set_sync_state(kind, &s);
        }
        report(kind, page, pages);
        // An update pass ends at the first title older than the last sync.
        let reached = !first_pass && updated.iter().any(|u| *u <= since);
        if last || reached {
            if !first_pass {
                lib.set_sync_state(kind, &SyncState { newest, done: true, page: 0, pages });
            }
            return Ok(());
        }
        page += 1;
        // Kind to the server: a request at a time, a little apart.
        std::thread::sleep(Duration::from_millis(if first_pass { 150 } else { 60 }));
    }
}

/// Every kind in turn (each counted against kino.pub's once a day first).
pub fn sync_all(client: &Client, lib: &Library, stop: &AtomicBool, report: Report) -> Result<()> {
    let checked = lib.meta(CHECKED).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if crate::library::now() - checked >= DAY {
        verify(client, lib)?;
    }
    for kind in crate::library::KINDS {
        sync_kind(client, lib, kind, stop, report)?;
    }
    Ok(())
}

/// When the kinds were last counted against kino.pub's (unix s).
const CHECKED: &str = "catalog_checked";
/// How many titles kino.pub has in all, as last counted.
pub const TOTAL: &str = "catalog_total";
const DAY: i64 = 24 * 3600;

/// A kind kept here short of kino.pub's by more than this (and a few
/// titles) is walked again.
pub fn short(have: i64, total: i64) -> bool {
    total - have > (total / 100).max(5)
}

/// Each kind's count against kino.pub's: a short one (a first pass that
/// lost titles, a library cut short) starts its first pass again; what is
/// kept stays, the walk only adds what is missing.
pub fn verify(client: &Client, lib: &Library) -> Result<()> {
    let mut all = 0;
    for kind in crate::library::KINDS {
        let v = client.get_json("items", &[("type", (*kind).into()), ("perpage", "1".into())])?;
        let Some(total) = v["pagination"]["total_items"].as_i64() else { continue };
        all += total;
        check_kind(lib, kind, total);
    }
    lib.set_meta(TOTAL, &all.to_string());
    lib.set_meta(CHECKED, &crate::library::now().to_string());
    Ok(())
}

/// One kind against kino.pub's count: short, its first pass again.
fn check_kind(lib: &Library, kind: &str, total: i64) -> bool {
    if !short(lib.count_kind(kind), total) {
        return false;
    }
    let s = lib.sync_state(kind);
    if s.done || s.page > 1 {
        lib.set_sync_state(kind, &SyncState { newest: s.newest, done: false, page: 1, pages: s.pages });
    }
    true
}

/// Sends what waits in the outbox; stops at the first network trouble
/// (the rest waits). An answer kino.pub refuses is dropped.
pub fn flush(client: &Client, lib: &Library) -> Result<usize> {
    let mut sent = 0;
    loop {
        let batch = lib.pending(20);
        if batch.is_empty() {
            return Ok(sent);
        }
        for o in batch {
            let query: Vec<(&str, String)> = o.query.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            // «post:bookmarks/add»: a form; anything else a GET.
            let r = match o.path.strip_prefix("post:") {
                Some(path) => {
                    let form: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
                    client.post(path, &form)
                }
                None => client.get_json(&o.path, &query),
            };
            match r {
                Ok(_) | Err(Error::Status(400..=499, _)) => {
                    lib.sent(o.seq);
                    sent += 1;
                }
                Err(e) => return if sent > 0 { Ok(sent) } else { Err(e) },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_kind_is_walked_again() {
        assert!(!short(54_000, 54_500));
        assert!(short(32_000, 54_800));
        assert!(!short(0, 4));
        let dir = std::env::temp_dir().join(format!("kp-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir.join("library.db")).unwrap();
        lib.set_sync_state("movie", &SyncState { newest: 7, done: true, page: 0, pages: 650 });
        assert!(check_kind(&lib, "movie", 32_549));
        let s = lib.sync_state("movie");
        assert!(!s.done && s.page == 1 && s.newest == 7);
        lib.put_items(&[serde_json::json!({"id": 1, "type": "4k", "title": "x"})]).unwrap();
        assert!(!check_kind(&lib, "4k", 1));
    }
}
