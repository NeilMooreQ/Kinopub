//! What kino.pub lacks (or gets wrong), by the title's IMDb number: IMDb's
//! own credits (who plays whom, with photos; directors and writers),
//! Russian names from Wikidata by the people's IMDb numbers; Cinemeta
//! (Stremio's public catalog) for the name's logo, a large background and
//! awards. Wikidata's cast is the fallback when IMDb says nothing.
//!
//! With a TMDB key (the household server's only): the Russian logo and
//! poster, the series' state and next episode with its date, the episodes'
//! Russian names, plots and stills, the cast when IMDb has none, and TMDB's
//! recommendations (as IMDb numbers). This product uses the TMDB API but is
//! not endorsed or certified by TMDB.
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    /// TMDB: the Russian poster, if there is one.
    pub poster: String,
    /// TMDB: a series' state («Выходит», «Завершён»…).
    pub status: String,
    /// TMDB: the next episode out, if announced.
    pub next: Option<NextEpisode>,
    /// TMDB: the episodes' Russian names, plots and stills.
    pub episodes: Vec<EpisodeInfo>,
    /// TMDB: titles it recommends, by IMDb number.
    pub similar: Vec<i64>,
    /// When gathered (unix s).
    pub fetched: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Actor {
    pub name: String,
    pub role: String,
    pub photo: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NextEpisode {
    pub season: i32,
    pub number: i32,
    /// «2026-12-12».
    pub date: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EpisodeInfo {
    pub season: i32,
    pub number: i32,
    pub title: String,
    pub plot: String,
    pub still: String,
    pub date: String,
}

/// «tt0816692».
pub fn imdb_id(n: i64) -> String {
    if n < 10_000_000 { format!("tt{n:07}") } else { format!("tt{n}") }
}

const UA: &str = "KinopubDesktop/0.6 (personal app)";

fn agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(secs))).build().into()
}

/// Everything known about a title (blocking: several services, seconds).
pub fn gather(imdb: i64, series: bool, tmdb_token: Option<&str>) -> Extras {
    let id = imdb_id(imdb);
    let agent = agent(15);
    let mut e = Extras { fetched: crate::library::now(), ..Default::default() };
    // Cinemeta: the logo, the background, awards, writers.
    let kind = if series { "series" } else { "movie" };
    if let Ok(mut r) = agent.get(format!("https://v3-cinemeta.strem.io/meta/{kind}/{id}.json")).header("User-Agent", UA).call()
        && let Ok(v) = r.body_mut().read_json::<Value>()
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
    if let Some(token) = tmdb_token.filter(|t| !t.is_empty()) {
        tmdb(&agent, token, &id, series, &mut e);
    }
    e
}

/// IMDb's GraphQL (what imdb.com itself asks).
pub fn imdb(agent: &ureq::Agent, query: &str, variables: Value) -> Option<Value> {
    let body = serde_json::json!({ "query": query, "variables": variables });
    let mut r = agent
        .post("https://caching.graphql.imdb.com/")
        .header("User-Agent", UA)
        .header("content-type", "application/json")
        .header("x-imdb-client-name", "imdb-web-next-localized")
        .send_json(&body)
        .ok()?;
    r.body_mut().read_json::<Value>().ok().map(|mut v| v["data"].take())
}

