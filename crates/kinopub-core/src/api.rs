//! The client: one blocking HTTPS agent, the token renewed before it runs
//! out (and once more on a 401), 429 waited out.
use crate::{
    Error, Result,
    auth::{self, CodeReply, DeviceCode, Poll, Token, TokenReply},
    model::*,
    store::TokenStore,
};
use serde::de::DeserializeOwned;
use std::{sync::Mutex, time::Duration};

const API: &str = "https://api.srvkp.com/v1";
/// The add-on sends a browser's; the API has been seen to refuse others.
const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/119.0.0.0 Safari/537.36";

/// The catalog's kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentType {
    Movie,
    Serial,
    TvShow,
    DocuMovie,
    DocuSerial,
    Concert,
    ThreeD,
    FourK,
}

impl ContentType {
    pub fn key(self) -> &'static str {
        match self {
            ContentType::Movie => "movie",
            ContentType::Serial => "serial",
            ContentType::TvShow => "tvshow",
            ContentType::DocuMovie => "documovie",
            ContentType::DocuSerial => "docuserial",
            ContentType::Concert => "concert",
            ContentType::ThreeD => "3d",
            ContentType::FourK => "4k",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "movie" | "movies" => ContentType::Movie,
            "serial" | "serials" => ContentType::Serial,
            "tvshow" => ContentType::TvShow,
            "documovie" => ContentType::DocuMovie,
            "docuserial" => ContentType::DocuSerial,
            "concert" => ContentType::Concert,
            "3d" => ContentType::ThreeD,
            "4k" => ContentType::FourK,
            _ => return None,
        })
    }
}

/// The catalog's ready-made lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    /// New on kino.pub.
    Fresh,
    /// Watched most right now.
    Hot,
    Popular,
}

impl Feed {
    fn path(self) -> &'static str {
        match self {
            Feed::Fresh => "items/fresh",
            Feed::Hot => "items/hot",
            Feed::Popular => "items/popular",
        }
    }
}

/// A relay to use instead of kino.pub itself: the same API under
/// `{base}/v1`, the person by nickname and key (the relay holds the login).
#[derive(Clone, Debug, PartialEq)]
pub struct Via {
    pub base: String,
    pub nick: String,
    pub key: String,
}

