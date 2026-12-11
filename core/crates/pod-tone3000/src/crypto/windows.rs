//! Windows crypto for sign-in: BCrypt random bytes and SHA-256 for PKCE, and DPAPI so the saved
//! sign-in can only be read by this Windows user. DPAPI keeps nothing outside the token file.

use super::Vault;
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

/// The secret lives in the token file itself, encrypted for this Windows user.
pub const KEEPS_SECRET_OUTSIDE_FILE: bool = false;

pub fn protect(_vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, true)
}

pub fn unprotect(_vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, false)
}

/// Nothing to remove outside the token file.
pub fn delete(_vault: &Vault) {}

/// DPAPI unlocks silently, so callers just unlock to find out.
pub fn saved_without_unlocking(_sealed: &[u8]) -> Option<bool> {
    None
}
