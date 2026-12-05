//! The bits of crypto sign-in needs, from the OS: random bytes and SHA-256 for PKCE, and a
//! per-user vault for the saved sign-in (DPAPI on Windows, the login Keychain on macOS).

/// URL-safe base64 without padding (RFC 4648 §5), as PKCE uses.
pub fn base64url(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Decodes `%XX` and `+` (as space) in a query value.
pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub use platform::{forget, protect, random, saved_without_unlocking, sha256, unprotect};

#[cfg(target_os = "macos")]
#[path = "crypto/macos.rs"]
mod platform;

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::*;

    pub fn random(n: usize) -> Vec<u8> {
        let mut v = vec![0u8; n];
        // SAFETY: fills `v` (n bytes) from the system RNG.
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), v.as_mut_ptr(), n as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        assert_eq!(status, 0, "BCryptGenRandom failed");
        v
    }

    pub fn sha256(data: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        // SAFETY: hashes `data` into the 32-byte `out` with the built-in SHA-256 provider.
        let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) };
        assert_eq!(status, 0, "BCryptHash failed");
        out
    }

    fn dpapi(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        use std::ptr::null;
        // SAFETY: `input` points at `data`; DPAPI allocates `output`, which is copied out and
        // freed with LocalFree as documented.
        unsafe {
            let ok = if encrypt {
                CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            };
            if ok == 0 {
                return None;
            }
            let v = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            Some(v)
        }
    }

    /// Encrypts for this Windows user only.
    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        dpapi(data, true)
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        dpapi(data, false)
    }

    /// DPAPI keeps nothing outside the token file.
    pub fn forget() {}

    /// DPAPI unlocks silently, so callers just unlock to find out.
    pub fn saved_without_unlocking(_sealed: &[u8]) -> Option<bool> {
        None
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
mod platform {
    pub fn random(n: usize) -> Vec<u8> {
        // Not used for real off Windows (sign-in needs WinHTTP); time-seeded is enough to build.
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        (0..n).map(|i| (seed >> (i % 16 * 8)) as u8 ^ i as u8).collect()
    }

    pub fn sha256(_: &[u8]) -> [u8; 32] {
        unimplemented!("sign-in is only built for Windows so far")
    }

    pub fn protect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn unprotect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn forget() {}

    pub fn saved_without_unlocking(_sealed: &[u8]) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_rfc4648() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(b"foob"), "Zm9vYg");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn url_encoding_round_trips() {
        assert_eq!(url_encode("http://127.0.0.1:5/callback"), "http%3A%2F%2F127.0.0.1%3A5%2Fcallback");
        assert_eq!(url_decode("a+b%20c%2Fd"), "a b c/d");
        assert_eq!(url_decode("100%"), "100%");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn pkce_challenge_matches_rfc7636_example() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(base64url(&sha256(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random(300).len(), 300);
    }

    /// Not on macOS: a CI runner's Keychain may be locked, and the item would outlive the test.
    #[cfg(windows)]
    #[test]
    fn protect_round_trips() {
        assert_eq!(unprotect(&protect(b"secret").unwrap()).unwrap(), b"secret");
    }
}
