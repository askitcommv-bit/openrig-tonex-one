//! `platform::vault` on Android: `OpenRigVault` (Android Keystore, AES-256-GCM).

use super::jvm;
use jni::objects::{JByteArray, JValue};

pub(crate) fn available() -> bool {
    jvm::get().is_ok_and(|j| j.vault.is_some())
}

/// Calls `OpenRigVault.<method>(name, data)`, which answers a byte array or null.
fn call(method: &str, name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let r = jvm::with_env(|env, j| {
        let Some(c) = &j.vault else { return Ok(None) };
        let n = env.new_string(name)?;
        let d = env.byte_array_from_slice(data)?;
        let out = env.call_static_method(jvm::class(c), method, "(Ljava/lang/String;[B)[B", &[JValue::Object(&n), JValue::Object(&d)])?.l()?;
        if out.is_null() {
            return Ok(Some(None));
        }
        Ok(Some(Some(env.convert_byte_array(JByteArray::from(out))?)))
    })?;
    match r {
        None => Err("this APK has no vault (older core Java)".into()),
        Some(None) => Err(format!("the Android Keystore couldn't {method} it")),
        Some(Some(v)) => Ok(v),
    }
}

pub(crate) fn seal(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    call("seal", name, data)
}

pub(crate) fn open(name: &str, sealed: &[u8]) -> Result<Vec<u8>, String> {
    call("open", name, sealed)
}

pub(crate) fn forget(name: &str) {
    let name = name.to_string();
    // Keystore calls can be slow: never on the caller's (maybe UI) thread.
    let _ = std::thread::Builder::new().name("openrig-vault".into()).spawn(move || {
        let r = jvm::with_env(|env, j| {
            if let Some(c) = &j.vault {
                let n = env.new_string(&name)?;
                env.call_static_method(jvm::class(c), "forget", "(Ljava/lang/String;)V", &[JValue::Object(&n)])?;
            }
            Ok(())
        });
        if let Err(e) = r {
            log::warn!("vault forget: {e}");
        }
    });
}
