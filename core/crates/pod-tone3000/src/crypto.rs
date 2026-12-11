//! The bits of crypto sign-in needs, from the OS: random bytes and SHA-256 for PKCE, and a
//! per-user [`Vault`] for the saved sign-in (DPAPI on Windows, the login Keychain on macOS, the
//! desktop keyring over the freedesktop Secret Service on Linux and other Unix).

use crate::AppInfo;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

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

pub use platform::{random, sha256};

/// Where an app's saved sign-in is kept. On Windows the token file holds it, encrypted for this
/// user (DPAPI); on macOS and Linux the secret goes into the login Keychain / desktop keyring
/// under [`service`](Vault::service) and the token file only holds a short marker. Each app has
/// its own (from [`AppInfo::vault_id`]), so signing out of one app leaves the others signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vault {
    service: String,
    label: String,
}

impl Vault {
    /// `<vault_id>.tone3000`, labelled "<name> · TONE3000 sign-in".
    pub fn for_app(app: &AppInfo) -> Vault {
        Vault { service: format!("{}.tone3000", app.vault_id), label: format!("{} · TONE3000 sign-in", app.name) }
    }

    /// The Keychain item's service / the keyring item's `service` attribute.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// The name the Keychain / keyring shows for the item.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Seals `data` (the sign-in); returns what the token file should hold, or `None` if there
    /// is no vault (e.g. no desktop keyring), in which case nothing may be written to disk.
    pub fn protect(&self, data: &[u8]) -> Option<Vec<u8>> {
        let _turn = vault_turn();
        note_write(&self.service);
        platform::protect(self, data)
    }

    /// The sign-in back from what [`protect`](Vault::protect) returned. May ask the user to
    /// unlock the Keychain / keyring: call it off the UI thread.
    pub fn unprotect(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        platform::unprotect(self, sealed)
    }

    /// Removes the secret kept outside the token file (on sign-out). Returns at once: the
    /// Keychain / keyring may ask the user first, so the removal runs on its own thread, and is
    /// skipped if a new sign-in was saved before it got to run.
    pub fn forget(&self) {
        if !platform::KEEPS_SECRET_OUTSIDE_FILE {
            return;
        }
        let ticket = begin_forget(&self.service);
        let vault = self.clone();
        std::thread::spawn(move || {
            let _turn = vault_turn();
            if still_current(&vault.service, ticket) {
                platform::delete(&vault);
            }
        });
    }

    /// Whether `sealed` holds a sign-in, answered without unlocking anything where unlocking
    /// could prompt the user; `None` where the only way to know is [`unprotect`](Vault::unprotect).
    pub fn saved_without_unlocking(&self, sealed: &[u8]) -> Option<bool> {
        platform::saved_without_unlocking(sealed)
    }
}

impl Default for Vault {
    /// The generic app's vault: `fun.askit.openrig.tone3000`, as before `AppInfo` existed.
    fn default() -> Vault {
        Vault::for_app(&AppInfo::generic())
    }
}

/// [`Vault::protect`] in the default vault.
pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    Vault::default().protect(data)
}

/// [`Vault::unprotect`] in the default vault.
pub fn unprotect(sealed: &[u8]) -> Option<Vec<u8>> {
    Vault::default().unprotect(sealed)
}

// Sign-out removes the vault item on a background thread. Without care, a sign-in saved before
// that thread runs would be deleted with it. Every write and every sign-out bumps the vault's
// generation; a removal only goes ahead if nothing happened since its sign-out. Writes and
// removals also take turns, so one can't interleave with the other.

fn generations() -> MutexGuard<'static, HashMap<String, u64>> {
    static GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    GENERATIONS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn vault_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn bump(service: &str) -> u64 {
    let mut generations = generations();
    let n = generations.entry(service.to_string()).or_default();
    *n += 1;
    *n
}

fn note_write(service: &str) {
    bump(service);
}

fn begin_forget(service: &str) -> u64 {
    bump(service)
}

fn still_current(service: &str, ticket: u64) -> bool {
    generations().get(service) == Some(&ticket)
}

/// Pure-Rust SHA-256 (the Linux PKCE hash). Always compiled so Windows and macOS tests check it
/// too, without a Linux runner; those platforms use the OS hash in production.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
#[path = "crypto/sha256_soft.rs"]
mod sha256_soft;

#[cfg(windows)]
#[path = "crypto/windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "crypto/macos.rs"]
mod platform;

#[cfg(all(not(windows), not(target_os = "macos"), not(target_os = "android")))]
#[path = "crypto/linux.rs"]
mod platform;

#[cfg(target_os = "android")]
#[path = "crypto/android.rs"]
mod platform;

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

    #[test]
    fn pkce_challenge_matches_rfc7636_example() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(base64url(&sha256(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random(300).len(), 300);
    }

    #[test]
    fn sha256_matches_fips180_vectors() {
        let hex = |b: [u8; 32]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(hex(sha256(&[b'a'; 1000])), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }

    /// The Linux PKCE hash — must pass on every OS, even when `sha256()` is BCrypt/CommonCrypto.
    #[test]
    fn soft_sha256_matches_fips180_and_pkce() {
        let hex = |b: [u8; 32]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(sha256_soft::sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(sha256_soft::sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(sha256_soft::sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(sha256_soft::sha256(&[b'a'; 1000])),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            base64url(&sha256_soft::sha256(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    /// Not on macOS: a CI runner's Keychain may be locked, and the item would outlive the test.
    #[cfg(windows)]
    #[test]
    fn protect_round_trips() {
        assert_eq!(unprotect(&protect(b"secret").unwrap()).unwrap(), b"secret");
        let vault = Vault::for_app(&AppInfo::new("Test", "t/1", "test.pod-tone3000"));
        assert_eq!(vault.unprotect(&vault.protect(b"secret").unwrap()).unwrap(), b"secret");
        assert_eq!(vault.saved_without_unlocking(b"x"), None);
    }

    /// The default vault keeps the names apps used before `AppInfo`, so their sign-ins survive.
    #[test]
    fn vaults_are_named_per_app() {
        let generic = Vault::default();
        assert_eq!((generic.service(), generic.label()), ("fun.askit.openrig.tone3000", "OpenRig · TONE3000 sign-in"));
        let app = Vault::for_app(&AppInfo::new("OpenRig Standalone", "OpenRig-Standalone/1", "fun.askit.openrig.standalone"));
        assert_eq!((app.service(), app.label()), ("fun.askit.openrig.standalone.tone3000", "OpenRig Standalone · TONE3000 sign-in"));
    }

    /// A sign-in saved after a sign-out, before its removal ran, must survive the removal.
    #[test]
    fn sign_out_removal_skips_a_newer_sign_in() {
        let service = "test.generations";
        let ticket = begin_forget(service);
        assert!(still_current(service, ticket));
        note_write(service);
        assert!(!still_current(service, ticket));
        let again = begin_forget(service);
        assert!(still_current(service, again));
        assert!(still_current(service, again) && !still_current("test.other", again));
    }
}
