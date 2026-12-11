//! Intents core starts for the app: a web page in the browser, runtime permission prompts, and
//! the app's Android settings screen (all posted to Android's main thread).

use jni::objects::JValue;

/// `ACTION_VIEW` on `url`, posted to Android's main thread (returns at once).
pub fn open_url(url: &str) {
    let r = super::jvm::context().and_then(|ctx| {
        super::jvm::with_env(|env, j| {
            let u = env.new_string(url)?;
            env.call_static_method(
                super::jvm::class(&j.platform),
                "openUrl",
                "(Landroid/content/Context;Ljava/lang/String;)V",
                &[JValue::Object(ctx.as_obj()), JValue::Object(&u)],
            )?;
            Ok(())
        })
    });
    if let Err(e) = r {
        log::warn!("open_url {}: {e}", crate::platform::url_for_log(url));
    }
}

/// Shows Android's `RECORD_AUDIO` permission dialog on the Activity's UI thread.
pub(crate) fn request_record_permission() -> anyhow::Result<()> {
    let (act, _) = super::jvm::activity()
        .ok_or_else(|| anyhow::anyhow!("no Android activity available to request microphone permission"))?;
    let shown = super::jvm::with_env(|env, j| {
        let p = env.new_string("android.permission.RECORD_AUDIO")?;
        let arr = env.new_object_array(1, "java/lang/String", &p)?;
        env.call_static_method(
            super::jvm::class(&j.platform),
            "requestPermissions",
            "(Landroid/content/Context;[Ljava/lang/String;I)Z",
            &[JValue::Object(act.as_obj()), JValue::Object(&arr), JValue::Int(0x0A5D)],
        )?
        .z()
    })
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    if !shown {
        anyhow::bail!("Android context is not an Activity; cannot prompt for microphone permission");
    }
    Ok(())
}

/// Opens Android's App Info / Permissions page for this app on the main thread.
pub(crate) fn open_app_settings() -> anyhow::Result<()> {
    let ctx = super::jvm::context().map_err(|e| anyhow::anyhow!("{e}"))?;
    super::jvm::with_env(|env, j| {
        env.call_static_method(
            super::jvm::class(&j.platform),
            "openAppSettings",
            "(Landroid/content/Context;)V",
            &[JValue::Object(ctx.as_obj())],
        )?;
        Ok(())
    })
    .map_err(|e| anyhow::anyhow!("{e}"))
}
