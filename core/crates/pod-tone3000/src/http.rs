//! A small blocking HTTP(S) client on what the OS already has: WinHTTP on Windows (so proxies
//! and certificates work as in the browser), the system `curl` on macOS and Linux. Redirects are
//! followed here, not by WinHTTP or curl, so the `Authorization` header never goes to another
//! host (download links can redirect to file storage), and only ever to TONE3000's own.

/// The `User-Agent` when the caller names none: `OpenRig/<this crate's version>`. Apps pass
/// their own through [`crate::AppInfo::user_agent`].
pub const DEFAULT_USER_AGENT: &str = concat!("OpenRig/", env!("CARGO_PKG_VERSION"));

/// A parsed `http(s)://host[:port]/path?query` URL.
#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Path and query, starting with `/`.
    pub path: String,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(format!("not an http(s) URL: {url}"));
        };
        let (authority, path) = rest.find(['/', '?']).map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
        let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() => (h, p.parse().map_err(|_| format!("bad port in {url}"))?),
            _ => (authority, if secure { 443 } else { 80 }),
        };
        if host.is_empty() {
            return Err(format!("no host in {url}"));
        }
        Ok(Url { secure, host: host.to_string(), port, path })
    }

    /// Resolves a `Location` header against this URL.
    pub fn join(&self, location: &str) -> Result<Url, String> {
        if location.starts_with("http://") || location.starts_with("https://") {
            Url::parse(location)
        } else if location.starts_with('/') {
            Ok(Url { path: location.to_string(), ..self.clone() })
        } else {
            let base = self.path.split('?').next().unwrap_or("/");
            let dir = &base[..base.rfind('/').map_or(1, |i| i + 1)];
            Ok(Url { path: format!("{dir}{location}"), ..self.clone() })
        }
    }
}

/// The URL as text, the port only when it isn't the scheme's default.
impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (scheme, default_port) = if self.secure { ("https", 443) } else { ("http", 80) };
        if self.port == default_port {
            write!(f, "{scheme}://{}{}", self.host, self.path)
        } else {
            write!(f, "{scheme}://{}:{}{}", self.host, self.port, self.path)
        }
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// One request (no redirects followed). `headers` as `("Name", "value")`; a `User-Agent` among
/// them replaces [`DEFAULT_USER_AGENT`]. Header names and values with control characters (a
/// smuggled line break) are refused.
pub fn send(method: &str, url: &Url, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
    if headers.iter().any(|(k, v)| k.is_empty() || k.contains(|c: char| c.is_control() || c == ':') || v.contains(char::is_control)) {
        return Err("invalid header".into());
    }
    let (agent, rest) = split_user_agent(headers);
    platform::send(method, url, agent, &rest, body)
}

/// The request's `User-Agent` (or the default) and the other headers.
fn split_user_agent<'a>(headers: &[(&'a str, &'a str)]) -> (&'a str, Vec<(&'a str, &'a str)>) {
    let mut agent = DEFAULT_USER_AGENT;
    let mut rest = Vec::with_capacity(headers.len());
    for &(k, v) in headers {
        if k.eq_ignore_ascii_case("user-agent") {
            agent = v;
        } else {
            rest.push((k, v));
        }
    }
    (agent, rest)
}

/// Whether the TONE3000 sign-in token may go to `url`: HTTPS on tone3000.com or a subdomain only.
/// Download links (`model_url`) come from the API and may point at file storage elsewhere; those
/// are signed URLs that don't need the token, and must never receive it.
pub fn may_carry_token(url: &Url) -> bool {
    let host = url.host.to_ascii_lowercase();
    url.secure && (host == "tone3000.com" || host.ends_with(".tone3000.com"))
}

/// GET following up to five redirects; `auth` (a bearer token) is only sent to `url`'s host, and
/// only when that host is TONE3000's own ([`may_carry_token`]).
pub fn get(url: &str, auth: Option<&str>, accept_json: bool) -> Result<Response, String> {
    get_as(DEFAULT_USER_AGENT, url, auth, accept_json)
}