/// An IMDb picture `width` px wide (Amazon's image server scales it).
/// The household server's extras without a key (`{base}/extras/…`): TMDB
/// with its token, gathered once for everyone.
pub fn from_server(base: &str, path: &str) -> Option<Value> {
    let mut resp = agent(20).get(format!("{}/{path}", base.trim_end_matches('/'))).call().ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let text = resp.body_mut().with_config().limit(16 << 20).read_to_string().ok()?;
    serde_json::from_str(&text).ok()
}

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
    let agent = agent(10);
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
    let person = |n: &Value| {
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
        && let Ok(v) = r.body_mut().read_json::<Value>()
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
        && let Ok(v) = r.body_mut().read_json::<Value>()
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

// ---------------- TMDB ----------------

fn tmdb_get(agent: &ureq::Agent, token: &str, path: &str, query: &[(&str, &str)]) -> Option<Value> {
    let mut r = agent
        .get(format!("https://api.themoviedb.org/3/{path}"))
        .header("Authorization", format!("Bearer {token}"))
        .header("accept", "application/json")
        .query_pairs(query.iter().copied())
        .call()
        .ok()?;
    r.body_mut().with_config().limit(8 << 20).read_json::<Value>().ok()
}

/// A TMDB picture's url at a size («w500», «original»).
fn tmdb_image(path: &str, size: &str) -> String {
    if path.is_empty() { String::new() } else { format!("https://image.tmdb.org/t/p/{size}{path}") }
}

/// The best of TMDB's pictures in a language («ru», «en»; "" for none).
fn pick(list: &Value, lang: &str) -> Option<String> {
    list.as_array()?
        .iter()
        .filter(|i| i["iso_639_1"].as_str().unwrap_or("") == lang)
        .max_by(|a, b| a["vote_average"].as_f64().unwrap_or(0.).total_cmp(&b["vote_average"].as_f64().unwrap_or(0.)))
        .and_then(|i| i["file_path"].as_str())
        .map(str::to_string)
}

/// `f` for each of `items`, six at a time, answers in the items' order.
fn side_by_side<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut out = Vec::with_capacity(items.len());
    for group in items.chunks(6) {
        std::thread::scope(|s| {
            let jobs: Vec<_> = group.iter().map(|t| s.spawn(|| f(t))).collect();
            out.extend(jobs.into_iter().filter_map(|j| j.join().ok()));
        });
    }
    out
}

