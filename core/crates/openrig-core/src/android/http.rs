//! [`crate::platform::http`] on Android: calls into `OpenRigHttp` (Java's `HttpURLConnection`).

use crate::platform::http::{DownloadProgress, HttpRequest, HttpResponse, CANCELLED};
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jlong, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// The flat `[name, value, name, value, ...]` header array Java takes (User-Agent included).
fn header_array<'l>(env: &mut JNIEnv<'l>, req: &HttpRequest) -> Result<JObjectArray<'l>, jni::errors::Error> {
    let mut flat: Vec<&str> = Vec::new();
    if !req.user_agent.is_empty() {
        flat.extend(["User-Agent", req.user_agent.as_str()]);
    }
    for (k, v) in &req.headers {
        flat.extend([k.as_str(), v.as_str()]);
    }
    let arr = env.new_object_array(flat.len() as i32, "java/lang/String", JObject::null())?;
    for (i, s) in flat.iter().enumerate() {
        let js = env.new_string(s)?;
        env.set_object_array_element(&arr, i as i32, js)?;
    }
    Ok(arr)
}

fn ms(d: std::time::Duration) -> i32 {
    d.as_millis().clamp(1, i32::MAX as u128) as i32
}

fn opt_string(env: &mut JNIEnv, o: JObject) -> Result<Option<String>, jni::errors::Error> {
    if o.is_null() {
        return Ok(None);
    }
    Ok(Some(env.get_string(&JString::from(o))?.into()))
}

/// Reads an `OpenRigHttp.Response`: `Err` with its `error` when it has one.
fn read_response(env: &mut JNIEnv, r: &JObject) -> Result<Result<HttpResponse, String>, jni::errors::Error> {
    let error = env.get_field(r, "error", "Ljava/lang/String;")?.l()?;
    if let Some(e) = opt_string(env, error)? {
        return Ok(Err(e));
    }
    let status = env.get_field(r, "status", "I")?.i()?;
    let body = env.get_field(r, "body", "[B")?.l()?;
    let body = if body.is_null() { Vec::new() } else { env.convert_byte_array(JByteArray::from(body))? };
    let final_url = env.get_field(r, "finalUrl", "Ljava/lang/String;")?.l()?;
    let final_url = opt_string(env, final_url)?.unwrap_or_default();
    let ct = env.get_field(r, "contentType", "Ljava/lang/String;")?.l()?;
    let content_type = opt_string(env, ct)?;
    // `location` came with core 1.30's Java; an older APK's Response has no such field.
    let location = match env.get_field(r, "location", "Ljava/lang/String;") {
        Ok(v) => opt_string(env, v.l()?)?,
        Err(_) => {
            let _ = env.exception_clear();
            None
        }
    };
    Ok(Ok(HttpResponse { status: status.clamp(0, u16::MAX as i32) as u16, body, final_url, content_type, location }))
}

pub(crate) fn get(req: &HttpRequest) -> Result<HttpResponse, String> {
    super::jvm::with_env(|env, j| {
        let method = env.new_string(&req.method)?;
        let url = env.new_string(&req.url)?;
        let headers = header_array(env, req)?;
        let body = env.byte_array_from_slice(&req.body)?;
        let r = env
            .call_static_method(
                super::jvm::class(&j.http),
                "request",
                "(Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;[BZIII)Lfun/askit/openrig/core/OpenRigHttp$Response;",
                &[
                    JValue::Object(&method),
                    JValue::Object(&url),
                    JValue::Object(&headers),
                    JValue::Object(&body),
                    JValue::Bool(req.follow_redirects.into()),
                    JValue::Int(ms(req.connect_timeout)),
                    JValue::Int(ms(req.read_timeout)),
                    JValue::Int(req.max_bytes.min(i32::MAX as usize) as i32),
                ],
            )?
            .l()?;
        read_response(env, &r)
    })?
}

/// What `nativeProgress` reaches through its token: the caller's cancel flag and callback.
struct ProgressCtx<'a> {
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(DownloadProgress),
}

pub(crate) fn download(
    req: &HttpRequest,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<HttpResponse, String> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut ctx = ProgressCtx { cancel, progress };
    let token = &mut ctx as *mut ProgressCtx as jlong;
    let r = super::jvm::with_env(|env, j| {
        let url = env.new_string(&req.url)?;
        let headers = header_array(env, req)?;
        let d = env.new_string(dest.to_string_lossy())?;
        let r = env
            .call_static_method(
                super::jvm::class(&j.http),
                "download",
                "(Ljava/lang/String;[Ljava/lang/String;IILjava/lang/String;J)Lfun/askit/openrig/core/OpenRigHttp$Response;",
                &[
                    JValue::Object(&url),
                    JValue::Object(&headers),
                    JValue::Int(ms(req.connect_timeout)),
                    JValue::Int(ms(req.read_timeout)),
                    JValue::Object(&d),
                    JValue::Long(token),
                ],
            )?
            .l()?;
        read_response(env, &r)
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    r
}

/// `OpenRigHttp.nativeProgress(token, received, total)`: on the thread that called [`download`],
/// inside that call (Java's download loop runs synchronously on it). Returns false to cancel.
pub(crate) extern "system" fn native_progress<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
    token: jlong,
    received: jlong,
    total: jlong,
) -> jboolean {
    let go_on = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if token == 0 {
            return false;
        }
        // SAFETY: `token` is the `ProgressCtx` on the stack of `download`, which is blocked in the
        // Java call that is calling us, on this same thread; nothing else touches it meanwhile.
        let ctx = unsafe { &mut *(token as *mut ProgressCtx) };
        (ctx.progress)(DownloadProgress { received: received.max(0) as u64, total: (total > 0).then_some(total as u64) });
        !ctx.cancel.load(Ordering::Relaxed)
    }))
    .unwrap_or(false);
    if go_on { JNI_TRUE } else { JNI_FALSE }
}
