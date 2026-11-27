//! What the API returns. kino.pub is loose with types (a number may come as
//! a string, a list as null), so every field has a default and numbers are
//! read from either form.
use serde::{Deserialize, Deserializer};

/// A number sent as a number, a string, or null.
fn num<'de, D: Deserializer<'de>, T: std::str::FromStr + Default + TryFrom<i64>>(d: D) -> Result<T, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_i64().and_then(|n| T::try_from(n).ok()).unwrap_or_default(),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or_default(),
        _ => T::default(),
    })
}

/// A decimal sent as a number, a string, or null.
fn float<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_f64().map(|n| n as f32),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

/// A list that may come as null.
fn list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

/// A string that may come as null or a number.
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => s,
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Named {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "text")]
    pub title: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Posters {
    #[serde(deserialize_with = "text")]
    pub small: String,
    #[serde(deserialize_with = "text")]
    pub medium: String,
    #[serde(deserialize_with = "text")]
    pub big: String,
    /// Landscape, for a banner (not every item has one).
    #[serde(deserialize_with = "text")]
    pub wide: String,
}

/// Where the viewer stopped: status −1 not started, 0 started, 1 watched.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Watching {
    #[serde(deserialize_with = "num")]
    pub status: i32,
    /// Seconds.
    #[serde(deserialize_with = "num")]
    pub time: i64,
}

/// One quality of a video, with its stream links.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct File {
    /// «1080p», «4K»…
    #[serde(deserialize_with = "text")]
    pub quality: String,
    #[serde(deserialize_with = "num")]
    pub w: i32,
    #[serde(deserialize_with = "num")]
    pub h: i32,
    #[serde(deserialize_with = "text")]
    pub codec: String,
    pub url: Urls,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Urls {
    #[serde(deserialize_with = "text")]
    pub http: String,
    #[serde(deserialize_with = "text")]
    pub hls: String,
    #[serde(deserialize_with = "text")]
    pub hls2: String,
    /// One stream with every quality and audio track.
    #[serde(deserialize_with = "text")]
    pub hls4: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Audio {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "num")]
    pub index: i32,
    #[serde(deserialize_with = "text")]
    pub codec: String,
    #[serde(deserialize_with = "num")]
    pub channels: i32,
    #[serde(deserialize_with = "text")]
    pub lang: String,
    /// Dubbing, voice-over…
    #[serde(rename = "type")]
    pub kind: Option<Named>,
    /// The studio.
    pub author: Option<Named>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Subtitle {
    #[serde(deserialize_with = "text")]
    pub lang: String,
    pub forced: bool,
    pub embed: bool,
    #[serde(deserialize_with = "text")]
    pub url: String,
}

/// A movie's video or a series' episode.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Video {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "num")]
    pub number: i32,
    #[serde(deserialize_with = "text")]
    pub title: String,
    #[serde(deserialize_with = "text")]
    pub thumbnail: String,
    /// Seconds.
    #[serde(deserialize_with = "num")]
    pub duration: i64,
    /// Watched times (0: not yet).
    #[serde(deserialize_with = "num")]
    pub watched: i32,
    pub watching: Watching,
    #[serde(deserialize_with = "list")]
    pub files: Vec<File>,
    #[serde(deserialize_with = "list")]
    pub audios: Vec<Audio>,
    #[serde(deserialize_with = "list")]
    pub subtitles: Vec<Subtitle>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Season {
    #[serde(deserialize_with = "num")]
    pub number: i32,
    #[serde(deserialize_with = "text")]
    pub title: String,
    pub watching: Watching,
    #[serde(deserialize_with = "list")]
    pub episodes: Vec<Video>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Duration {
    /// Seconds: a movie's length, a series' typical episode.
    #[serde(deserialize_with = "num")]
    pub average: i64,
    #[serde(deserialize_with = "num")]
    pub total: i64,
}

/// A title: a movie, a series, a concert…
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Item {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "text")]
    pub title: String,
    /// movie, serial, docuserial, tvshow, concert, documovie, 3d, 4k.
    #[serde(rename = "type", deserialize_with = "text")]
    pub kind: String,
    #[serde(deserialize_with = "num")]
    pub year: i32,
    #[serde(deserialize_with = "text")]
    pub plot: String,
    #[serde(deserialize_with = "text")]
    pub cast: String,
    #[serde(deserialize_with = "text")]
    pub director: String,
    #[serde(deserialize_with = "list")]
    pub genres: Vec<Named>,
    #[serde(deserialize_with = "list")]
    pub countries: Vec<Named>,
    pub posters: Posters,
    /// IMDb's number («tt0816692» is 816692; 0: none).
    #[serde(deserialize_with = "num")]
    pub imdb: i64,
    #[serde(deserialize_with = "float")]
    pub imdb_rating: Option<f32>,
    #[serde(deserialize_with = "float")]
    pub kinopoisk_rating: Option<f32>,
    /// kino.pub's own votes.
    #[serde(deserialize_with = "num")]
    pub rating: i32,
    #[serde(deserialize_with = "num")]
    pub quality: i32,
    pub duration: Duration,
    /// The series has ended.
    pub finished: bool,
    pub subscribed: bool,
    pub in_watchlist: bool,
    /// For a series: unwatched episodes (in «watching» lists).
    #[serde(deserialize_with = "num")]
    pub new: i32,
    /// A movie's parts (usually one).
    #[serde(deserialize_with = "list")]
    pub videos: Vec<Video>,
    #[serde(deserialize_with = "list")]
    pub seasons: Vec<Season>,
}

