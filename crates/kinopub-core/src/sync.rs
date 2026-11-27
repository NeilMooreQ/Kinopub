//! The catalog into the library: a first pass over every page of each kind
//! (newest updated first, resumed after a restart), then only what kino.pub
//! updated since. And the outbox: the viewer's actions, sent when the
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
    let since = s.newest;
    let mut newest = s.newest;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let v = client.get_json(
            "items",
            &[("type", kind.into()), ("sort", "updated-".into()), ("perpage", "50".into()), ("page", page.to_string())],
        )?;
        let items = v["items"].as_array().cloned().unwrap_or_default();
        let pages = v["pagination"]["total"].as_u64().unwrap_or(0) as u32;
        lib.put_items(&items)?;
        let updated: Vec<i64> = items.iter().filter_map(|i| i["updated_at"].as_i64()).collect();
        if let Some(top) = updated.iter().max() {
            // The first pass starts its watermark at what it first saw: what
            // changes while it runs is caught by the next sync.
            if !first_pass || page == 1 && s.page <= 1 {
                newest = newest.max(*top);
            }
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

/// Every kind in turn.
pub fn sync_all(client: &Client, lib: &Library, stop: &AtomicBool, report: Report) -> Result<()> {
    for kind in crate::library::KINDS {
        sync_kind(client, lib, kind, stop, report)?;
    }
    Ok(())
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
