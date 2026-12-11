//! Where an OpenRig app keeps its files on Android, set up before anything reads them.
//!
//! - **Data** (`store::data_dir_for`, so every setting, setlist, backup and log): the app-specific
//!   *external* files folder, `Android/data/<package>/files`. It needs no permission, is removed
//!   with the app like the internal one, and, unlike the internal one, the user can reach it: over
//!   USB from a computer (copy backups off, send `crash.log`) and, through core's documents
//!   provider, in the Files app and every file picker. If there is no external storage (or it
//!   can't be written), the internal files folder (`/data/data/<package>/files`) is used instead.
//! - **Temp** (`std::env::temp_dir`, `TMPDIR`): `<cache>/tmp`. Android's default,
//!   `/data/local/tmp`, isn't writable by apps.
//! - **HOME**: the internal files folder (Android sets none).
//!
//! Done through the environment variables `store` and std already read (`XDG_DATA_HOME`, `TMPDIR`,
//! `HOME`), at the very start, before the app's threads.

use super::AndroidApp;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static CACHE: OnceLock<PathBuf> = OnceLock::new();

/// The app's cache folder, once [`set_up`] ran (`Context.getCacheDir()`).
pub(crate) fn cache() -> Option<&'static Path> {
    CACHE.get().map(PathBuf::as_path)
}

pub(crate) struct Dirs {
    /// What `XDG_DATA_HOME` now points at.
    pub data_root: PathBuf,
    /// Whether that's the internal fallback.
    pub internal_fallback: bool,
    /// The app's cache folder (`Context.getCacheDir()`).
    pub cache: PathBuf,
}

pub(crate) fn set_up(app: &AndroidApp) -> Dirs {
    let internal = app.internal_data_path();
    let external = app.external_data_path().filter(|d| writable(d));
    let internal_fallback = external.is_none();
    let data_root = external
        .or_else(|| internal.clone())
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/openrig"));
    let cache = java_cache_dir()
        .or_else(|| internal.as_ref().and_then(|i| i.parent()).map(|p| p.join("cache")))
        .unwrap_or_else(|| data_root.join("cache"));
    let tmp = cache.join("tmp");
    let _ = std::fs::create_dir_all(&tmp);
    std::env::remove_var("APPDATA");
    std::env::set_var("XDG_DATA_HOME", &data_root);
    std::env::set_var("TMPDIR", &tmp);
    std::env::set_var("HOME", internal.as_deref().unwrap_or(&data_root));
    let _ = CACHE.set(cache.clone());
    Dirs { data_root, internal_fallback, cache }
}

fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".openrig-write-probe");
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn java_cache_dir() -> Option<PathBuf> {
    super::jvm::with_env(|env, j| {
        let s = env
            .call_static_method(
                super::jvm::class(&j.platform),
                "cacheDir",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[jni::objects::JValue::Object(j.app_context.as_obj())],
            )?
            .l()?;
        if s.is_null() {
            return Ok(None);
        }
        let s: String = env.get_string(&jni::objects::JString::from(s))?.into();
        Ok(Some(PathBuf::from(s)))
    })
    .ok()
    .flatten()
}
