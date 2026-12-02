//! kino.pub without a UI: the device login, the token kept in Windows'
//! Credential Manager (macOS: the login keychain), the API (api.srvkp.com/v1) and its models.
//!
//! The protocol follows the Kodi add-on kodi.kino.pub (BSD-3-Clause), whose
//! client id this app uses too. Calls block: run them off the UI thread.

pub mod api;
pub mod auth;
pub mod cache;
pub mod extras;
pub mod library;
pub mod model;
pub mod release;
pub mod store;
pub mod sync;
pub mod trace;

pub use api::{Client, ContentType, Feed, Via};

/// Where the app keeps its things: %LOCALAPPDATA%\Kinopub on Windows,
/// ~/Library/Application Support/Kinopub on macOS (the temp folder when
/// neither is known).
pub fn data_dir() -> std::path::PathBuf {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support"));
    #[cfg(not(target_os = "macos"))]
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    base.unwrap_or_else(std::env::temp_dir).join("Kinopub")
}
pub use auth::{DeviceCode, Poll, Token};
pub use model::*;

/// What can go wrong talking to kino.pub.
#[derive(Debug)]
pub enum Error {
    /// No connection, a timeout, TLS.
    Network(String),
    /// The server answered with an error status (and its text).
    Status(u16, String),
    /// Not logged in, or the login was revoked: log in again.
    LoggedOut,
    /// The login code ran out before it was entered.
    CodeExpired,
    /// An answer that is not what the API should send.
    Format(String),
    /// The token could not be read or saved.
    Store(String),
    /// The library on this computer (SQLite) refused.
    Library(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Network(e) => write!(f, "network: {e}"),
            // The own relay's words (`Via`).
            Error::Status(503, text) if text.contains("server_logged_out") => write!(f, "сервер не вошёл в kino.pub"),
            Error::Status(401, text) if text == "relay key" => write!(f, "сервер не принял ключ (Ctrl+Shift+K)"),
            Error::Status(code, text) => write!(f, "kino.pub answered {code}: {text}"),
            Error::LoggedOut => write!(f, "not logged in"),
            Error::CodeExpired => write!(f, "the login code expired"),
            Error::Format(e) => write!(f, "unexpected answer: {e}"),
            Error::Store(e) => write!(f, "token store: {e}"),
            Error::Library(e) => write!(f, "library: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
