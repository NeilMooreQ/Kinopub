//! What kino.pub lacks, from open databases by the title's IMDb number:
//! Cinemeta (Stremio's public catalog) for the name's logo, a large
//! background, awards and writers; Wikidata for the cast with their roles
//! and photos (Wikimedia Commons). No keys. Kept on disk a month
//! (%LOCALAPPDATA%\Kinopub\extras). Off with the settings' «Сведения из
//! открытых баз».
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extras {
    pub logo: String,
    pub background: String,
    pub awards: String,
    pub writers: String,
    pub cast: Vec<Actor>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Actor {
    pub name: String,
    pub role: String,
    pub photo: String,
}

/// «tt0816692».
pub fn imdb_id(n: i64) -> String {
    if n < 10_000_000 { format!("tt{n:07}") } else { format!("tt{n}") }
}

const UA: &str = "KinopubDesktop/0.1 (personal app)";

/// The extras of a title (blocking): kept ones, or fetched and kept.
pub fn get(imdb: i64, series: bool) -> Option<Extras> {
    if imdb <= 0 {
        return None;
    }
    let id = imdb_id(imdb);
    let file = crate::data_dir().join("extras").join(format!("{id}.json"));
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(30 * 24 * 3600));
    if fresh && let Some(e) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return Some(e);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
    let mut e = Extras::default();
    // Cinemeta: the logo, the background, awards, writers.
    let kind = if series { "series" } else { "movie" };
    if let Ok(mut r) = agent.get(format!("https://v3-cinemeta.strem.io/meta/{kind}/{id}.json")).header("User-Agent", UA).call()
        && let Ok(v) = r.body_mut().read_json::<serde_json::Value>()
    {
        let m = &v["meta"];
        let s = |k: &str| m[k].as_str().unwrap_or("").to_string();
        e.logo = s("logo");
        e.background = s("background");
        e.awards = s("awards");
        e.writers = m["writer"].as_array().map(|a| a.iter().filter_map(|w| w.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    }
    // Wikidata: who plays whom, with a photo.
    let query = format!(
        "SELECT ?actorLabel ?img ?role WHERE {{ ?film wdt:P345 \"{id}\". ?film p:P161 ?st. ?st ps:P161 ?actor. \
         OPTIONAL {{ ?actor wdt:P18 ?img. }} OPTIONAL {{ ?st pq:P4633 ?role. }} \
         SERVICE wikibase:label {{ bd:serviceParam wikibase:language \"ru,en\". }} }} LIMIT 40"
    );
    if let Ok(mut r) = agent
        .get("https://query.wikidata.org/sparql")
        .query("query", &query)
        .header("User-Agent", UA)
        .header("Accept", "application/sparql-results+json")
        .call()
        && let Ok(v) = r.body_mut().read_json::<serde_json::Value>()
    {
        for b in v["results"]["bindings"].as_array().into_iter().flatten() {
            let get = |k: &str| b[k]["value"].as_str().unwrap_or("").to_string();
            let name = get("actorLabel");
            // An unlabelled one is a bare id («Q123»): no use.
            if name.is_empty() || name.starts_with('Q') && name[1..].chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if e.cast.iter().any(|a| a.name == name) {
                continue;
            }
            let photo = get("img");
            let photo = if photo.is_empty() { photo } else { format!("{}?width=240", photo.replacen("http://", "https://", 1)) };
            e.cast.push(Actor { name, role: get("role"), photo });
        }
    }
    if e != Extras::default() {
        let _ = std::fs::create_dir_all(file.parent()?);
        if let Ok(json) = serde_json::to_vec(&e) {
            kinopub_core::cache::write_whole(&file, &json);
        }
    }
    Some(e)
}

/// The cast in kino.pub's order where the names match (its order is the
/// billing), then the rest with photos first.
pub fn order(cast: &mut [Actor], billing: &str) {
    let billing = billing.to_lowercase();
    cast.sort_by_key(|a| {
        let at = billing.find(&a.name.to_lowercase()).unwrap_or(usize::MAX);
        (at, a.photo.is_empty())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imdb_numbers() {
        assert_eq!(imdb_id(816692), "tt0816692");
        assert_eq!(imdb_id(12345678), "tt12345678");
    }

    #[test]
    fn cast_follows_the_billing() {
        let a = |n: &str, p: &str| Actor { name: n.into(), role: String::new(), photo: p.into() };
        let mut cast = vec![a("Б", ""), a("В", "x"), a("А", "x"), a("Г", "")];
        order(&mut cast, "А, Б");
        let names: Vec<_> = cast.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["А", "Б", "В", "Г"]);
    }
}
