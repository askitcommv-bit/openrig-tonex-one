//! The app's TONE3000 key: which keys may ship in an app, and the one baked in at build time.
//!
//! TONE3000 gives each app two keys. The publishable one (`t3k_pub_…`) identifies the app in
//! the browser sign-in and is meant to ship inside it; the secret one never leaves the
//! developer. Release builds bake the publishable key in from `TONE3000_PUBLISHABLE_KEY`
//! (see the crate README); this crate's build script refuses to compile anything else in.
//!
//! No `crate::` paths in this file: `build.rs` includes it to run the same check.

/// The build-time variable holding the publishable key.
pub const ENV: &str = "TONE3000_PUBLISHABLE_KEY";

/// What every publishable key starts with.
pub const PUBLISHABLE_PREFIX: &str = "t3k_pub_";

/// Why a key can't be used by an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Nothing entered.
    Empty,
    /// A secret key: it must never be put in an app (or pasted into one).
    Secret,
    /// Not a TONE3000 publishable key.
    NotPublishable,
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            KeyError::Empty => "Enter the TONE3000 publishable key (t3k_pub_…).",
            KeyError::Secret => "That's a secret key: never put it in an app. Use the publishable key (t3k_pub_…).",
            KeyError::NotPublishable => "A TONE3000 publishable key starts with t3k_pub_.",
        })
    }
}

impl std::error::Error for KeyError {}

/// Checks a key an app is given (pasted, read from a file or baked in) and returns it trimmed.
/// Only publishable keys pass; secret keys are named as such so the message can warn.
pub fn check(key: &str) -> Result<&str, KeyError> {
    let key = key.trim();
    let lower = key.to_ascii_lowercase();
    if key.is_empty() {
        Err(KeyError::Empty)
    } else if lower.starts_with("t3k_sec_") || lower.starts_with("t3k_cs_") || lower.contains("_secret") {
        Err(KeyError::Secret)
    } else if !key.starts_with(PUBLISHABLE_PREFIX)
        || key.len() == PUBLISHABLE_PREFIX.len()
        || !key.bytes().all(|b| b.is_ascii_graphic())
    {
        Err(KeyError::NotPublishable)
    } else {
        Ok(key)
    }
}

/// The publishable key baked into this build (`TONE3000_PUBLISHABLE_KEY` when it was
/// compiled), if there was one. Apps fall back to a key the user enters.
pub fn built_in() -> Option<&'static str> {
    option_env!("TONE3000_PUBLISHABLE_KEY").and_then(|k| check(k).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_publishable_keys_pass() {
        assert_eq!(check("  t3k_pub_AbC123\r\n"), Ok("t3k_pub_AbC123"));
        assert_eq!(check(""), Err(KeyError::Empty));
        assert_eq!(check(" \n"), Err(KeyError::Empty));
        for secret in ["t3k_sec_abc", "t3k_cs_abc", "T3K_SEC_abc", "t3k_pub_secret_abc", "my_secret"] {
            assert_eq!(check(secret), Err(KeyError::Secret), "{secret}");
        }
        for wrong in ["t3k_pub_", "pk_live_abc", "t3k_pub_a b", "t3k_pub_a\u{7}", "t3k_pub_é"] {
            assert_eq!(check(wrong), Err(KeyError::NotPublishable), "{wrong:?}");
        }
    }

    #[test]
    fn built_in_key_is_publishable_when_present() {
        if let Some(k) = built_in() {
            assert!(k.starts_with(PUBLISHABLE_PREFIX));
        }
    }
}