/// [`get`] with the app's own `User-Agent`.
pub fn get_as(user_agent: &str, url: &str, auth: Option<&str>, accept_json: bool) -> Result<Response, String> {
    let first = Url::parse(url)?;
    let mut url = first.clone();
    for _ in 0..6 {
        let bearer = auth.filter(|_| url.host == first.host && may_carry_token(&url)).map(|t| format!("Bearer {t}"));
        let mut headers = vec![("User-Agent", user_agent)];
        if let Some(b) = &bearer {
            headers.push(("Authorization", b.as_str()));
        }
        if accept_json {
            headers.push(("Accept", "application/json"));
        }
        let r = send("GET", &url, &headers, &[])?;
        match (r.status, &r.location) {
            (301 | 302 | 303 | 307 | 308, Some(loc)) => {
                let next = url.join(loc)?;
                if url.secure && !next.secure {
                    return Err("refused a redirect from https to http".into());
                }
                url = next;
            }
            _ => return Ok(r),
        }
    }
    Err("too many redirects".into())
}

#[cfg(windows)]
mod platform {
    use super::{Response, Url};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Networking::WinHttp::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: a handle WinHTTP returned, closed once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    fn check(h: *mut c_void, what: &str) -> Result<Handle, String> {
        if h.is_null() {
            Err(last(what))
        } else {
            Ok(Handle(h))
        }
    }

    fn last(what: &str) -> String {
        // SAFETY: reads this thread's last error.
        let e = unsafe { GetLastError() };
        match e {
            12002 => format!("{what}: timed out"),
            12007 => format!("{what}: couldn't find the server (offline?)"),
            12029 => format!("{what}: couldn't connect"),
            _ => format!("{what} failed (error {e})"),
        }
    }

    pub fn send(method: &str, url: &Url, agent: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
        let agent = wide(agent);
        // SAFETY: all strings are NUL-terminated wide buffers that outlive the calls; every
        // handle is closed by its guard (children first: reverse declaration order).
        unsafe {
            let session = check(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0), "WinHttpOpen")?;
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 30_000, 60_000);
            let host = wide(&url.host);
            let connect = check(WinHttpConnect(session.0, host.as_ptr(), url.port, 0), "connect")?;
            let (verb, path) = (wide(method), wide(&url.path));
            let flags = if url.secure { WINHTTP_FLAG_SECURE } else { 0 };
            let request = check(WinHttpOpenRequest(connect.0, verb.as_ptr(), path.as_ptr(), null(), null(), null(), flags), "open request")?;
            let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, (&never as *const u32).cast(), 4);
            let header_text: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
            let header_w = wide(&header_text);
            let (hp, hl) = if header_text.is_empty() { (null(), 0) } else { (header_w.as_ptr(), u32::MAX) };
            let len = body.len() as u32;
            let bp = if body.is_empty() { null() } else { body.as_ptr().cast() };
            if WinHttpSendRequest(request.0, hp, hl, bp, len, len, 0) == 0 {
                return Err(last("send"));
            }
            if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                return Err(last("response"));
            }
            let mut status = 0u32;
            let mut size = 4u32;
            WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, null(), (&mut status as *mut u32).cast(), &mut size, null_mut());
            let location = header(request.0, WINHTTP_QUERY_LOCATION);
            let mut out = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let mut read = 0u32;
                if WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) == 0 {
                    return Err(last("read"));
                }
                if read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
            }
            Ok(Response { status: status as u16, body: out, location })
        }
    }

    /// A response header as text, if present.
    ///
    /// # Safety
    /// `request` is a live request handle whose response has been received.
    unsafe fn header(request: *mut c_void, which: u32) -> Option<String> {
        let mut size = 0u32;
        WinHttpQueryHeaders(request, which, null(), null_mut(), &mut size, null_mut());
        if GetLastError() != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        if WinHttpQueryHeaders(request, which, null(), buf.as_mut_ptr().cast(), &mut size, null_mut()) == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..size as usize / 2]))
    }
}