/// The name for the relay's header: percent-encoded (headers are ASCII;
/// «Лина» must arrive whole).
fn nick_header(nick: &str) -> String {
    nick.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_. ".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Where a request goes: kino.pub with the access token, or the relay.
enum To {
    Kinopub(String),
    Relay(Via),
}

impl To {
    fn url(&self, path: &str) -> String {
        match self {
            To::Kinopub(_) => format!("{API}/{path}"),
            To::Relay(v) => format!("{}/v1/{path}", v.base),
        }
    }

    fn sign<B>(&self, req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match self {
            To::Kinopub(t) => req.header("Authorization", format!("Bearer {t}")),
            To::Relay(v) => req.header("X-Nick", nick_header(&v.nick)).header("X-Key", &v.key),
        }
    }
}

pub struct Client {
    agent: ureq::Agent,
    token: Mutex<Option<Token>>,
    via: Mutex<Option<Via>>,
    store: Box<dyn TokenStore>,
    cache: Option<crate::cache::Cache>,
}

impl Client {
    /// A client with the token `store` keeps (if any).
    pub fn new(store: Box<dyn TokenStore>) -> Result<Self> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(USER_AGENT)
            .build()
            .into();
        let token = store.load()?;
        Ok(Self { agent, token: Mutex::new(token), via: Mutex::new(None), store, cache: None })
    }

    /// Keeps the answers in `dir`, for the `*_cached` reads.
    pub fn with_cache(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.cache = Some(crate::cache::Cache::new(dir));
        self
    }

    /// The kept answer to a GET, if any.
    pub fn cached<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Option<T> {
        let body = self.cache.as_ref()?.get(path, query)?;
        let v: serde_json::Value = serde_json::from_str(&body).ok()?;
        serde_json::from_value(v).ok()
    }

    pub fn logged_in(&self) -> bool {
        self.via.lock().unwrap().is_some() || self.token.lock().unwrap().is_some()
    }

    /// Through a relay (or, `None`, kino.pub itself with this device's own
    /// login again).
    pub fn set_via(&self, via: Option<Via>) {
        *self.via.lock().unwrap() = via;
    }

    pub fn via(&self) -> Option<Via> {
        self.via.lock().unwrap().clone()
    }

    /// Asks the relay who the nickname and key are: its answer
    /// (`{"name"}`), or why not.
    pub fn ping(&self, via: &Via) -> Result<serde_json::Value> {
        let mut resp = self
            .agent
            .get(format!("{}/ping", via.base))
            .header("X-Nick", nick_header(&via.nick))
            .header("X-Key", &via.key)
            .call()
            .map_err(|e| Error::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().map_err(|e| Error::Network(e.to_string()))?;
        match status {
            200 => serde_json::from_str(&body).map_err(|e| Error::Format(e.to_string())),
            s => Err(Error::Status(s, short(&body))),
        }
    }

    /// The household server's own calls (`me/sync`, `me/follows`): JSON
    /// posted when `body` is given; only through a relay.
    pub fn me(&self, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value> {
        let via = self.via().ok_or(Error::LoggedOut)?;
        let url = format!("{}/{path}", via.base);
        let resp = match body {
            Some(b) => self.agent.post(&url).header("X-Nick", nick_header(&via.nick)).header("X-Key", &via.key).send_json(b),
            None => self.agent.get(&url).header("X-Nick", nick_header(&via.nick)).header("X-Key", &via.key).call(),
        };
        let mut resp = resp.map_err(|e| Error::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(16 << 20).read_to_string().map_err(|e| Error::Network(e.to_string()))?;
        match status {
            200 => serde_json::from_str(&text).map_err(|e| Error::Format(e.to_string())),
            s => Err(Error::Status(s, short(&text))),
        }
    }

    /// The household server's rooms: a command for the stream `conn`.
    pub fn room(&self, path: &str, body: &serde_json::Value, conn: u64) -> Result<serde_json::Value> {
        let via = self.via().ok_or(Error::LoggedOut)?;
        let mut resp = self
            .agent
            .post(format!("{}/{path}", via.base))
            .header("X-Nick", nick_header(&via.nick))
            .header("X-Key", &via.key)
            .header("X-Conn", conn.to_string())
            .send_json(body)
            .map_err(|e| Error::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(|e| Error::Network(e.to_string()))?;
        match status {
            200 => Ok(serde_json::from_str(&text).unwrap_or_default()),
            s => Err(Error::Status(s, short(&text))),
        }
    }

    /// The household server's event stream (`/live`): lines as they come,
    /// for as long as it stays open (its own agent: no limit on the body;
    /// the server pings every 15 s, the app starts anew after 45 s of
    /// silence).
    pub fn live(&self) -> Result<Box<dyn std::io::BufRead + Send>> {
        let via = self.via().ok_or(Error::LoggedOut)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .user_agent(USER_AGENT)
            .build()
            .into();
        let resp = agent
            .get(format!("{}/live", via.base))
            .header("X-Nick", nick_header(&via.nick))
            .header("X-Key", &via.key)
            .call()
            .map_err(|e| Error::Network(e.to_string()))?;
        if resp.status().as_u16() != 200 {
            return Err(Error::Status(resp.status().as_u16(), String::new()));
        }
        Ok(Box::new(std::io::BufReader::new(resp.into_body().into_reader())))
    }

    // ---- login ----

    /// A code for the user to enter at `verification_uri`.
    pub fn start_login(&self) -> Result<DeviceCode> {
        let r: CodeReply = self.oauth(
            auth::DEVICE_URL,
            &[("grant_type", "device_code"), ("client_id", auth::CLIENT_ID), ("client_secret", auth::CLIENT_SECRET)],
        )?;
        Ok(r.into())
    }

    /// Whether the code was entered; call every `code.interval` seconds.
    pub fn poll_login(&self, code: &DeviceCode) -> Result<Poll> {
        if auth::now() > code.expires_at {
            return Err(Error::CodeExpired);
        }
        let r = self.oauth::<TokenReply>(
            auth::DEVICE_URL,
            &[
                ("grant_type", "device_token"),
                ("client_id", auth::CLIENT_ID),
                ("client_secret", auth::CLIENT_SECRET),
                ("code", &code.code),
            ],
        );
        match r {
            Ok(t) => {
                self.keep(t.into())?;
                Ok(Poll::Done)
            }
            Err(Error::Status(400, e)) if e == "authorization_pending" => Ok(Poll::Pending),
            Err(Error::Status(400, e)) if e == "code_expired" || e == "authorization_expired" => Err(Error::CodeExpired),
            Err(e) => Err(e),
        }
    }

    /// Names this device in kino.pub's device list.
    pub fn notify_device(&self, title: &str, hardware: &str, software: &str) -> Result<()> {
        self.post("device/notify", &[("title", title), ("hardware", hardware), ("software", software)]).map(drop)
    }

    /// Forgets the token here (the device stays in kino.pub's list).
    pub fn logout(&self) -> Result<()> {
        *self.token.lock().unwrap() = None;
        if let Some(c) = &self.cache {
            c.clear();
        }
        self.store.clear()
    }

    fn keep(&self, t: Token) -> Result<()> {
        self.store.save(&t)?;
        *self.token.lock().unwrap() = Some(t);
        Ok(())
    }

    /// A new access token from the refresh token. A refused refresh means
    /// the login is gone: the token is dropped.
    fn renew(&self) -> Result<String> {
        let refresh = self.token.lock().unwrap().as_ref().map(|t| t.refresh.clone()).ok_or(Error::LoggedOut)?;
        let r = self.oauth::<TokenReply>(
            auth::TOKEN_URL,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", auth::CLIENT_ID),
                ("client_secret", auth::CLIENT_SECRET),
            ],
        );
        match r {
            Ok(t) => {
                let access = t.access_token.clone();
                self.keep(t.into())?;
                Ok(access)
            }
            Err(Error::Status(400 | 401, _)) => {
                self.logout()?;
                Err(Error::LoggedOut)
            }
            Err(e) => Err(e),
        }
    }

    /// The access token, renewed when about to run out.
    fn access(&self) -> Result<String> {
        let t = self.token.lock().unwrap().clone().ok_or(Error::LoggedOut)?;
        if t.stale() { self.renew() } else { Ok(t.access) }
    }

    /// An OAuth form post; a 400's `error` comes back as Status(400, error).
    fn oauth<T: DeserializeOwned>(&self, url: &str, form: &[(&str, &str)]) -> Result<T> {
        for attempt in 0..3 {
            let mut resp =
                self.agent.post(url).send_form(form.iter().copied()).map_err(|e| Error::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            let body = resp.body_mut().read_to_string().map_err(|e| Error::Network(e.to_string()))?;
            match status {
                200 => return serde_json::from_str(&body).map_err(|e| Error::Format(format!("{e}: {}", short(&body)))),
                429 if attempt < 2 => std::thread::sleep(Duration::from_secs(3)),
                _ => {
                    let error = serde_json::from_str::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v["error"].as_str().map(str::to_string))
                        .unwrap_or_else(|| short(&body));
                    return Err(Error::Status(status, error));
                }
            }
        }
        unreachable!()
    }

    // ---- requests ----

    /// GET `path` (under /v1) with `query`, as JSON. The answer's own
    /// `status` must be 200.
    pub fn get_json(&self, path: &str, query: &[(&str, String)]) -> Result<serde_json::Value> {
        let keep = self.cache.as_ref().filter(|_| crate::cache::keepable(path)).map(|c| (c, query));
        self.send(path, keep, |agent, to| {
            to.sign(agent.get(to.url(path))).query_pairs(query.iter().map(|(k, v)| (*k, v.as_str()))).call()
        })
    }

    /// POST a form to `path`.
    pub fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<serde_json::Value> {
        self.send(path, None, |agent, to| to.sign(agent.post(to.url(path))).send_form(form.iter().copied()))
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let v = self.get_json(path, query)?;
        serde_json::from_value(v).map_err(|e| Error::Format(format!("{path}: {e}")))
    }

    fn send(
        &self,
        path: &str,
        keep: Option<(&crate::cache::Cache, &[(&str, String)])>,
        call: impl Fn(&ureq::Agent, &To) -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<serde_json::Value> {
        let via = self.via();
        let mut to = match &via {
            Some(v) => To::Relay(v.clone()),
            None => To::Kinopub(self.access()?),
        };
        let (mut renewed, mut waited) = (false, 0);
        loop {
            let mut resp = call(&self.agent, &to).map_err(|e| Error::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            let body = resp.body_mut().read_to_string().map_err(|e| Error::Network(e.to_string()))?;
            match status {
                // The relay: its key refused (no login of ours to renew).
                401 if via.is_some() => return Err(Error::Status(401, "relay key".into())),
                401 if !renewed => {
                    renewed = true;
                    to = To::Kinopub(self.renew()?);
                }
                401 => return Err(Error::LoggedOut),
                429 if waited < 3 => {
                    waited += 1;
                    std::thread::sleep(Duration::from_secs(3));
                }
                200 => {
                    let v: serde_json::Value =
                        serde_json::from_str(&body).map_err(|e| Error::Format(format!("{path}: {e}")))?;
                    return match v["status"].as_i64() {
                        Some(200) | None => {
                            if let Some((cache, query)) = keep {
                                cache.put(path, query, &body);
                            }
                            Ok(v)
                        }
                        Some(s) => Err(Error::Status(s as u16, short(&body))),
                    };
                }
                _ => return Err(Error::Status(status, short(&body))),
            }
        }
    }

    // ---- the catalog ----
    // Each list as (path, query), read from the network or from what was kept.

    fn user_req() -> (String, Vec<(&'static str, String)>) {
        ("user".into(), vec![])
    }
    pub fn user(&self) -> Result<User> {
        let (p, q) = Self::user_req();
        Ok(self.get::<UserReply>(&p, &q)?.user)
    }
    pub fn user_cached(&self) -> Option<User> {
        let (p, q) = Self::user_req();
        Some(self.cached::<UserReply>(&p, &q)?.user)
    }

    fn feed_req(feed: Feed, kind: ContentType, page: u32) -> (String, Vec<(&'static str, String)>) {
        (feed.path().into(), vec![("type", kind.key().into()), ("page", page.max(1).to_string())])
    }
    /// A ready-made list of one kind (the API wants the kind).
    pub fn feed(&self, feed: Feed, kind: ContentType, page: u32) -> Result<Page<Item>> {
        let (p, q) = Self::feed_req(feed, kind, page);
        self.get(&p, &q)
    }
    pub fn feed_cached(&self, feed: Feed, kind: ContentType, page: u32) -> Option<Page<Item>> {
        let (p, q) = Self::feed_req(feed, kind, page);
        self.cached(&p, &q)
    }

    /// Titles by name.
    pub fn search(&self, text: &str, kind: Option<ContentType>, page: u32) -> Result<Page<Item>> {
        let mut q = vec![("q", text.to_string()), ("page", page.max(1).to_string()), ("field", "title".into())];
        if let Some(k) = kind {
            q.push(("type", k.key().into()));
        }
        self.get("items/search", &q)
    }

    /// One title with its videos or seasons and episodes, stream links included.
    pub fn item(&self, id: i64) -> Result<Item> {
        Ok(self.get::<ItemReply>(&format!("items/{id}"), &[])?.item)
    }
    /// The title as kept: its stream links may have expired.
    pub fn item_cached(&self, id: i64) -> Option<Item> {
        Some(self.cached::<ItemReply>(&format!("items/{id}"), &[])?.item)
    }

    fn serials_req() -> (String, Vec<(&'static str, String)>) {
        ("watching/serials".into(), vec![("subscribed", "1".into())])
    }
    /// Series with new episodes the user follows.
    pub fn watching_serials(&self) -> Result<Vec<Item>> {
        let (p, q) = Self::serials_req();
        Ok(self.get::<Page<Item>>(&p, &q)?.items)
    }
    pub fn watching_serials_cached(&self) -> Option<Vec<Item>> {
        let (p, q) = Self::serials_req();
        Some(self.cached::<Page<Item>>(&p, &q)?.items)
    }

    /// Movies started and not finished.
    pub fn watching_movies(&self) -> Result<Vec<Item>> {
        Ok(self.get::<Page<Item>>("watching/movies", &[])?.items)
    }
    pub fn watching_movies_cached(&self) -> Option<Vec<Item>> {
        Some(self.cached::<Page<Item>>("watching/movies", &[])?.items)
    }

    /// Remembers where playback stopped: `video` is the video's or
    /// episode's number, `season` the season's (series only).
    pub fn mark_time(&self, id: i64, video: i32, season: Option<i32>, seconds: i64) -> Result<()> {
        let mut q = vec![("id", id.to_string()), ("video", video.to_string()), ("time", seconds.to_string())];
        if let Some(s) = season {
            q.push(("season", s.to_string()));
        }
        self.get_json("watching/marktime", &q).map(drop)
    }

    /// Marks a video watched or not.
    pub fn toggle_watched(&self, id: i64, video: i32, season: Option<i32>) -> Result<()> {
        let mut q = vec![("id", id.to_string()), ("video", video.to_string())];
        if let Some(s) = season {
            q.push(("season", s.to_string()));
        }
        self.get_json("watching/toggle", &q).map(drop)
    }

    pub fn genres(&self, kind: ContentType) -> Result<Vec<Named>> {
        Ok(self.get::<Page<Named>>("genres", &[("type", kind.key().into())])?.items)
    }

    pub fn bookmark_folders(&self) -> Result<Vec<Folder>> {
        Ok(self.get::<Page<Folder>>("bookmarks", &[])?.items)
    }
    pub fn bookmark_folders_cached(&self) -> Option<Vec<Folder>> {
        Some(self.cached::<Page<Folder>>("bookmarks", &[])?.items)
    }

    pub fn bookmarks(&self, folder: i64, page: u32) -> Result<Page<Item>> {
        self.get(&format!("bookmarks/{folder}"), &[("page", page.max(1).to_string())])
    }
    pub fn bookmarks_cached(&self, folder: i64, page: u32) -> Option<Page<Item>> {
        self.cached(&format!("bookmarks/{folder}"), &[("page", page.max(1).to_string())])
    }

    pub fn collections(&self, page: u32) -> Result<Page<Collection>> {
        self.get("collections/index", &[("page", page.max(1).to_string()), ("sort", "-updated".into())])
    }
}

#[derive(serde::Deserialize)]
struct UserReply {
    user: User,
}

#[derive(serde::Deserialize)]
struct ItemReply {
    item: Item,
}

/// The start of a body, for an error.
fn short(body: &str) -> String {
    body.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_go_as_ascii() {
        assert_eq!(super::nick_header("Mom 2"), "Mom 2");
        assert_eq!(super::nick_header("Ли+"), "%D0%9B%D0%B8%2B");
    }

    #[test]
    fn kinds_round_trip() {
        for k in [ContentType::Movie, ContentType::Serial, ContentType::FourK, ContentType::ThreeD] {
            assert_eq!(ContentType::parse(k.key()), Some(k));
        }
    }
}
