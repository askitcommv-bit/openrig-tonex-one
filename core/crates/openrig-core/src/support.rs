//! OpenRig is free, with no ads and no tracking. This module handles the shared support state
//! across every OpenRig application: the one-time welcome card (`support_state.json`) and the
//! supporters' shout-outs wall fetched from askit.fun (`supporters.json`).
//!
//! Performance & failure rules:
//! - The ONLY network request is fetching the shout-outs wall, and ONLY when the support
//!   modal is opened — never at startup.
//! - Runs on a background thread using native Windows WinHTTP (8 s timeout, 2 MB cap); `curl` on
//!   macOS and Linux; Java's `HttpURLConnection` on Android (`platform::http`).
//! - The last good answer is cached atomically on disk; any failure leaves the cache untouched.

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::meta::AppMeta;
use crate::store;

pub const SUPPORT_URL: &str = "https://askit.fun/openrig/support/";
pub const SUPPORT_HOST: &str = "askit.fun/openrig/support";
const SHOUTOUTS_API_URL: &str = "https://askit.fun/api/openrig-shoutouts.php";

const API_KEY: Option<&str> = option_env!("OPENRIG_SHOUTOUTS_API_KEY");
#[cfg(windows)]
const TIMEOUT_MS: i32 = 8_000;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SupportStateFile {
    prompt_seen: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Wall {
    pub total: u32,
    pub shoutouts: Vec<Shoutout>,
    /// When this list came from askit.fun (ms since the UNIX epoch).
    pub fetched_at: u64,
}

/// One supporter shout-out. Accepts both the API's snake_case and the cache's camelCase.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Shoutout {
    pub name: String,
    pub message: String,
    /// `"single"` or `"recurring"`.
    pub frequency: String,
    #[serde(alias = "frequency_label")]
    pub frequency_label: String,
    pub amount: Option<f64>,
    pub currency: String,
    pub date: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ApiResponse {
    success: bool,
    total: Option<u32>,
    shoutouts: Vec<Shoutout>,
}

#[derive(Clone, Debug, Default)]
pub struct WallSnapshot {
    pub wall: Option<Wall>,
    pub loading: bool,
    pub live: bool,
}

pub struct Support {
    pub open: bool,
    just_opened: bool,
    user_agent: String,
    /// The support page, naming this app when known (`support_page_url`).
    support_url: String,
    state_path: PathBuf,
    cache_path: PathBuf,
    prompt_seen: bool,
    shared: Arc<Mutex<WallSnapshot>>,
    busy: Arc<AtomicBool>,
}

impl Support {
    /// Loads local support state and cached shout-outs from `meta.data_dir()`. Never touches network.
    pub fn from_meta(meta: &AppMeta) -> Self {
        let dir = meta.data_dir();
        let mut support = Self::with_paths(
            dir.join("support_state.json"),
            dir.join("supporters.json"),
            meta.user_agent.clone(),
        );
        support.support_url = support_page_url(&meta.support_app_key());
        support
    }

    pub fn with_paths(state_path: PathBuf, cache_path: PathBuf, user_agent: String) -> Self {
        let prompt_seen = store::read_text(&state_path)
            .and_then(|t| serde_json::from_str::<SupportStateFile>(&t).ok())
            .map(|s| s.prompt_seen)
            .unwrap_or(false);
        let cached = read_cache(&cache_path);
        Self {
            open: false,
            just_opened: false,
            user_agent,
            support_url: SUPPORT_URL.to_string(),
            state_path,
            cache_path,
            prompt_seen,
            shared: Arc::new(Mutex::new(WallSnapshot {
                wall: cached,
                loading: false,
                live: false,
            })),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn prompt_seen(&self) -> bool {
        self.prompt_seen
    }

    /// Marks the one-time welcome card as seen so it never appears again.
    pub fn dismiss_prompt(&mut self) {
        if self.prompt_seen {
            return;
        }
        self.prompt_seen = true;
        let state = SupportStateFile { prompt_seen: true };
        if let Ok(json) = serde_json::to_string_pretty(&state) {
            let _ = store::write_atomic(&self.state_path, json.as_bytes());
        }
    }

    /// Opens the Support modal (dismissing the welcome card) and refreshes shout-outs in background.
    pub fn open_modal(&mut self, ctx: egui::Context) {
        self.dismiss_prompt();
        if !self.open {
            self.open = true;
            self.just_opened = true;
        }
        self.start_refresh(ctx);
    }

    pub fn close_modal(&mut self) {
        self.open = false;
        self.just_opened = false;
    }

    pub fn take_just_opened(&mut self) -> bool {
        std::mem::replace(&mut self.just_opened, false)
    }

    pub fn wall_snapshot(&self) -> WallSnapshot {
        self.shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn open_support_page(&self) {
        crate::platform::open_url(&self.support_url);
    }

    /// Sets purely in-memory state for deterministic screenshot capture (`OPENRIG_SHOT`).
    pub fn set_demo_state(
        &mut self,
        prompt_seen: bool,
        open: bool,
        wall: Option<Wall>,
        loading: bool,
        live: bool,
    ) {
        self.prompt_seen = prompt_seen;
        self.open = open;
        self.just_opened = open;
        if let Ok(mut st) = self.shared.lock() {
            st.wall = wall;
            st.loading = loading;
            st.live = live;
        }
    }

    fn start_refresh(&self, ctx: egui::Context) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut st) = self.shared.lock() {
            st.loading = true;
        }
        ctx.request_repaint();

        let shared = Arc::clone(&self.shared);
        let busy = Arc::clone(&self.busy);
        let cache_path = self.cache_path.clone();
        let ua = self.user_agent.clone();

        std::thread::spawn(move || {
            match fetch_wall(SHOUTOUTS_API_URL, &ua) {
                Ok(wall) => {
                    if let Ok(json) = serde_json::to_string_pretty(&wall) {
                        let _ = store::write_atomic(&cache_path, json.as_bytes());
                    }
                    if let Ok(mut st) = shared.lock() {
                        st.wall = Some(wall);
                        st.live = true;
                        st.loading = false;
                    }
                }
                Err(_) => {
                    if let Ok(mut st) = shared.lock() {
                        st.live = false;
                        st.loading = false;
                    }
                }
            }
            busy.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }
}

fn read_cache(path: &Path) -> Option<Wall> {
    let text = store::read_text(path)?;
    serde_json::from_str::<Wall>(&text).ok()
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn parse_shoutouts(body: &[u8], now: u64) -> Result<Wall, String> {
    let r: ApiResponse =
        serde_json::from_slice(body).map_err(|e| format!("unexpected answer: {e}"))?;
    if !r.success {
        return Err("the shout-outs API reported an error".into());
    }
    let shoutouts: Vec<Shoutout> = r
        .shoutouts
        .into_iter()
        .filter(|s| !s.name.trim().is_empty())
        .collect();
    let total = r.total.unwrap_or(shoutouts.len() as u32);
    Ok(Wall {
        total,
        shoutouts,
        fetched_at: now,
    })
}

pub fn frequency_badge(s: &Shoutout) -> &str {
    let label = s.frequency_label.trim();
    if !label.is_empty() {
        label
    } else if is_recurring(s) {
        "Monthly Backer"
    } else {
        "Supporter"
    }
}

pub fn is_recurring(s: &Shoutout) -> bool {
    s.frequency.trim().eq_ignore_ascii_case("recurring")
}

pub fn format_money(amount: Option<f64>, currency: &str) -> String {
    let Some(a) = amount else {
        return String::new();
    };
    if !a.is_finite() || a < 0.0 {
        return String::new();
    }
    let code = currency.trim();
    if code.is_empty() {
        return String::new();
    }
    let num = if (a - a.round()).abs() < 1e-6 {
        format!("{}", a.round() as u64)
    } else {
        format!("{a:.2}")
    };
    match code.to_ascii_uppercase().as_str() {
        "EUR" => format!("€{num}"),
        "USD" => format!("${num}"),
        "GBP" => format!("£{num}"),
        "JPY" => format!("¥{num}"),
        "CAD" => format!("CA${num}"),
        "AUD" => format!("A${num}"),
        other => format!("{other} {num}"),
    }
}

pub fn format_meta(s: &Shoutout) -> String {
    let paid = format_money(s.amount, &s.currency);
    let date = s.date.trim();
    match (paid.is_empty(), date.is_empty()) {
        (true, true) => String::new(),
        (false, true) => paid,
        (true, false) => date.to_string(),
        (false, false) => format!("{paid} · {date}"),
    }
}

pub fn format_age(fetched_at_ms: u64, now_ms: u64) -> String {
    if fetched_at_ms == 0 || now_ms <= fetched_at_ms {
        return "just now".to_string();
    }
    let secs = (now_ms - fetched_at_ms) / 1000;
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3_600 {
        let m = secs / 60;
        if m == 1 {
            "1 minute ago".to_string()
        } else {
            format!("{m} minutes ago")
        }
    } else if secs < 86_400 {
        let h = secs / 3_600;
        if h == 1 {
            "1 hour ago".to_string()
        } else {
            format!("{h} hours ago")
        }
    } else {
        let d = secs / 86_400;
        if d == 1 {
            "1 day ago".to_string()
        } else {
            format!("{d} days ago")
        }
    }
}

pub fn stale_notice(fetched_at_ms: u64, now_ms: u64) -> String {
    format!(
        "Saved {}; askit.fun can't be reached right now.",
        format_age(fetched_at_ms, now_ms)
    )
}

fn fetch_wall(url: &str, user_agent: &str) -> Result<Wall, String> {
    let api_key = API_KEY.filter(|k| !k.is_empty());
    let (status, body) = http::get_json(url, user_agent, api_key)?;
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }
    parse_shoutouts(&body, now_ms())
}

mod http {
    use super::MAX_BYTES;
    #[cfg(windows)]
    use super::TIMEOUT_MS;

    #[cfg(windows)]
    struct Url {
        secure: bool,
        host: String,
        port: u16,
        path: String,
    }

    #[cfg(windows)]
    impl Url {
        fn parse(url: &str) -> Result<Url, String> {
            let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
                (true, r)
            } else if let Some(r) = url.strip_prefix("http://") {
                (false, r)
            } else {
                return Err(format!("Unsupported URL scheme: {url}"));
            };
            let (authority, path) = rest
                .find(['/', '?'])
                .map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
            let path = if path.starts_with('?') {
                format!("/{path}")
            } else {
                path.to_string()
            };
            let (host, port) = match authority.rsplit_once(':') {
                Some((h, p)) if !h.is_empty() => (
                    h,
                    p.parse().map_err(|_| format!("Invalid port in URL: {url}"))?,
                ),
                _ => (authority, if secure { 443 } else { 80 }),
            };
            if host.is_empty() {
                return Err(format!("Missing host in URL: {url}"));
            }
            Ok(Url {
                secure,
                host: host.to_string(),
                port,
                path,
            })
        }
    }

    #[cfg(windows)]
    mod win {
        use super::{Url, MAX_BYTES, TIMEOUT_MS};
        use std::ffi::c_void;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::Networking::WinHttp::*;

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(Some(0)).collect()
        }

        struct Handle(*mut c_void);

        impl Drop for Handle {
            fn drop(&mut self) {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }

        fn check(h: *mut c_void, what: &str) -> Result<Handle, String> {
            if h.is_null() {
                let e = unsafe { GetLastError() };
                Err(format!("{what} failed (WinHTTP error {e})"))
            } else {
                Ok(Handle(h))
            }
        }

        pub fn get_json(
            url: &str,
            user_agent: &str,
            api_key: Option<&str>,
        ) -> Result<(u16, Vec<u8>), String> {
            let parsed = Url::parse(url)?;
            let agent = wide(user_agent);
            unsafe {
                let session = check(
                    WinHttpOpen(
                        agent.as_ptr(),
                        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                        null(),
                        null(),
                        0,
                    ),
                    "WinHttpOpen",
                )?;
                WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);
                let host = wide(&parsed.host);
                let connect = check(
                    WinHttpConnect(session.0, host.as_ptr(), parsed.port, 0),
                    "connect",
                )?;
                let (verb, path) = (wide("GET"), wide(&parsed.path));
                let flags = if parsed.secure { WINHTTP_FLAG_SECURE } else { 0 };
                let request = check(
                    WinHttpOpenRequest(
                        connect.0,
                        verb.as_ptr(),
                        path.as_ptr(),
                        null(),
                        null(),
                        null(),
                        flags,
                    ),
                    "open request",
                )?;

                let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
                WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&policy as *const u32).cast(),
                    4,
                );

                let mut headers = String::from("Accept: application/json\r\n");
                if let Some(key) = api_key {
                    headers.push_str("X-API-Key: ");
                    headers.push_str(key);
                    headers.push_str("\r\n");
                }
                let header_w = wide(&headers);
                if WinHttpSendRequest(request.0, header_w.as_ptr(), u32::MAX, null(), 0, 0, 0) == 0
                {
                    let e = GetLastError();
                    return Err(format!("send failed (WinHTTP error {e})"));
                }
                if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                    let e = GetLastError();
                    return Err(format!("response failed (WinHTTP error {e})"));
                }

                let mut status = 0u32;
                let mut size = 4u32;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null(),
                    (&mut status as *mut u32).cast(),
                    &mut size,
                    null_mut(),
                );

                let mut out = Vec::new();
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    let mut read = 0u32;
                    if WinHttpReadData(
                        request.0,
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut read,
                    ) == 0
                    {
                        let e = GetLastError();
                        return Err(format!("read failed (WinHTTP error {e})"));
                    }
                    if read == 0 {
                        break;
                    }
                    let n = read as usize;
                    if out.len().saturating_add(n) > MAX_BYTES {
                        return Err("response exceeded 2 MB limit".into());
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                Ok((status as u16, out))
            }
        }
    }

    #[cfg(all(not(windows), not(target_os = "android")))]
    mod win {
        use super::MAX_BYTES;
        use std::process::Command;

        pub fn get_json(
            url: &str,
            user_agent: &str,
            api_key: Option<&str>,
        ) -> Result<(u16, Vec<u8>), String> {
            let mut cmd = Command::new("curl");
            cmd.args([
                "-sS",
                "-L",
                "--max-time",
                "10",
                "--max-filesize",
                &MAX_BYTES.to_string(),
                "-A",
                user_agent,
                "-H",
                "Accept: application/json",
                "-w",
                "\n%{http_code}",
            ]);
            if let Some(key) = api_key {
                if !key.trim().is_empty() {
                    cmd.arg("-H").arg(format!("X-API-Key: {}", key.trim()));
                }
            }
            cmd.arg(url);
            let out = cmd
                .output()
                .map_err(|e| format!("Failed to invoke curl: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if err.is_empty() {
                    format!("curl exited with {}", out.status)
                } else {
                    err
                });
            }
            let bytes = out.stdout;
            let split = bytes
                .iter()
                .rposition(|&b| b == b'\n')
                .ok_or_else(|| "Malformed HTTP status from curl".to_string())?;
            let status: u16 = std::str::from_utf8(&bytes[split + 1..])
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .ok_or_else(|| "Invalid HTTP status code from curl".to_string())?;
            let body = bytes[..split].to_vec();
            if body.len() > MAX_BYTES {
                return Err("response exceeded 2 MB limit".into());
            }
            Ok((status, body))
        }
    }

    /// Android has no `curl`: Java's `HttpURLConnection` (`platform::http`), same limits.
    #[cfg(target_os = "android")]
    mod win {
        use super::MAX_BYTES;
        use crate::platform::http::{http_get, HttpRequest};
        use std::time::Duration;

        pub fn get_json(
            url: &str,
            user_agent: &str,
            api_key: Option<&str>,
        ) -> Result<(u16, Vec<u8>), String> {
            let mut req = HttpRequest::new(url)
                .user_agent(user_agent)
                .header("Accept", "application/json")
                .timeouts(Duration::from_secs(8), Duration::from_secs(10))
                .max_bytes(MAX_BYTES);
            if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
                req = req.header("X-API-Key", key);
            }
            let resp = http_get(&req)?;
            Ok((resp.status, resp.body))
        }
    }

    pub fn get_json(
        url: &str,
        user_agent: &str,
        api_key: Option<&str>,
    ) -> Result<(u16, Vec<u8>), String> {
        win::get_json(url, user_agent, api_key)
    }
}