#[cfg(target_os = "android")]
mod platform {
    use super::{Response, Url};

    /// Through openrig-core's HTTP (Java's `HttpURLConnection`).
    pub fn send(method: &str, url: &Url, agent: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
        crate::android::send(method, &url.to_string(), agent, headers, body)
    }
}

#[cfg(all(not(windows), not(target_os = "android")))]
mod platform {
    use super::{Response, Url};
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    /// Request headers in a file only this user can read, removed when dropped.
    struct HeaderFile {
        path: PathBuf,
    }

    impl HeaderFile {
        fn write(headers: &[(&str, &str)]) -> Result<HeaderFile, String> {
            use std::os::unix::fs::OpenOptionsExt;
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("openrig-http-{}-{}.txt", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(name);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|e| format!("couldn't prepare the request: {e}"))?;
            let file = HeaderFile { path };
            // `super::send` already refused control characters, so each header is one line.
            for &(k, v) in headers {
                writeln!(f, "{k}: {v}").map_err(|e| format!("couldn't prepare the request: {e}"))?;
            }
            Ok(file)
        }
    }

    impl Drop for HeaderFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub fn send(method: &str, url: &Url, agent: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
        let full_url = url.to_string();

        // No `-L`: redirects are followed in `super::get_as`, which decides where the token may go.
        // No `-D -` either: with a proxy (or `100 Continue`) curl prints several header blocks
        // there and the real one would land in the body. `%{redirect_url}` is the resolved
        // `Location` of a redirect we didn't follow; the trailer is parsed from the end.
        // Timeouts as WinHTTP's: give up on a stalled transfer (under 1 byte/s for 60 s), not
        // on a slow but moving one; 10 minutes is a ceiling no capture download comes near.
        let mut cmd = Command::new("curl");
        cmd.args(["-sS", "--proto", "=https,http", "--connect-timeout", "10", "--speed-limit", "1", "--speed-time", "60"]);
        cmd.args(["--max-time", "600", "-X", method, "-A", agent, "-w", super::CURL_TRAILER]);
        // Headers (the bearer token among them) go through a private file, not the command
        // line, where any local process could read them.
        let header_file = HeaderFile::write(headers)?;
        cmd.arg("-H").arg(format!("@{}", header_file.path.display()));
        if !body.is_empty() {
            cmd.args(["--data-binary", "@-"]);
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.arg("--").arg(&full_url).stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| format!("couldn't run curl (is it installed?): {e}"))?;
        // The pipe closes when `stdin` drops, so curl sees the end of the body. If curl quit
        // early, its own error (below) says more than the broken pipe does.
        let wrote = child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(body));
        let out = child.wait_with_output().map_err(|e| format!("curl wait: {e}"))?;
        drop(header_file);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() { format!("curl exited with {}", out.status) } else { err });
        }
        wrote.map_err(|e| format!("couldn't send the request body: {e}"))?;
        super::parse_curl_output(out.stdout)
    }
}

/// What curl appends to the body (`-w`): the status, then a redirect's resolved target.
#[cfg_attr(any(windows, target_os = "android"), allow(dead_code))]
const CURL_TRAILER: &str = "\n%{http_code}\n%{redirect_url}";

