//! `platform::take_links` on Android: `OpenRigLinks` hands over each link into the app (a `VIEW`
//! of the app's own scheme) through [`native_link`]; [`app_link`] makes one.

use super::jvm;
use jni::objects::{JClass, JString};
use jni::JNIEnv;
use std::sync::Mutex;

static LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `OpenRigLinks.nativeLink`, on Android's main thread.
pub(crate) extern "system" fn native_link<'l>(mut env: JNIEnv<'l>, _class: JClass<'l>, uri: JString<'l>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Ok(s) = env.get_string(&uri) {
            LINKS.lock().unwrap_or_else(|e| e.into_inner()).push(String::from(s));
            crate::wake::wake();
        }
    }));
}

pub(crate) fn take() -> Vec<String> {
    std::mem::take(&mut *LINKS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The app's package name (its link scheme), read once.
pub(crate) fn package() -> Option<&'static str> {
    static PACKAGE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PACKAGE
        .get_or_init(|| {
            jvm::with_env(|env, j| {
                let p = env.call_method(j.app_context.as_obj(), "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
                Ok(String::from(env.get_string(&JString::from(p))?))
            })
            .ok()
        })
        .as_deref()
}

/// Whether the APK's core Java has `OpenRigLinks` (else links never arrive).
pub(crate) fn available() -> bool {
    jvm::get().is_ok_and(|j| j.links.is_some())
}
