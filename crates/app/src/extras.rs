//! What kino.pub lacks (or gets wrong), by the title's IMDb number: IMDb's
//! own credits (who plays whom, with photos; directors and writers),
//! Russian names from Wikidata by the people's IMDb numbers; Cinemeta
//! (Stremio's public catalog) for the name's logo, a large background and
//! awards. No keys. Wikidata's cast is the fallback when IMDb says nothing. Kept on disk a month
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
    /// The directors (role «Режиссёр»), with photos.
    pub directors: Vec<Actor>,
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

/// Titles' extras seen this run (pages opened again show them at once).
static MEMORY: std::sync::Mutex<Option<std::collections::HashMap<i64, Extras>>> = std::sync::Mutex::new(None);

fn file_of(imdb: i64) -> std::path::PathBuf {
    crate::data_dir().join("extras").join(format!("{}.v2.json", imdb_id(imdb)))
}

/// The extras known without asking anyone: this run's, or on disk (a month).
pub fn kept(imdb: i64) -> Option<Extras> {
    if imdb <= 0 {
        return None;
    }
    if let Some(e) = MEMORY.lock().unwrap().as_ref().and_then(|m| m.get(&imdb)) {
        return Some(e.clone());
    }
    let file = file_of(imdb);
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(30 * 24 * 3600));
    let e: Extras = fresh.then(|| std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok())).flatten()?;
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

/// The extras of a title (blocking): kept ones, or fetched and kept.
pub fn get(imdb: i64, series: bool) -> Option<Extras> {
    if imdb <= 0 {
        return None;
    }
    if let Some(e) = kept(imdb) {
        return Some(e);
    }
    let id = imdb_id(imdb);
    let file = file_of(imdb);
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
    imdb_credits(&agent, &id, &mut e);
    if e.cast.is_empty() {
        wikidata_cast(&agent, &id, &mut e);
    }
    if e != Extras::default() {
        let _ = std::fs::create_dir_all(file.parent()?);
        if let Ok(json) = serde_json::to_vec(&e) {
            kinopub_core::cache::write_whole(&file, &json);
        }
    }
    remember(imdb, &e);
    Some(e)
}

/// IMDb's GraphQL (what imdb.com itself asks).
pub fn imdb(agent: &ureq::Agent, query: &str, variables: serde_json::Value) -> Option<serde_json::Value> {
    let body = serde_json::json!({ "query": query, "variables": variables });
    let mut r = agent
        .post("https://caching.graphql.imdb.com/")
        .header("User-Agent", UA)
        .header("content-type", "application/json")
        .header("x-imdb-client-name", "imdb-web-next-localized")
        .send_json(&body)
        .ok()?;
    r.body_mut().read_json::<serde_json::Value>().ok().map(|mut v| v["data"].take())
}

/// An IMDb picture `width` px wide (Amazon's image server scales it).
pub fn imdb_image(url: &str, width: u32) -> String {
    match url.rfind("._V1_") {
        Some(at) => format!("{}._V1_QL80_UX{width}_.jpg", &url[..at]),
        None => url.to_string(),
    }
}

/// IMDb's posters of titles (blocking; 50 a request): IMDb number → the
/// picture's url, empty when IMDb has none. Missing on a network error.
pub fn posters(ids: &[i64]) -> Vec<(i64, String)> {
    const Q: &str = "query($ids: [ID!]!) { titles(ids: $ids) { id primaryImage { url } } }";
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().into();
    let mut out = Vec::new();
    for chunk in ids.chunks(50) {
        let tt: Vec<String> = chunk.iter().map(|&n| imdb_id(n)).collect();
        let Some(v) = imdb(&agent, Q, serde_json::json!({ "ids": tt })) else { continue };
        let mut found = std::collections::HashMap::new();
        for t in v["titles"].as_array().into_iter().flatten() {
            if let Some(id) = t["id"].as_str() {
                found.insert(id.to_string(), t["primaryImage"]["url"].as_str().unwrap_or("").to_string());
            }
        }
        for (&n, id) in chunk.iter().zip(&tt) {
            out.push((n, found.remove(id).unwrap_or_default()));
        }
    }
    out
}

const CREDITS: &str = "query($id: ID!) { title(id: $id) { \
    cast: credits(first: 30, filter: {categories: [\"cast\"]}) { edges { node { name { id nameText { text } primaryImage { url } } ... on Cast { characters { name } } } } } \
    crew: credits(first: 12, filter: {categories: [\"director\", \"writer\"]}) { edges { node { category { id } name { id nameText { text } primaryImage { url } } } } } } }";

