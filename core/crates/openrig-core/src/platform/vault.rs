//! Small secrets (a sign-in token) kept encrypted at rest under a key the OS guards. On Android
//! that's an AES-256-GCM key in the Android Keystore, one per `name`, made on first use and never
//! readable by the app itself (helper `fun.askit.openrig.core.OpenRigVault`): a sealed blob copied
//! off the device can't be opened. Desktop has no vault here (`Err`): apps there use the OS's own
//! (DPAPI, Keychain, Secret Service), as `pod-tone3000` does.
//!
//! The calls talk to the Keystore, which can take tens of milliseconds: make them from a worker
//! thread. Nothing here logs the data.
//!
//! ```ignore
//! let sealed = platform::vault::seal("tone3000", &token_bytes)?;   // write `sealed` to a file
//! let token = platform::vault::open("tone3000", &sealed)?;
//! ```

/// What every sealed blob starts with, so a file that isn't one is told apart at once.
pub const MAGIC: &[u8] = b"ORV1";

/// Whether [`seal`] can work here (Android with core's Java in the APK).
pub fn available() -> bool {
    #[cfg(target_os = "android")]
    return crate::android::vault::available();
    #[cfg(not(target_os = "android"))]
    false
}

/// `data` sealed under `name`'s key (made if there is none yet).
pub fn seal(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "android")]
    return crate::android::vault::seal(name, data).map(|s| [MAGIC, &s].concat());
    #[cfg(not(target_os = "android"))]
    {
        let _ = (name, data);
        Err("no vault on this platform".into())
    }
}

/// What [`seal`] sealed under `name`. `Err` when it isn't a sealed blob, the key is gone
/// ([`forget`], or the app's data was cleared) or the blob was changed.
pub fn open(name: &str, sealed: &[u8]) -> Result<Vec<u8>, String> {
    let Some(body) = sealed.strip_prefix(MAGIC) else { return Err("not a sealed blob".into()) };
    #[cfg(target_os = "android")]
    return crate::android::vault::open(name, body);
    #[cfg(not(target_os = "android"))]
    {
        let _ = (name, body);
        Err("no vault on this platform".into())
    }
}

/// Whether `sealed` looks like what [`seal`] returns (without opening it).
pub fn is_sealed(sealed: &[u8]) -> bool {
    sealed.len() > MAGIC.len() && sealed.starts_with(MAGIC)
}

/// Deletes `name`'s key, so nothing sealed under it opens again. Returns at once.
pub fn forget(name: &str) {
    #[cfg(target_os = "android")]
    crate::android::vault::forget(name);
    #[cfg(not(target_os = "android"))]
    let _ = name;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sealed_blobs_are_recognised() {
        assert!(is_sealed(b"ORV1x"));
        assert!(!is_sealed(b"ORV1"));
        assert!(!is_sealed(b"{\"access_token\":1}"));
        assert!(open("t", b"plain").is_err());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn desktop_has_no_vault() {
        assert!(!available());
        assert!(seal("t", b"x").is_err());
    }
}
