//! Android crypto for sign-in: `/dev/urandom` and the small SHA-256 for PKCE, and the app's vault
//! (`openrig_core::platform::vault`: an Android Keystore key) in place of DPAPI. The token file
//! (app-private storage) holds the sealed sign-in itself; no secret lives outside it.

use crate::crypto::Vault;
use std::io::Read;

pub const KEEPS_SECRET_OUTSIDE_FILE: bool = false;

pub fn random(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut v))
        .expect("reading /dev/urandom failed");
    v
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    super::sha256_soft::sha256(data)
}

pub fn protect(vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    crate::android::seal(vault.service(), data)
}

pub fn unprotect(vault: &Vault, sealed: &[u8]) -> Option<Vec<u8>> {
    crate::android::open(vault.service(), sealed)
}

pub fn delete(_vault: &Vault) {}

/// Opening needs no unlocking here, but it is a Keystore call: answer from the file alone, so
/// the UI thread never waits on it (a file that doesn't open is found out by the worker).
pub fn saved_without_unlocking(sealed: &[u8]) -> Option<bool> {
    Some(!sealed.is_empty())
}
