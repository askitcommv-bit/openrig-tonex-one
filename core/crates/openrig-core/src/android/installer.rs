//! Installing an app update on Android: Rust's side of `fun.askit.openrig.core.OpenRigInstaller`
//! (`PackageInstaller` sessions, the "Install unknown apps" permission, reading an APK before it's
//! installed). The updater's flow is in `updater/android.rs`; this is only the bridge.
//!
//! Everything here that calls into Java blocks for a moment (a binder call, or writing the APK
//! into the session) and runs on the updater's worker threads, except [`open_settings`] (posted to
//! Android's main thread, returns at once) and [`take_event`] / [`take_resumed`] (no Java).

use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::JNIEnv;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Whether the app may install packages ("Install unknown apps").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permission {
    Granted,
    /// The user hasn't allowed it (yet): explain and open the settings screen.
    NotGranted,
    /// The app's manifest lacks `REQUEST_INSTALL_PACKAGES`: Android won't even offer the switch.
    NotDeclared,
}

/// How an APK's signing certificate compares with the installed app's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signer {
    Same,
    Different,
    /// Android couldn't tell (it then checks at install time anyway).
    Unknown,
}

/// What Android reads from a downloaded APK, plus its SHA-256.
#[derive(Debug, Clone)]
pub(crate) struct ApkInfo {
    /// The APK is for this app (same package name).
    pub same_package: bool,
    pub package: String,
    pub version_code: i64,
    pub signer: Signer,
    /// Lowercase hex.
    pub sha256: String,
}

/// An answer from Android's installer (`PackageInstaller.EXTRA_STATUS`, `-1` for "the user is
/// being asked"), with its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallEvent {
    pub status: i32,
    pub message: Option<String>,
}

static EVENTS: Mutex<VecDeque<InstallEvent>> = Mutex::new(VecDeque::new());
static RESUMED: AtomicBool = AtomicBool::new(false);

/// `OpenRigInstaller`, or a JNI error when the APK lacks it (with_env turns it into a message).
fn installer_class(j: &super::jvm::Jvm) -> Result<&GlobalRef, jni::errors::Error> {
    j.installer.as_ref().ok_or(jni::errors::Error::JavaException)
}

/// The application, once core's Java is there with `OpenRigInstaller`.
fn context() -> Result<GlobalRef, String> {
    let j = super::jvm::get()?;
    if j.installer.is_none() {
        return Err("this APK lacks fun.askit.openrig.core.OpenRigInstaller (core's Java helpers older than openrig-core 1.27.0)".into());
    }
    Ok(j.app_context.clone())
}

pub(crate) fn permission() -> Result<Permission, String> {
    let ctx = context()?;
    let code = super::jvm::with_env(|env, j| {
        env.call_static_method(
            super::jvm::class(installer_class(j)?),
            "canInstall",
            "(Landroid/content/Context;)I",
            &[JValue::Object(ctx.as_obj())],
        )?
        .i()
    })?;
    Ok(match code {
        1 => Permission::Granted,
        2 => Permission::NotDeclared,
        _ => Permission::NotGranted,
    })
}

/// Opens Android's "Install unknown apps" screen for this app, from the activity so Back returns
/// to it. Returns at once.
pub(crate) fn open_settings() {
    let r = super::jvm::context().and_then(|ctx| {
        super::jvm::with_env(|env, j| {
            env.call_static_method(
                super::jvm::class(installer_class(j)?),
                "openSettings",
                "(Landroid/content/Context;)V",
                &[JValue::Object(ctx.as_obj())],
            )?;
            Ok(())
        })
    });
    if let Err(e) = r {
        log::warn!("install settings: {e}");
    }
}

/// The installed app's versionCode, and its package name.
pub(crate) fn installed() -> Result<(i64, String), String> {
    let ctx = context()?;
    super::jvm::with_env(|env, j| {
        let code = env
            .call_static_method(
                super::jvm::class(installer_class(j)?),
                "installedVersionCode",
                "(Landroid/content/Context;)J",
                &[JValue::Object(ctx.as_obj())],
            )?
            .j()?;
        let pkg = env
            .call_static_method(
                super::jvm::class(installer_class(j)?),
                "packageName",
                "(Landroid/content/Context;)Ljava/lang/String;",
                &[JValue::Object(ctx.as_obj())],
            )?
            .l()?;
        let pkg = opt_string(env, pkg)?.unwrap_or_default();
        Ok((code, pkg))
    })
}

