//! The app's own files in the system picker and the Files app.
//!
//! From Android 11, `Android/data/<package>` (where the app keeps its data, see [`super::dirs`]) is
//! hidden from the system file picker and most Files apps. Core's `DocumentsProvider`
//! (`fun.askit.openrig.core.OpenRigDocuments`) shows the app's data folder there as a storage
//! location named after the product, so the user can open the app's own backups and exports from
//! any picker (this app's file dialogs included), copy files in and out, and send `crash.log`.
//!
//! The provider runs in the app's process even when the app isn't open (another app's picker can
//! start it), so its root and title are saved in the app's preferences by [`configure`] at every
//! start, not handed over in memory.

use jni::objects::{JString, JValue};
use std::path::Path;

/// Saves the provider's root folder and title (called at start, off the UI thread).
pub(crate) fn configure(root: &Path, title: &str) {
    let r = super::jvm::with_env(|env, j| {
        let root = env.new_string(root.to_string_lossy())?;
        let title = env.new_string(title)?;
        env.call_static_method(
            super::jvm::class(&j.documents),
            "configure",
            "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(j.app_context.as_obj()), JValue::Object(&root), JValue::Object(&title)],
        )?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("documents provider: can't configure: {e}");
    }
}

/// [`crate::platform::open_folder`] on Android: the Files app at `path` inside the app's files.
pub fn open_folder(path: &Path) -> Result<(), String> {
    let ctx = super::jvm::context()?;
    let err = super::jvm::with_env(|env, j| {
        let p = env.new_string(path.to_string_lossy())?;
        let e = env
            .call_static_method(
                super::jvm::class(&j.documents),
                "openFolder",
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(ctx.as_obj()), JValue::Object(&p)],
            )?
            .l()?;
        if e.is_null() {
            return Ok(None);
        }
        Ok(Some(env.get_string(&JString::from(e))?.into()))
    })?;
    match err {
        None => Ok(()),
        Some(e) => Err(e),
    }
}