fn tmdb(agent: &ureq::Agent, token: &str, imdb: &str, series: bool, e: &mut Extras) {
    let Some(found) = tmdb_get(agent, token, &format!("find/{imdb}"), &[("external_source", "imdb_id")]) else { return };
    let first = |k: &str| found[k].as_array().and_then(|a| a.first()).and_then(|t| t["id"].as_i64());
    let (kind, id) = match (series, first("tv_results"), first("movie_results")) {
        (true, Some(id), _) | (false, Some(id), None) => ("tv", id),
        (_, _, Some(id)) => ("movie", id),
        _ => return,
    };
    let Some(d) = tmdb_get(
        agent,
        token,
        &format!("{kind}/{id}"),
        &[("language", "ru-RU"), ("append_to_response", "images,credits,recommendations"), ("include_image_language", "ru,en,null")],
    ) else {
        return;
    };
    let images = &d["images"];
    // The name in Russian over the picture when TMDB has it; else the one
    // found already (Cinemeta's), else TMDB's English one.
    if let Some(p) = pick(&images["logos"], "ru") {
        e.logo = tmdb_image(&p, "w500");
    } else if e.logo.is_empty()
        && let Some(p) = pick(&images["logos"], "en")
    {
        e.logo = tmdb_image(&p, "w500");
    }
    if e.background.is_empty()
        && let Some(p) = pick(&images["backdrops"], "").or_else(|| d["backdrop_path"].as_str().map(str::to_string))
    {
        e.background = tmdb_image(&p, "w1280");
    }
    if let Some(p) = pick(&images["posters"], "ru") {
        e.poster = tmdb_image(&p, "w500");
    }
    if e.cast.is_empty() {
        for c in d["credits"]["cast"].as_array().into_iter().flatten().take(20) {
            e.cast.push(Actor {
                name: c["name"].as_str().unwrap_or("").to_string(),
                role: c["character"].as_str().unwrap_or("").to_string(),
                photo: tmdb_image(c["profile_path"].as_str().unwrap_or(""), "w185"),
            });
        }
    }
    if kind == "tv" {
        e.status = match d["status"].as_str().unwrap_or("") {
            "Returning Series" => "Выходит",
            "Ended" => "Завершён",
            "Canceled" => "Закрыт",
            "In Production" | "Planned" => "Снимается",
            _ => "",
        }
        .to_string();
        let n = &d["next_episode_to_air"];
        if n.is_object() {
            e.next = Some(NextEpisode {
                season: n["season_number"].as_i64().unwrap_or(0) as i32,
                number: n["episode_number"].as_i64().unwrap_or(0) as i32,
                date: n["air_date"].as_str().unwrap_or("").to_string(),
                title: n["name"].as_str().unwrap_or("").to_string(),
            });
        }
        let seasons: Vec<i64> = d["seasons"].as_array().into_iter().flatten().filter_map(|s| s["season_number"].as_i64()).filter(|n| *n > 0).take(40).collect();
        let answers = side_by_side(&seasons, |s| tmdb_get(agent, token, &format!("tv/{id}/season/{s}"), &[("language", "ru-RU")]));
        for (s, sv) in seasons.into_iter().zip(answers) {
            let Some(sv) = sv else { continue };
            for ep in sv["episodes"].as_array().into_iter().flatten() {
                e.episodes.push(EpisodeInfo {
                    season: s as i32,
                    number: ep["episode_number"].as_i64().unwrap_or(0) as i32,
                    title: ep["name"].as_str().unwrap_or("").to_string(),
                    plot: ep["overview"].as_str().unwrap_or("").to_string(),
                    still: tmdb_image(ep["still_path"].as_str().unwrap_or(""), "w300"),
                    date: ep["air_date"].as_str().unwrap_or("").to_string(),
                });
            }
        }
    }
    // Recommendations by IMDb number (to be found in kino.pub's catalog).
    let recs: Vec<(i64, String)> = d["recommendations"]["results"]
        .as_array()
        .into_iter()
        .flatten()
        .take(12)
        .filter_map(|r| Some((r["id"].as_i64()?, r["media_type"].as_str().unwrap_or(kind).to_string())))
        .collect();
    let ids = side_by_side(&recs, |(rid, rkind)| tmdb_get(agent, token, &format!("{rkind}/{rid}/external_ids"), &[]));
    e.similar.extend(ids.into_iter().flatten().filter_map(|v| v["imdb_id"].as_str().and_then(|s| s.strip_prefix("tt")).and_then(|s| s.parse::<i64>().ok())));
}

/// A TMDB episode name that says nothing («Эпизод 3», «Episode 3»).
pub fn plain_episode_name(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    n.is_empty() || ["эпизод", "серия", "episode"].iter().any(|w| n.strip_prefix(w).is_some_and(|rest| rest.trim().chars().all(|c| c.is_ascii_digit())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_keeps_the_order() {
        let items: Vec<u32> = (0..20).collect();
        assert_eq!(side_by_side(&items, |n| n * 2), items.iter().map(|n| n * 2).collect::<Vec<_>>());
    }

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

    #[test]
    fn tmdb_pictures_by_language() {
        let list = serde_json::json!([
            {"iso_639_1": "en", "file_path": "/en.png", "vote_average": 5.0},
            {"iso_639_1": "ru", "file_path": "/ru1.png", "vote_average": 3.0},
            {"iso_639_1": "ru", "file_path": "/ru2.png", "vote_average": 4.0},
            {"iso_639_1": null, "file_path": "/none.png", "vote_average": 1.0}
        ]);
        assert_eq!(pick(&list, "ru").as_deref(), Some("/ru2.png"));
        assert_eq!(pick(&list, "").as_deref(), Some("/none.png"));
        assert_eq!(tmdb_image("/x.jpg", "w300"), "https://image.tmdb.org/t/p/w300/x.jpg");
        assert!(plain_episode_name("Эпизод 3") && plain_episode_name("Episode 12") && !plain_episode_name("Пилот"));
    }
}
