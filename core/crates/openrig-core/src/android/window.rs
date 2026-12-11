//! `platform::window` and `platform::haptic` on Android, through `OpenRigWindow`. Each call posts
//! to Android's main thread and returns at once.

use super::jvm;
use crate::platform::window::Orientation;
use crate::platform::Haptic;
use jni::objects::JValue;

/// Calls `OpenRigWindow.<name>(Activity, ...)` with the current activity.
fn with_activity(name: &str, sig: &str, arg: JValue) {
    let Some((activity, _)) = jvm::activity() else { return };
    let r = jvm::with_env(|env, j| {
        let Some(c) = &j.window else { return Ok(()) };
        env.call_static_method(jvm::class(c), name, sig, &[JValue::Object(activity.as_obj()), arg])?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("OpenRigWindow.{name}: {e}");
    }
}

pub(crate) fn set_orientation(o: Orientation) {
    let v = match o {
        Orientation::Any => 0,
        Orientation::Landscape => 1,
        Orientation::Portrait => 2,
    };
    with_activity("setOrientation", "(Landroid/app/Activity;I)V", JValue::Int(v));
}

pub(crate) fn set_immersive(on: bool) {
    with_activity("setImmersive", "(Landroid/app/Activity;Z)V", JValue::Bool(on.into()));
}

pub(crate) fn set_keep_screen_on(on: bool) {
    with_activity("setKeepScreenOn", "(Landroid/app/Activity;Z)V", JValue::Bool(on.into()));
}

pub(crate) fn haptic(h: Haptic) {
    let kind = match h {
        Haptic::Tick => 0,
        Haptic::Click => 1,
    };
    let r = jvm::with_env(|env, j| {
        let Some(c) = &j.window else { return Ok(()) };
        env.call_static_method(jvm::class(c), "haptic", "(Landroid/content/Context;I)V", &[JValue::Object(j.app_context.as_obj()), JValue::Int(kind)])?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("haptic: {e}");
    }
}

/// `platform::share_text`: Android's share sheet.
pub(crate) fn share_text(subject: &str, text: &str) -> bool {
    let Some((activity, _)) = jvm::activity() else { return false };
    let r = jvm::with_env(|env, j| {
        let Some(c) = &j.share else { return Ok(false) };
        let (s, t) = (env.new_string(subject)?, env.new_string(text)?);
        env.call_static_method(
            jvm::class(c),
            "shareText",
            "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(activity.as_obj()), JValue::Object(&s), JValue::Object(&t)],
        )?;
        Ok(true)
    });
    r.unwrap_or_else(|e| {
        log::warn!("share: {e}");
        false
    })
}