/// The shared support page, naming the app the supporter comes from (`?app=tonexone`) so askit.fun
/// records it with their support; the plain page when the app has no key.
pub fn support_page_url(app_key: &str) -> String {
    if app_key.is_empty() {
        SUPPORT_URL.to_string()
    } else {
        format!("{SUPPORT_URL}?app={app_key}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_page_names_the_app() {
        assert_eq!(support_page_url(""), "https://askit.fun/openrig/support/");
        assert_eq!(support_page_url("tonexone"), "https://askit.fun/openrig/support/?app=tonexone");
    }

    const SAMPLE: &str = r#"{
      "success": true, "total": 124, "count": 2, "page": 1, "limit": 50,
      "shoutouts": [
        { "id": 42, "name": "CinemaLover", "message": "Loving it!", "frequency": "recurring",
          "frequency_label": "Monthly Backer", "currency": "EUR", "amount": 25.0,
          "date": "2026-09-08", "created_at": "2026-09-08T12:30:00+02:00" },
        { "id": 41, "name": "HomeTheaterFan", "message": "", "frequency": "single",
          "frequency_label": "Supporter", "currency": "USD", "amount": 50.0,
          "date": "2026-09-07", "created_at": "2026-09-07T19:40:00+02:00" }
      ]
    }"#;

    #[test]
    fn reads_the_shoutouts_api() {
        let w = parse_shoutouts(SAMPLE.as_bytes(), 7).unwrap();
        assert_eq!((w.total, w.fetched_at, w.shoutouts.len()), (124, 7, 2));
        assert_eq!(w.shoutouts[0].frequency_label, "Monthly Backer");
        assert_eq!(w.shoutouts[1].amount, Some(50.0));
        let again: Wall = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(again, w);

        assert!(parse_shoutouts(br#"{"success": false, "error": "Unauthorized"}"#, 0).is_err());
        assert!(parse_shoutouts(b"<html>404</html>", 0).is_err());
    }

    #[test]
    fn skips_blank_names_and_handles_missing_total() {
        let raw = br#"{
            "success": true,
            "shoutouts": [
                { "name": "   ", "message": "ignored", "frequency": "single" },
                { "name": "", "message": "also ignored", "frequency": "recurring" },
                { "name": "Guitarist42", "message": "Great tones!", "frequency": "recurring" }
            ]
        }"#;
        let w = parse_shoutouts(raw, 100).unwrap();
        assert_eq!(w.shoutouts.len(), 1);
        assert_eq!(w.total, 1);
        assert_eq!(w.shoutouts[0].name, "Guitarist42");
        assert_eq!(frequency_badge(&w.shoutouts[0]), "Monthly Backer");
        assert!(is_recurring(&w.shoutouts[0]));
    }

    #[test]
    fn frequency_badge_fallbacks() {
        let explicit = Shoutout {
            frequency: "recurring".into(),
            frequency_label: "Studio Patron".into(),
            ..Default::default()
        };
        assert_eq!(frequency_badge(&explicit), "Studio Patron");

        let recurring = Shoutout {
            frequency: "recurring".into(),
            frequency_label: String::new(),
            ..Default::default()
        };
        assert_eq!(frequency_badge(&recurring), "Monthly Backer");

        let single = Shoutout {
            frequency: "single".into(),
            frequency_label: "   ".into(),
            ..Default::default()
        };
        assert_eq!(frequency_badge(&single), "Supporter");
    }

    #[test]
    fn currency_and_meta_formatting() {
        assert_eq!(format_money(Some(25.0), "EUR"), "€25");
        assert_eq!(format_money(Some(10.0), "USD"), "$10");
        assert_eq!(format_money(Some(12.5), "EUR"), "€12.50");
        assert_eq!(format_money(Some(9.99), "GBP"), "£9.99");
        assert_eq!(format_money(Some(20.0), "CHF"), "CHF 20");
        assert_eq!(format_money(None, "EUR"), "");
        assert_eq!(format_money(Some(15.0), ""), "");

        let s = Shoutout {
            amount: Some(25.0),
            currency: "EUR".into(),
            date: "2026-09-08".into(),
            ..Default::default()
        };
        assert_eq!(format_meta(&s), "€25 · 2026-09-08");
    }

    #[test]
    fn relative_age_and_stale_notice_formatting() {
        let now = 1_800_000_000_000u64;
        assert_eq!(format_age(now - 15_000, now), "just now");
        assert_eq!(format_age(now - 60_000, now), "1 minute ago");
        assert_eq!(format_age(now - 5 * 60_000, now), "5 minutes ago");
        assert_eq!(format_age(now - 3_600_000, now), "1 hour ago");
        assert_eq!(format_age(now - 4 * 3_600_000, now), "4 hours ago");
        assert_eq!(format_age(now - 86_400_000, now), "1 day ago");
        assert_eq!(format_age(now - 3 * 86_400_000, now), "3 days ago");
        assert_eq!(
            stale_notice(now - 3 * 86_400_000, now),
            "Saved 3 days ago; askit.fun can't be reached right now."
        );
    }

    #[test]
    fn welcome_card_is_shown_until_dismissed_once() {
        let dir = std::env::temp_dir().join(format!(
            "openrig-core-support-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("support_state.json");
        let cache_path = dir.join("supporters.json");

        let mut s = Support::with_paths(state_path.clone(), cache_path.clone(), "OpenRig/test".into());
        assert!(!s.prompt_seen());
        assert!(s.wall_snapshot().wall.is_none());

        s.dismiss_prompt();
        assert!(s.prompt_seen());

        let reloaded = Support::with_paths(state_path, cache_path, "OpenRig/test".into());
        assert!(reloaded.prompt_seen());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_existing_cache_offline_without_network() {
        let dir = std::env::temp_dir().join(format!(
            "openrig-core-support-cache-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("support_state.json");
        let cache_path = dir.join("supporters.json");

        let wall = parse_shoutouts(SAMPLE.as_bytes(), 1_700_000_000_000).unwrap();
        store::write_atomic(&cache_path, serde_json::to_string(&wall).unwrap().as_bytes()).unwrap();

        let s = Support::with_paths(state_path, cache_path, "OpenRig/test".into());
        let snap = s.wall_snapshot();
        assert_eq!(snap.wall, Some(wall));
        assert!(!snap.loading);
        assert!(!snap.live);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