/// Splits curl's output into body, status and redirect target ([`CURL_TRAILER`]), from the end,
/// so nothing in the body can be mistaken for them.
#[cfg_attr(any(windows, target_os = "android"), allow(dead_code))]
fn parse_curl_output(mut raw: Vec<u8>) -> Result<Response, String> {
    let malformed = || "malformed reply from curl".to_string();
    let last_line = |raw: &mut Vec<u8>| -> Option<String> {
        let at = raw.iter().rposition(|&b| b == b'\n')?;
        let line = String::from_utf8_lossy(&raw[at + 1..]).trim().to_string();
        raw.truncate(at);
        Some(line)
    };
    let redirect = last_line(&mut raw).ok_or_else(malformed)?;
    let status: u16 = last_line(&mut raw).and_then(|s| s.parse().ok()).ok_or_else(malformed)?;
    if status == 0 {
        return Err("no reply from the server".into());
    }
    Ok(Response { status, body: raw, location: (!redirect.is_empty()).then_some(redirect) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_parse_and_join() {
        let u = Url::parse("https://www.tone3000.com/api/v1/models?tone_id=4").unwrap();
        assert_eq!((u.secure, u.host.as_str(), u.port, u.path.as_str()), (true, "www.tone3000.com", 443, "/api/v1/models?tone_id=4"));
        let l = Url::parse("http://127.0.0.1:5123").unwrap();
        assert_eq!((l.port, l.path.as_str()), (5123, "/"));
        assert_eq!(u.join("/x/y.nam").unwrap().path, "/x/y.nam");
        assert_eq!(u.join("y.nam").unwrap().path, "/api/v1/y.nam");
        assert_eq!(u.join("https://cdn.example.com/a?sig=1").unwrap().host, "cdn.example.com");
        assert!(Url::parse("ftp://x").is_err());
        assert_eq!(u.to_string(), "https://www.tone3000.com/api/v1/models?tone_id=4");
        assert_eq!(l.to_string(), "http://127.0.0.1:5123/");
    }

    #[test]
    fn curl_output_splits_from_the_end() {
        let r = parse_curl_output(b"{\"a\":\"x\n200\n\"}\n302\nhttps://cdn.example.com/f.nam?sig=1".to_vec()).unwrap();
        assert_eq!((r.status, r.location.as_deref()), (302, Some("https://cdn.example.com/f.nam?sig=1")));
        assert_eq!(r.body, b"{\"a\":\"x\n200\n\"}");
        let r = parse_curl_output(b"HTTP/1.1 200 Connection established\r\n\r\nbody\n200\n".to_vec()).unwrap();
        assert_eq!((r.status, r.location, r.body.len()), (200, None, 43));
        let r = parse_curl_output(b"\n204\n".to_vec()).unwrap();
        assert_eq!((r.status, r.body.len()), (204, 0));
        assert!(parse_curl_output(b"oops".to_vec()).is_err());
        assert!(parse_curl_output(b"\n000\n".to_vec()).is_err());
    }

    #[test]
    fn user_agent_comes_from_the_headers_and_bad_headers_are_refused() {
        let (agent, rest) = split_user_agent(&[("Accept", "x"), ("user-agent", "OpenRig-Test/1")]);
        assert_eq!((agent, rest), ("OpenRig-Test/1", vec![("Accept", "x")]));
        assert_eq!(split_user_agent(&[]).0, DEFAULT_USER_AGENT);
        assert!(DEFAULT_USER_AGENT.starts_with("OpenRig/"));
        let url = Url::parse("https://127.0.0.1:9/").unwrap();
        for bad in [("X", "a\r\nEvil: 1"), ("X\nY", "a"), ("", "a"), ("X:Y", "a")] {
            assert_eq!(send("GET", &url, &[bad], &[]).unwrap_err(), "invalid header");
        }
    }

    /// A community security report: the token must not follow `model_url` to another host.
    #[test]
    fn token_only_goes_to_tone3000_over_https() {
        let ok = |u: &str| may_carry_token(&Url::parse(u).unwrap());
        assert!(ok("https://www.tone3000.com/api/v1/models?tone_id=4"));
        assert!(ok("https://tone3000.com/x"));
        assert!(ok("https://CDN.Tone3000.com/files/a.nam"));
        assert!(!ok("http://www.tone3000.com/api/v1/models"));
        assert!(!ok("https://cdn.example.com/a.nam?sig=1"));
        assert!(!ok("https://tone3000.com.evil.example/a"));
        assert!(!ok("https://eviltone3000.com/a"));
    }
}
