//! What kino.pub lacks, by the title's IMDb number (gathered in
//! `kinopub_core::extras`): through the household server from it (it
//! gathers once for everyone and adds TMDB with its key), else here from
//! the open databases. Kept on disk (%LOCALAPPDATA%\Kinopub\extras): a
//! month for a film, a day for a series (its next episode). Off with the
//! settings' «Сведения из открытых баз».
pub use kinopub_core::extras::{Actor, Extras, imdb_image};
use kinopub_core::Client;
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

/// The client (for the household server), set at start.
static CLIENT: OnceLock<Arc<Client>> = OnceLock::new();

pub fn set_client(client: Arc<Client>) {
    let _ = CLIENT.set(client);
}

fn relay() -> Option<&'static Arc<Client>> {
    CLIENT.get().filter(|c| c.via().is_some())
}

/// Titles' extras seen this run (pages opened again show them at once).
static MEMORY: std::sync::Mutex<Option<std::collections::HashMap<i64, Extras>>> = std::sync::Mutex::new(None);

fn file_of(imdb: i64) -> std::path::PathBuf {
    crate::data_dir().join("extras").join(format!("{}.v3.json", kinopub_core::extras::imdb_id(imdb)))
}

/// How long kept extras hold.
fn fresh_for(e: &Extras) -> Duration {
    let series = !e.status.is_empty() || e.next.is_some() || !e.episodes.is_empty();
    Duration::from_secs(if series { 24 * 3600 } else { 30 * 24 * 3600 })
}

/// The extras known without asking anyone: this run's, or on disk.
pub fn kept(imdb: i64) -> Option<Extras> {
    if imdb <= 0 {
        return None;
    }
    if let Some(e) = MEMORY.lock().unwrap().as_ref().and_then(|m| m.get(&imdb)) {
        return Some(e.clone());
    }
    let file = file_of(imdb);
    let age = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok())?;
    let e: Extras = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok())?;
    if age >= fresh_for(&e) {
        return None;
    }
    remember(imdb, &e);
    Some(e)
}

fn remember(imdb: i64, e: &Extras) {
    let mut m = MEMORY.lock().unwrap();
    let m = m.get_or_insert_with(Default::default);
    if m.len() > 300 {
        m.clear();
    }
    m.insert(imdb, e.clone());
}

/// The extras of a title (blocking): kept ones, or asked for and kept.
pub fn get(imdb: i64, series: bool) -> Option<Extras> {
    if imdb <= 0 {
        return None;
    }
    if let Some(e) = kept(imdb) {
        return Some(e);
    }
    let e = match relay() {
        Some(c) => serde_json::from_value(c.me(&format!("extras/{imdb}?series={}", series as u8), None).ok()?).ok()?,
        None => kinopub_core::extras::gather(imdb, series, None),
    };
    let file = file_of(imdb);
    if e != Extras::default() {
        let _ = std::fs::create_dir_all(file.parent()?);
        if let Ok(json) = serde_json::to_vec(&e) {
            kinopub_core::cache::write_whole(&file, &json);
        }
    }
    remember(imdb, &e);
    Some(e)
}

/// IMDb's posters of titles (blocking): IMDb number → the picture's url,
/// empty when IMDb has none. Through the household server, its kept ones.
pub fn posters(ids: &[i64]) -> Vec<(i64, String)> {
    if let Some(c) = relay() {
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        return c
            .me(&format!("extras/posters?ids={list}"), None)
            .ok()
            .and_then(|v| v["posters"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|p| Some((p["imdb"].as_i64()?, p["url"].as_str().unwrap_or("").to_string())))
            .collect();
    }
    kinopub_core::extras::posters(ids)
}
