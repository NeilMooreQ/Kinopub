//! The device login (OAuth 2 device flow): the app shows a short code, the
//! user enters it at kino.pub/device, the app gets a token pair. The access
//! token lives about a day; the refresh token renews it.
use serde::{Deserialize, Serialize};

/// The Kodi add-on's client (kodi.kino.pub, `resources/lib/auth.py`).
/// kino.pub may change it: then take the new one from the add-on.
pub(crate) const CLIENT_ID: &str = "xbmc";
pub(crate) const CLIENT_SECRET: &str = "cgg3gtifu46urtfp2zp1nqtba0k2ezxh";
pub(crate) const DEVICE_URL: &str = "https://api.srvkp.com/oauth2/device";
pub(crate) const TOKEN_URL: &str = "https://api.srvkp.com/oauth2/token";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires_at: u64,
}

impl Token {
    /// Renew a minute before it runs out.
    pub fn stale(&self) -> bool {
        now() + 60 >= self.expires_at
    }
}

/// What to show while logging in.
#[derive(Clone, Debug)]
pub struct DeviceCode {
    /// For the polls; not shown.
    pub(crate) code: String,
    /// What the user types, like «A1B2C3».
    pub user_code: String,
    /// Where they type it.
    pub verification_uri: String,
    /// Seconds between polls.
    pub interval: u64,
    /// Unix seconds when the code stops working.
    pub expires_at: u64,
}

/// A poll's answer.
#[derive(Debug)]
pub enum Poll {
    /// Not entered yet: poll again after `interval`.
    Pending,
    /// Logged in; the token is saved.
    Done,
}

/// The server's token answer.
#[derive(Deserialize)]
pub(crate) struct TokenReply {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

impl From<TokenReply> for Token {
    fn from(r: TokenReply) -> Self {
        Token { access: r.access_token, refresh: r.refresh_token, expires_at: now() + r.expires_in }
    }
}

#[derive(Deserialize)]
pub(crate) struct CodeReply {
    pub code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default = "five")]
    pub interval: u64,
    #[serde(default = "ten_minutes")]
    pub expires_in: u64,
}

fn five() -> u64 {
    5
}
fn ten_minutes() -> u64 {
    600
}

impl From<CodeReply> for DeviceCode {
    fn from(r: CodeReply) -> Self {
        DeviceCode {
            code: r.code,
            user_code: r.user_code,
            verification_uri: r.verification_uri,
            interval: r.interval.max(1),
            expires_at: now() + r.expires_in,
        }
    }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
