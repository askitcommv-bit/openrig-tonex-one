//! `platform::motion` on Android: `OpenRigMotion` reads the game rotation vector on a sensor
//! thread and calls [`native_tilt`] about 100 times a second.

use super::jvm;
use crate::platform::motion::Tilt;
use jni::objects::{JClass, JValue};
use jni::sys::{jfloat, jlong};
use jni::JNIEnv;
use std::sync::Mutex;

static LATEST: Mutex<Option<Tilt>> = Mutex::new(None);

pub(crate) extern "system" fn native_tilt<'l>(_env: JNIEnv<'l>, _class: JClass<'l>, pitch: jfloat, roll: jfloat, nanos: jlong) {
    let _ = std::panic::catch_unwind(|| {
        *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Tilt { pitch, roll, nanos: nanos as u64 });
        crate::wake::wake();
    });
}

fn call_bool(name: &str) -> bool {
    jvm::with_env(|env, j| {
        let Some(c) = &j.motion else { return Ok(false) };
        env.call_static_method(jvm::class(c), name, "(Landroid/content/Context;)Z", &[JValue::Object(j.app_context.as_obj())])?.z()
    })
    .unwrap_or_else(|e| {
        log::warn!("OpenRigMotion.{name}: {e}");
        false
    })
}

pub(crate) fn available() -> bool {
    call_bool("available")
}

pub(crate) fn start() -> bool {
    call_bool("start")
}

pub(crate) fn stop() {
    let _ = jvm::with_env(|env, j| {
        if let Some(c) = &j.motion {
            env.call_static_method(jvm::class(c), "stop", "()V", &[])?;
        }
        Ok(())
    });
    *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn latest() -> Option<Tilt> {
    *LATEST.lock().unwrap_or_else(|e| e.into_inner())
}
