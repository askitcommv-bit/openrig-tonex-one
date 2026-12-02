//! [TONE3000](https://www.tone3000.com) for the editor: sign in (or sign up) in the browser,
//! pick or search captures, and download their files (NAM captures, IRs) to run in the PC
//! chain. Each user signs in with their own account; the app only carries a publishable key.
//!
//! Blocking calls: run them on a worker thread.

pub mod api;
pub mod crypto;
pub mod http;
pub mod oauth;

pub use api::{Client, Model, Page, Provenance, Tone, TokenStore};
pub use oauth::{Filter, Format, Tokens};

/// The API's base URL.
pub const API: &str = "https://www.tone3000.com/api/v1";

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The browser round trip was closed or refused.
    Canceled,
    /// The sign-in expired: sign in again.
    SignedOut,
    /// Couldn't reach TONE3000.
    Network(String),
    /// TONE3000 answered with an error status.
    Http(u16, String),
    Other(String),
}

impl Error {
    fn from_status(status: u16, body: &[u8]) -> Error {
        #[derive(serde::Deserialize)]
        struct E {
            error: Option<serde_json::Value>,
            error_description: Option<String>,
            message: Option<String>,
        }
        let detail = serde_json::from_slice::<E>(body)
            .ok()
            .and_then(|e| {
                e.error_description.or(e.message).or(e.error.map(|v| match v {
                    serde_json::Value::String(s) => s,
                    v => v.to_string(),
                }))
            })
            .unwrap_or_default();
        Error::Http(status, detail)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Canceled => write!(f, "canceled"),
            Error::SignedOut => write!(f, "signed out of TONE3000: sign in again"),
            Error::Network(e) => write!(f, "couldn't reach TONE3000: {e}"),
            Error::Http(403, d) => write!(f, "TONE3000 doesn't allow this for this app's key yet{}", if d.is_empty() { String::new() } else { format!(" ({d})") }),
            Error::Http(429, _) => write!(f, "TONE3000 asked to slow down: try again in a minute"),
            Error::Http(s, d) => write!(f, "TONE3000 answered {s}{}", if d.is_empty() { String::new() } else { format!(": {d}") }),
            Error::Other(e) => write!(f, "{e}"),
        }
    }
}
