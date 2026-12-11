//! macOS crypto for sign-in: `getentropy` and CommonCrypto SHA-256 (both in libSystem) for
//! PKCE, and the login Keychain in place of DPAPI. `protect` puts the sign-in in a Keychain
//! item and returns a short marker for the token file; `unprotect` reads the item back when it
//! sees that marker. So the secret never sits in a file, and callers stay platform-neutral.
//! Each app's item is its own: service and label come from its [`Vault`].

#![allow(non_upper_case_globals)]

use super::Vault;
use std::ffi::c_void;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFDataRef = *const c_void;
type CFIndex = isize;
type OSStatus = i32;

const errSecSuccess: OSStatus = 0;
const errSecItemNotFound: OSStatus = -25300;
const errSecDuplicateItem: OSStatus = -25299;
const kCFStringEncodingUTF8: u32 = 0x0800_0100;

/// What the token file holds on macOS: the secret itself is in the Keychain.
const MARKER: &[u8] = b"openrig-keychain:v1";
const ACCOUNT: &str = "sign-in";

/// The secret lives in the Keychain; the token file only holds [`MARKER`].
pub const KEEPS_SECRET_OUTSIDE_FILE: bool = true;

extern "C" {
    fn getentropy(buf: *mut c_void, len: usize) -> i32;
    fn CC_SHA256(data: *const c_void, len: u32, md: *mut u8) -> *mut u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFBooleanTrue: CFTypeRef;
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const std::ffi::c_char, encoding: u32) -> CFStringRef;
    fn CFDataCreate(alloc: *const c_void, bytes: *const u8, len: CFIndex) -> CFDataRef;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    fn CFDataGetLength(data: CFDataRef) -> CFIndex;
    fn CFDictionaryCreate(
        alloc: *const c_void,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecClass: CFStringRef;
    static kSecClassGenericPassword: CFStringRef;
    static kSecAttrService: CFStringRef;
    static kSecAttrAccount: CFStringRef;
    static kSecAttrLabel: CFStringRef;
    static kSecValueData: CFStringRef;
    static kSecReturnData: CFStringRef;
    fn SecItemAdd(attributes: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemUpdate(query: CFDictionaryRef, attributes: CFDictionaryRef) -> OSStatus;
    fn SecItemCopyMatching(query: CFDictionaryRef, result: *mut CFTypeRef) -> OSStatus;
    fn SecItemDelete(query: CFDictionaryRef) -> OSStatus;
}

/// Owns one Core Foundation reference.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we hold exactly one reference.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(s: &str) -> Cf {
    let c = std::ffi::CString::new(s).expect("no NUL");
    // SAFETY: NUL-terminated input; result owned by `Cf`.
    Cf(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) })
}

fn cf_data(bytes: &[u8]) -> Cf {
    // SAFETY: copies `bytes`; result owned by `Cf`.
    Cf(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as CFIndex) })
}

fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> Cf {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    // SAFETY: the dictionary retains every key and value; result owned by `Cf`.
    Cf(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        )
    })
}

/// Runs `f` with the attributes that identify the vault's one Keychain item.
fn with_item<R>(vault: &Vault, f: impl FnOnce(&[(CFTypeRef, CFTypeRef)]) -> R) -> R {
    let (service, account) = (cf_str(vault.service()), cf_str(ACCOUNT));
    // SAFETY: Security's constant keys are valid for the life of the process.
    let base = unsafe {
        [(kSecClass, kSecClassGenericPassword), (kSecAttrService, service.0), (kSecAttrAccount, account.0)]
    };
    f(&base)
}

pub fn random(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    for chunk in v.chunks_mut(256) {
        // SAFETY: getentropy fills at most 256 bytes of `chunk`.
        let r = unsafe { getentropy(chunk.as_mut_ptr().cast(), chunk.len()) };
        assert_eq!(r, 0, "getentropy failed");
    }
    v
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    assert!(data.len() <= u32::MAX as usize, "input too large");
    let mut out = [0u8; 32];
    // SAFETY: hashes `data` into the 32-byte `out`.
    unsafe { CC_SHA256(data.as_ptr().cast(), data.len() as u32, out.as_mut_ptr()) };
    out
}

/// Stores the sign-in in the login Keychain; returns what the token file should hold.
pub fn protect(vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    let value = cf_data(data);
    let label = cf_str(vault.label());
    let ok = with_item(vault, |item| {
        // SAFETY: dictionaries built from live CF objects; Security copies what it keeps.
        unsafe {
            let query = dict(item);
            let update = dict(&[(kSecValueData, value.0)]);
            match SecItemUpdate(query.0, update.0) {
                errSecSuccess => true,
                errSecItemNotFound => {
                    let mut attrs = item.to_vec();
                    attrs.push((kSecValueData, value.0));
                    attrs.push((kSecAttrLabel, label.0));
                    let add = dict(&attrs);
                    matches!(SecItemAdd(add.0, std::ptr::null_mut()), errSecSuccess | errSecDuplicateItem)
                }
                _ => false,
            }
        }
    });
    ok.then(|| MARKER.to_vec())
}

/// Reads the sign-in back from the Keychain when the token file holds our marker.
pub fn unprotect(vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    if data != MARKER {
        return None;
    }
    with_item(vault, |item| {
        let mut query = item.to_vec();
        // SAFETY: constant keys; the copied CFData result is released by `Cf`.
        unsafe {
            query.push((kSecReturnData, kCFBooleanTrue));
            let query = dict(&query);
            let mut out: CFTypeRef = std::ptr::null();
            if SecItemCopyMatching(query.0, &mut out) != errSecSuccess || out.is_null() {
                return None;
            }
            let out = Cf(out);
            let len = CFDataGetLength(out.0);
            Some(std::slice::from_raw_parts(CFDataGetBytePtr(out.0), len.max(0) as usize).to_vec())
        }
    })
}

/// Removes the Keychain item (on sign-out). Blocking, and the Keychain may ask the user first:
/// `Vault::forget` runs it on its own thread.
pub fn delete(vault: &Vault) {
    with_item(vault, |item| {
        // SAFETY: query dictionary built from live CF objects.
        unsafe { SecItemDelete(dict(item).0) };
    })
}

/// The token file only holds the marker; the secret's presence is decided by the file alone,
/// so nothing touches the Keychain (no prompt) just to show "signed in".
pub fn saved_without_unlocking(sealed: &[u8]) -> Option<bool> {
    Some(sealed == MARKER)
}
