//! `platform::prompt` on Android: `OpenRigPrompt` shows Android's own dialog and answers through
//! [`native_result`].

use super::jvm;
use crate::platform::prompt::{push, PromptKind, TextPrompt};
use jni::objects::{JClass, JString, JValue};
use jni::sys::jlong;
use jni::JNIEnv;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

static NEXT: AtomicI64 = AtomicI64::new(1);
/// Tags of the prompts that are up, by id.
static OPEN: Mutex<Option<HashMap<i64, String>>> = Mutex::new(None);

pub(crate) fn available() -> bool {
    jvm::get().is_ok_and(|j| j.prompt.is_some()) && matches!(jvm::activity(), Some((_, true)))
}

pub(crate) fn request(p: TextPrompt) -> Result<(), String> {
    let Some((activity, _)) = jvm::activity() else { return Err("the app isn't on screen".into()) };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id, p.tag.clone());
    let r = jvm::with_env(|env, j| {
        let Some(c) = &j.prompt else { return Ok(false) };
        let (t, i, h) = (env.new_string(&p.title)?, env.new_string(&p.initial)?, env.new_string(&p.hint)?);
        env.call_static_method(
            jvm::class(c),
            "show",
            "(Landroid/app/Activity;JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;ZII)V",
            &[
                JValue::Object(activity.as_obj()),
                JValue::Long(id),
                JValue::Object(&t),
                JValue::Object(&i),
                JValue::Object(&h),
                JValue::Bool(p.multiline.into()),
                JValue::Int(p.max_len.min(i32::MAX as u32) as i32),
                JValue::Int(match p.kind {
                    PromptKind::Text => 0,
                    PromptKind::Number => 1,
                }),
            ],
        )?;
        Ok(true)
    });
    match r {
        Ok(true) => Ok(()),
        Ok(false) | Err(_) => {
            OPEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).remove(&id);
            Err(r.err().unwrap_or_else(|| "this APK has no native text prompt (older core Java)".into()))
        }
    }
}

/// `OpenRigPrompt.nativePromptResult`, on Android's main thread: `text` null when cancelled.
pub(crate) extern "system" fn native_result<'l>(mut env: JNIEnv<'l>, _class: JClass<'l>, id: jlong, text: JString<'l>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = if text.is_null() { None } else { env.get_string(&text).ok().map(String::from) };
        let tag = OPEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).remove(&id);
        if let Some(tag) = tag {
            push(tag, text);
        }
    }));
}
