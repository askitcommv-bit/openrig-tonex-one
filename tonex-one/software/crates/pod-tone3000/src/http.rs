//! A small blocking HTTPS client on WinHTTP (Windows' own, so proxies and certificates work
//! as in the browser). Redirects are followed here, not by WinHTTP, so the `Authorization`
//! header never goes to another host (download links can redirect to file storage).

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

/// One request (no redirects followed). `headers` as `("Name", "value")`.
pub fn send(method: &str, url: &Url, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
    platform::send(method, url, headers, body)
}

/// GET following up to five redirects; `auth` (a bearer token) is only sent to `url`'s host.
pub fn get(url: &str, auth: Option<&str>, accept_json: bool) -> Result<Response, String> {
    let first = Url::parse(url)?;
    let mut url = first.clone();
    for _ in 0..6 {
        let bearer = auth.filter(|_| url.host == first.host).map(|t| format!("Bearer {t}"));
        let mut headers = Vec::new();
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

    pub fn send(method: &str, url: &Url, headers: &[(&str, &str)], body: &[u8]) -> Result<Response, String> {
        let agent = wide(concat!("pod-hd-open/", env!("CARGO_PKG_VERSION")));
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

#[cfg(not(windows))]
mod platform {
    use super::{Response, Url};

    pub fn send(_: &str, _: &Url, _: &[(&str, &str)], _: &[u8]) -> Result<Response, String> {
        Err("TONE3000 is only built for Windows so far".into())
    }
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
    }
}