impl Item {
    pub fn is_series(&self) -> bool {
        !self.seasons.is_empty() || matches!(self.kind.as_str(), "serial" | "docuserial" | "tvshow")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Pagination {
    #[serde(deserialize_with = "num")]
    pub total: i32,
    #[serde(deserialize_with = "num")]
    pub current: i32,
    #[serde(deserialize_with = "num")]
    pub perpage: i32,
    #[serde(deserialize_with = "num")]
    pub total_items: i32,
}

/// A page of a list.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, bound(deserialize = "T: Deserialize<'de> + Default"))]
pub struct Page<T> {
    #[serde(deserialize_with = "list")]
    pub items: Vec<T>,
    pub pagination: Pagination,
}

impl<T> Page<T> {
    pub fn has_more(&self) -> bool {
        self.pagination.current < self.pagination.total
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Subscription {
    pub active: bool,
    /// Unix seconds.
    #[serde(deserialize_with = "num")]
    pub end_time: i64,
    #[serde(deserialize_with = "float")]
    pub days: Option<f32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct User {
    #[serde(deserialize_with = "text")]
    pub username: String,
    pub subscription: Subscription,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Folder {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "text")]
    pub title: String,
    #[serde(deserialize_with = "num")]
    pub count: i32,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Collection {
    #[serde(deserialize_with = "num")]
    pub id: i64,
    #[serde(deserialize_with = "text")]
    pub title: String,
    pub posters: Posters,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loose_types_read() {
        let j = r#"{"id":"42","title":"Тест","type":"serial","year":2021,"imdb_rating":"7.9",
            "kinopoisk_rating":null,"genres":null,"posters":{"small":"s","medium":"m","big":"b"},
            "seasons":[{"number":1,"episodes":[{"id":7,"number":"1","duration":"2700",
            "watching":{"status":0,"time":"300"},"files":[{"quality":"1080p","w":1920,"h":1080,
            "url":{"hls4":"https://x/1.m3u8"}}]}]}],"unknown":{"a":1}}"#;
        let i: Item = serde_json::from_str(j).unwrap();
        assert_eq!(i.id, 42);
        assert_eq!(i.imdb_rating, Some(7.9));
        assert!(i.kinopoisk_rating.is_none() && i.genres.is_empty() && i.is_series());
        let e = &i.seasons[0].episodes[0];
        assert_eq!((e.number, e.duration, e.watching.time), (1, 2700, 300));
        assert_eq!(e.files[0].url.hls4, "https://x/1.m3u8");
    }

    #[test]
    fn pages_know_the_rest() {
        let p: Page<Item> = serde_json::from_str(r#"{"items":[{"id":1}],"pagination":{"total":3,"current":1}}"#).unwrap();
        assert!(p.has_more() && p.items.len() == 1);
    }
}
