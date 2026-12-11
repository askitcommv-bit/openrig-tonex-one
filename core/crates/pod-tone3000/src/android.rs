//! Android: everything goes through openrig-core's platform calls (this crate's only use of
//! openrig-core, Android only), so an app needs no wiring:
//!
//! - HTTP: `openrig_core::platform::http` (Java's `HttpURLConnection`), redirects handed back so
//!   [`crate::http::get_as`] still decides where the token may go.
//! - The saved sign-in: sealed with an Android Keystore key named after the app's vault
//!   ([`crate::Vault::service`], `openrig_core::platform::vault`) in the app-private token file.
//!   When sealing fails, the sign-in lasts the session and nothing is written.
//! - The browser: `openrig_core::platform::open_url`. The sign-in comes back to the loopback
//!   listener as on desktop; an app whose manifest takes its own links sets
//!   [`crate::AppInfo::with_return_link`] (`openrig_core::platform::app_link`) so the page after
//!   signing in leads back into the app.

use crate::http::Response;
use openrig_core::platform::{http, vault};
use std::time::Duration;

/// Downloads are captures and IRs (a few MB at most); this only stops a runaway answer.
const MAX_BODY: usize = 64 * 1024 * 1024;

pub(crate) fn open_url(url: &str) {
    openrig_core::platform::open_url(url);
}

/// One request, redirects not followed. Blocks (worker threads only).
pub(crate) fn send(method: &str, url: &str, agent: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
    let mut req = http::HttpRequest::new(url)
        .user_agent(agent)
        .method(method, body.to_vec())
        .no_redirects()
        .timeouts(Duration::from_secs(10), Duration::from_secs(60))
        .max_bytes(MAX_BODY);
    for &(k, v) in headers {
        req = req.header(k, v);
    }
    let r = http::http_get(&req)?;
    Ok(Response { status: r.status, body: r.body, location: r.location })
}

pub(crate) fn seal(name: &str, data: &[u8]) -> Option<Vec<u8>> {
    vault::seal(name, data).ok()
}

pub(crate) fn open(name: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    vault::open(name, sealed).ok()
}