/// The cast with roles and photos, the directors and the writers, in IMDb's
/// billing order, named in Russian where Wikidata knows the person.
fn imdb_credits(agent: &ureq::Agent, id: &str, e: &mut Extras) {
    let Some(v) = imdb(agent, CREDITS, serde_json::json!({ "id": id })) else { return };
    let t = &v["title"];
    let person = |n: &serde_json::Value| {
        let name = &n["name"];
        let photo = name["primaryImage"]["url"].as_str().map(|u| imdb_image(u, 240)).unwrap_or_default();
        (name["id"].as_str().unwrap_or("").to_string(), name["nameText"]["text"].as_str().unwrap_or("").to_string(), photo)
    };
    let mut cast_ids = Vec::new();
    for edge in t["cast"]["edges"].as_array().into_iter().flatten() {
        let n = &edge["node"];
        let (nm, name, photo) = person(n);
        if name.is_empty() || e.cast.iter().any(|a| a.name == name) {
            continue;
        }
        let role = n["characters"].as_array().and_then(|c| c.first()).and_then(|c| c["name"].as_str()).unwrap_or("").to_string();
        cast_ids.push(nm);
        e.cast.push(Actor { name, role, photo });
    }
    let mut writers: Vec<String> = Vec::new();
    let (mut director_ids, mut writer_ids) = (Vec::new(), Vec::new());
    for edge in t["crew"]["edges"].as_array().into_iter().flatten() {
        let n = &edge["node"];
        let (nm, name, photo) = person(n);
        if name.is_empty() {
            continue;
        }
        match n["category"]["id"].as_str() {
            Some("director") if !e.directors.iter().any(|a| a.name == name) => {
                director_ids.push(nm);
                e.directors.push(Actor { name, role: "Режиссёр".into(), photo });
            }
            Some("writer") if !writers.contains(&name) => {
                writer_ids.push(nm);
                writers.push(name);
            }
            _ => {}
        }
    }
    // Russian names, one request for everyone.
    let all: Vec<String> = cast_ids.iter().chain(&director_ids).chain(&writer_ids).cloned().collect();
    let ru = russian_names(agent, &all);
    for (a, nm) in e.cast.iter_mut().zip(&cast_ids) {
        if let Some(n) = ru.get(nm) {
            a.name = n.clone();
        }
    }
    for (a, nm) in e.directors.iter_mut().zip(&director_ids) {
        if let Some(n) = ru.get(nm) {
            a.name = n.clone();
        }
    }
    for (w, nm) in writers.iter_mut().zip(&writer_ids) {
        if let Some(n) = ru.get(nm) {
            *w = n.clone();
        }
    }
    if !writers.is_empty() {
        e.writers = writers.join(", ");
    }
}

/// IMDb's person number («nm1741002») → the Russian name, from Wikidata.
fn russian_names(agent: &ureq::Agent, ids: &[String]) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let ids: Vec<&String> = ids.iter().filter(|i| i.len() > 2 && i.starts_with("nm") && i[2..].chars().all(|c| c.is_ascii_digit())).collect();
    if ids.is_empty() {
        return out;
    }
    let values = ids.iter().map(|i| format!("\"{i}\"")).collect::<Vec<_>>().join(" ");
    let query = format!("SELECT ?id ?l WHERE {{ VALUES ?id {{ {values} }} ?p wdt:P345 ?id. ?p rdfs:label ?l FILTER(lang(?l) = \"ru\") }}");
    if let Ok(mut r) = agent
        .get("https://query.wikidata.org/sparql")
        .query("query", &query)
        .header("User-Agent", UA)
        .header("Accept", "application/sparql-results+json")
        .call()
        && let Ok(v) = r.body_mut().read_json::<serde_json::Value>()
    {
        for b in v["results"]["bindings"].as_array().into_iter().flatten() {
            if let (Some(id), Some(l)) = (b["id"]["value"].as_str(), b["l"]["value"].as_str()) {
                out.insert(id.to_string(), l.to_string());
            }
        }
    }
    out
}

/// Wikidata's cast (when IMDb gives none): who plays whom, with a photo.
fn wikidata_cast(agent: &ureq::Agent, id: &str, e: &mut Extras) {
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
    fn imdb_pictures_scale() {
        assert_eq!(
            imdb_image("https://m.media-amazon.com/images/M/MV5Bx@._V1_.jpg", 240),
            "https://m.media-amazon.com/images/M/MV5Bx@._V1_QL80_UX240_.jpg"
        );
    }
}
