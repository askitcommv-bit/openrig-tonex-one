//! HTTP on Android, through Java's `HttpURLConnection` (helper `fun.askit.openrig.core.OpenRigHttp`):
//! the system's TLS, certificate store and proxy, and no new crates.
//!
//! Android only. Desktop keeps its own paths (WinHTTP on Windows, `curl` on macOS and Linux) in
//! `support` and `updater`.
//!
//! - [`http_get`]: one request (GET, or any method with a body: [`HttpRequest::post`]), the whole
//!   body in memory (capped at [`HttpRequest::max_bytes`]).
//! - [`download_to_file`]: streams a body to a file with progress and cancel, on the calling
//!   thread; [`Download`] runs one on its own thread for a UI to poll.
//!
//! Both block: call them from a worker thread, never the UI thread. Redirects are followed (up to
//! 10), across hosts, but never from `https` down to `http`, and an `Authorization` header is never
//! sent on to another host. [`HttpRequest::no_redirects`] hands a redirect back instead (status 3xx,
//! [`HttpResponse::location`]), for a caller that follows them itself. A status that isn't 2xx is
//! not an error for [`http_get`] (the caller reads [`HttpResponse::status`]); [`download_to_file`]
//! fails on it, since there's no file to keep.

use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What [`download_to_file`] returns when it was cancelled.
pub const CANCELLED: &str = "cancelled";

/// One request: a GET unless [`method`](HttpRequest::method) says otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// `GET`, `POST`, … ([`download_to_file`] always GETs).
    pub method: String,
    pub url: String,
    /// Extra request headers, sent as given (`("Accept", "application/json")`).
    pub headers: Vec<(String, String)>,
    /// `User-Agent`; empty leaves Java's default.
    pub user_agent: String,
    pub connect_timeout: Duration,
    /// Longest wait for the next bytes (not for the whole body).
    pub read_timeout: Duration,
    /// [`http_get`] fails beyond this many body bytes. [`download_to_file`] ignores it.
    pub max_bytes: usize,
    /// The request body (sent when not empty; set `Content-Type` in [`headers`](HttpRequest::headers)).
    pub body: Vec<u8>,
    /// Follow redirects here (the default), or hand them back ([`HttpResponse::location`]).
    pub follow_redirects: bool,
}

impl HttpRequest {
    /// `url` with 10 s to connect, 20 s between reads and an 8 MB body cap.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            method: "GET".into(),
            url: url.into(),
            headers: Vec::new(),
            user_agent: String::new(),
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(20),
            max_bytes: 8 * 1024 * 1024,
            body: Vec::new(),
            follow_redirects: true,
        }
    }

    /// `method` (`"POST"`, `"PUT"`, …) with `body`.
    pub fn method(mut self, method: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        self.method = method.into();
        self.body = body.into();
        self
    }

    /// A POST of `body`.
    pub fn post(self, body: impl Into<Vec<u8>>) -> Self {
        self.method("POST", body)
    }

    /// Hands a redirect back as the answer (status 3xx with [`HttpResponse::location`]) instead
    /// of following it.
    pub fn no_redirects(mut self) -> Self {
        self.follow_redirects = false;
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = ua.into();
        self
    }

    pub fn timeouts(mut self, connect: Duration, read: Duration) -> Self {
        self.connect_timeout = connect;
        self.read_timeout = read;
        self
    }

    pub fn max_bytes(mut self, n: usize) -> Self {
        self.max_bytes = n;
        self
    }
}

/// The answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    /// The body ([`http_get`]; the error body for a 4xx / 5xx). Empty for [`download_to_file`].
    pub body: Vec<u8>,
    /// The URL that answered, after redirects.
    pub final_url: String,
    pub content_type: Option<String>,
    /// The `Location` header of a redirect handed back ([`HttpRequest::no_redirects`]).
    pub location: Option<String>,
}

/// How far a download is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub received: u64,
    /// The size the server announced, if it did.
    pub total: Option<u64>,
}

impl DownloadProgress {
    /// 0.0 ..= 1.0, or `None` without a known size.
    pub fn fraction(&self) -> Option<f32> {
        self.total.filter(|&t| t > 0).map(|t| (self.received as f64 / t as f64).clamp(0.0, 1.0) as f32)
    }
}

/// Sends `req` (a GET unless [`HttpRequest::method`] says otherwise). Blocks; call from a worker
/// thread.
pub fn http_get(req: &HttpRequest) -> Result<HttpResponse, String> {
    crate::android::http::get(req)
}

/// GETs `req.url` into `dest`, calling `progress` as bytes arrive (on this thread). The body goes
/// to `dest` + `.part` and is renamed to `dest` only when complete, so `dest` never holds half a
/// file. Set `cancel` from any thread to stop; the call then returns `Err(CANCELLED)`. Fails on a
/// status that isn't 2xx. Blocks; call from a worker thread.
pub fn download_to_file(
    req: &HttpRequest,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<HttpResponse, String> {
    crate::android::http::download(req, dest, cancel, progress)
}

/// Where a [`Download`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadState {
    Running,
    Done(HttpResponse),
    Failed(String),
    Cancelled,
}

struct Shared {
    progress: Mutex<DownloadProgress>,
    state: Mutex<DownloadState>,
    cancel: AtomicBool,
}

/// A [`download_to_file`] on its own thread, for a UI to poll each frame.
///
/// ```ignore
/// let dl = Download::start(HttpRequest::new(url).user_agent(ua), dest, Some(ctx.clone()));
/// // each frame:
/// let p = dl.progress();            // bytes so far / total
/// match dl.state() { DownloadState::Done(_) => install(), DownloadState::Failed(e) => show(e), _ => {} }
/// // Cancel button:
/// dl.cancel();
/// ```
#[derive(Clone)]
pub struct Download {
    shared: Arc<Shared>,
}

impl Download {
    /// Starts downloading `req` to `dest`. With `repaint`, the UI is woken as progress comes in
    /// (at most every 100 ms) and when it ends.
    pub fn start(req: HttpRequest, dest: PathBuf, repaint: Option<egui::Context>) -> Self {
        let shared = Arc::new(Shared {
            progress: Mutex::new(DownloadProgress::default()),
            state: Mutex::new(DownloadState::Running),
            cancel: AtomicBool::new(false),
        });
        let s = shared.clone();
        let spawned = std::thread::Builder::new().name("openrig-download".into()).spawn(move || {
            let mut last_wake = std::time::Instant::now();
            let result = download_to_file(&req, &dest, &s.cancel, &mut |p| {
                *s.progress.lock().unwrap_or_else(|e| e.into_inner()) = p;
                if let Some(ctx) = &repaint {
                    if last_wake.elapsed() >= Duration::from_millis(100) {
                        last_wake = std::time::Instant::now();
                        ctx.request_repaint();
                    }
                }
            });
            let state = match result {
                Ok(resp) => DownloadState::Done(resp),
                Err(_) if s.cancel.load(Ordering::Relaxed) => DownloadState::Cancelled,
                Err(e) => DownloadState::Failed(e),
            };
            *s.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
        });
        if let Err(e) = spawned {
            *shared.state.lock().unwrap_or_else(|e| e.into_inner()) = DownloadState::Failed(format!("can't start the download: {e}"));
        }
        Self { shared }
    }

    pub fn progress(&self) -> DownloadProgress {
        *self.shared.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> DownloadState {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn is_finished(&self) -> bool {
        !matches!(self.state(), DownloadState::Running)
    }

    /// Stops the download (the partial file is removed). Returns at once.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}