fn opt_string(env: &mut JNIEnv, o: JObject) -> Result<Option<String>, jni::errors::Error> {
    if o.is_null() {
        return Ok(None);
    }
    Ok(Some(env.get_string(&JString::from(o))?.into()))
}

/// Reads the APK at `path` the way Android will install it (package, versionCode, signer) and
/// hashes it (streamed, not loaded into memory).
pub(crate) fn inspect(path: &Path) -> Result<ApkInfo, String> {
    let ctx = context()?;
    let r = super::jvm::with_env(|env, j| {
        let p = env.new_string(path.to_string_lossy())?;
        let info = env
            .call_static_method(
                super::jvm::class(installer_class(j)?),
                "inspect",
                "(Landroid/content/Context;Ljava/lang/String;)Lfun/askit/openrig/core/OpenRigInstaller$ApkInfo;",
                &[JValue::Object(ctx.as_obj()), JValue::Object(&p)],
            )?
            .l()?;
        let error = env.get_field(&info, "error", "Ljava/lang/String;")?.l()?;
        if let Some(e) = opt_string(env, error)? {
            return Ok(Err(e));
        }
        let package = env.get_field(&info, "packageName", "Ljava/lang/String;")?.l()?;
        let package = opt_string(env, package)?.unwrap_or_default();
        let same_package = env.get_field(&info, "samePackage", "Z")?.z()?;
        let version_code = env.get_field(&info, "versionCode", "J")?.j()?;
        let signer = match env.get_field(&info, "signer", "I")?.i()? {
            1 => Signer::Same,
            2 => Signer::Different,
            _ => Signer::Unknown,
        };
        let sha = env.get_field(&info, "sha256", "Ljava/lang/String;")?.l()?;
        let sha256 = opt_string(env, sha)?.unwrap_or_default();
        Ok(Ok(ApkInfo { same_package, package, version_code, signer, sha256 }))
    })?;
    r
}

/// Writes the APK into a `PackageInstaller` session and commits it. Android answers later through
/// the activity ([`take_event`]): the user's confirmation, success (this process then ends) or why
/// not. `Err` when the session couldn't even be committed.
pub(crate) fn install(path: &Path) -> Result<(), String> {
    let ctx = context()?;
    let error = super::jvm::with_env(|env, j| {
        let p = env.new_string(path.to_string_lossy())?;
        let e = env
            .call_static_method(
                super::jvm::class(installer_class(j)?),
                "install",
                "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(ctx.as_obj()), JValue::Object(&p)],
            )?
            .l()?;
        opt_string(env, e)
    })?;
    match error {
        None => Ok(()),
        Some(e) => Err(e),
    }
}

/// The installer's next answer, if one came.
pub(crate) fn take_event() -> Option<InstallEvent> {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
}

/// Whether the activity came back to the foreground since the last call.
pub(crate) fn take_resumed() -> bool {
    RESUMED.swap(false, Ordering::AcqRel)
}

/// `OpenRigInstaller.nativeInstallStatus`, on Android's main thread.
pub(crate) extern "system" fn native_install_status<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    status: jint,
    message: JString<'l>,
) {
    let message = if message.is_null() { None } else { env.get_string(&message).ok().map(String::from) };
    let _ = std::panic::catch_unwind(move || {
        log::info!("installer: status {status} {}", message.as_deref().unwrap_or(""));
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push_back(InstallEvent { status, message });
        crate::wake::wake();
    });
}

/// `OpenRigInstaller.nativeResumed`, on Android's main thread (the activity's `onResume`).
pub(crate) extern "system" fn native_resumed<'l>(_env: JNIEnv<'l>, _class: JClass<'l>) {
    let _ = std::panic::catch_unwind(|| {
        RESUMED.store(true, Ordering::Release);
        crate::wake::wake();
    });
}
