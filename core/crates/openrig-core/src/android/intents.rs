//! Intents core starts for the app: a web page in the browser.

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
