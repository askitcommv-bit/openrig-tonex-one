//! OpenRig apps on Android: [`crate::run_app_android`] runs the same [`RigModule`] as desktop,
//! inside eframe on Android's NativeActivity.
//!
//! # What the app provides
//!
//! The whole entry point:
//!
//! ```ignore
//! #[cfg(target_os = "android")]
//! #[no_mangle]
//! fn android_main(app: openrig_core::android::AndroidApp) {
//!     let _ = openrig_core::run_app_android::<MyRig>(app);
//! }
//! ```
//!
//! built as a `cdylib`, plus, in its APK:
//!
//! 1. **Core's Java helpers**, compiled and dexed with the app's other Java:
//!    `crates/openrig-core/android/java/**.java` (with openrig-midi's `android/java/**.java`).
//!    `javac --release 11 -classpath <sdk>/platforms/android-NN/android.jar`.
//! 2. **AndroidManifest.xml**:
//!
//! ```xml
//! <uses-permission android:name="android.permission.INTERNET" />
//! <!-- In-app updates (core's updater): install the release's APK, without Android's confirm
//!      dialog on Android 12+ once the app installed itself before. -->
//! <uses-permission android:name="android.permission.REQUEST_INSTALL_PACKAGES" />
//! <uses-permission android:name="android.permission.UPDATE_PACKAGES_WITHOUT_USER_ACTION" />
//!
//! <!-- android:enableOnBackInvokedCallback: Back reaches core through OnBackInvokedCallback on
//!      Android 13+ (the predictive-back route); without it, through the key and onBackPressed. -->
//! <application ... android:hasCode="true" android:enableOnBackInvokedCallback="true">
//!     <!-- Core's activity: NativeActivity plus file dialog results and Back. -->
//!     <activity
//!         android:name="fun.askit.openrig.core.OpenRigActivity"
//!         android:exported="true"
//!         android:launchMode="singleTask"
//!         android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|density|uiMode">
//!         <meta-data android:name="android.app.lib_name" android:value="<the cdylib's name>" />
//!         <intent-filter>
//!             <action android:name="android.intent.action.MAIN" />
//!             <category android:name="android.intent.category.LAUNCHER" />
//!         </intent-filter>
//!     </activity>
//!     <!-- The app's files in the system picker and the Files app. The authority must be
//!          "<package>.openrig.documents". -->
//!     <provider
//!         android:name="fun.askit.openrig.core.OpenRigDocuments"
//!         android:authorities="<package>.openrig.documents"
//!         android:exported="true"
//!         android:grantUriPermissions="true"
//!         android:permission="android.permission.MANAGE_DOCUMENTS">
//!         <intent-filter>
//!             <action android:name="android.content.action.DOCUMENTS_PROVIDER" />
//!         </intent-filter>
//!     </provider>
//! </application>
//! ```
//!
//! Permissions: `INTERNET` (support wall, updates, [`crate::platform::http`]);
//! `REQUEST_INSTALL_PACKAGES` (the updater installs the new APK; without it Android doesn't even
//! offer the "Install unknown apps" switch, and the updater says so) and
//! `UPDATE_PACKAGES_WITHOUT_USER_ACTION` (Android 13+: updates without the confirm dialog once
//! the app is its own installer of record; without it Android simply asks every time). Nothing
//! for files: the Storage Access Framework and the app's own folders need no permission. The
//! Bluetooth ones are openrig-midi's (see `openrig_midi::android`).
//!
//! The updater needs nothing else in the manifest: the installer answers through an intent to
//! `OpenRigActivity` (`singleTask`, as above), and the APK is streamed into a `PackageInstaller`
//! session (no FileProvider). Releases must carry `<exe_prefix><version>-android.<N>.apk` and its
//! `.sha256`, signed with the same key as the installed app.
//!
//! # Opt-in extras (1.28)
//!
//! Nothing below changes an app that doesn't call it:
//!
//! - [`crate::platform::window`]: orientation lock, immersive mode (bars hidden, a swipe shows
//!   them), keep-screen-on (core turns it on at start; an app may turn it off).
//! - [`crate::platform::haptic`]: a tick or a click. Needs
//!   `<uses-permission android:name="android.permission.VIBRATE" />`.
//! - [`crate::platform::prompt`]: Android's own text dialog (every keyboard and language), answered
//!   later like a file dialog. Until a real IME bridge exists, use it for any text the user types.
//! - [`crate::platform::share_text`]: the share sheet.
//! - [`crate::files::take_opened`] (feature `files`): files opened or shared with the app from other
//!   apps, if the manifest asks for them with an intent filter on the activity, e.g.
//!   `<intent-filter><action android:name="android.intent.action.VIEW" /><category
//!   android:name="android.intent.category.DEFAULT" /><category
//!   android:name="android.intent.category.BROWSABLE" /><data android:scheme="content"
//!   android:mimeType="application/json" /></intent-filter>`.
//! - [`crate::platform::motion`]: the device's tilt (game rotation vector, else the accelerometer).
//! - [`crate::platform::take_links`]: links into the app ([`crate::platform::app_link`], e.g. a
//!   sign-in page's "Back to the app"), if the manifest has the intent filter for the app's own
//!   scheme (its package name).
//! - [`crate::platform::vault`]: secrets sealed with an Android Keystore key.
//! - [`crate::text_field`]: egui text fields that type through [`crate::platform::prompt`].
//!
//! Keep `configChanges` as above: a rotation or keyboard change must not recreate the activity
//! (a file dialog's answer would go to a dead activity, and the app would restart).
//!
//! # What core does at start ([`crate::run_app_android`])
//!
//! - Points the data, temp and home folders at the app's storage ([`dirs`]): data in the external
//!   app-specific folder (reachable over USB and in the Files app), internal as the fallback.
//! - Logs to logcat under the product name; a panic goes to logcat and to `crash.log` in the data
//!   folder.
//! - Registers the activity with openrig-midi (Bluetooth permission prompts).
//! - Keeps the screen on (Android otherwise sleeps the screen and some vendors then freeze the app).
//! - Keeps the UI out of the visible system bars, the display cutout and the soft keyboard on all
//!   four sides, from the window's insets as Java reports them ([`insets`]; NativeActivity's
//!   content rectangle until then). Right on edge-to-edge windows (targetSdk 35).
//! - Shows the app's data folder in the Files app and file pickers (provider, [`documents`]).
//! - Skips the single-instance guard (Android runs one task, `singleTask`) and window geometry.
//! - Runs the updater as on desktop (check at start, and on return to the foreground after 24 h),
//!   installing the release's APK for the app through `PackageInstaller` (`updater/android.rs`).
//! - Back: closes the top core modal, else the app's [`RigModule::on_back`], else moves the app to
//!   the background ([`back`]). The activity is never finished by Back.
//!
//! Suspend / resume (Home, a file dialog, the lock screen): eframe drops the GL surface on
//! suspend and makes a new one on resume; no frame runs while suspended. Worker threads (device
//! link, downloads) keep running, and anything they finish wakes the UI for when it's back.
//!
//! [`RigModule`]: crate::RigModule
//! [`RigModule::on_back`]: crate::RigModule::on_back

pub(crate) mod back;
mod crash;
pub(crate) mod dirs;
pub(crate) mod documents;
#[cfg(feature = "files")]
pub(crate) mod files;
pub(crate) mod http;
pub(crate) mod insets;
pub(crate) mod installer;
pub(crate) mod intents;
pub(crate) mod jvm;
pub(crate) mod links;
pub(crate) mod motion;
pub(crate) mod prompt;
pub(crate) mod vault;
pub(crate) mod window;

pub use jvm::{ACTIVITY_CLASS, DOCUMENTS_CLASS};
/// The NativeActivity app handle `android_main` receives (android-activity, through winit).
pub use winit::platform::android::activity::AndroidApp;

use crate::meta::AppMeta;
use crate::shell::RigModule;

/// Everything before the first frame. Returns the app's metadata (read after the folders are set,
/// so anything in it that looks at storage sees the right place).
pub(crate) fn start<R: RigModule>(app: &AndroidApp) -> AppMeta {
    let java = jvm::get().map(|_| ());
    let dirs = dirs::set_up(app);
    let meta = R::meta();
    crash::init_logging(&meta.product_name);
    log::info!("{} v{} starting", meta.product_name, meta.version);
    let data_dir = meta.data_dir();
    crash::install_panic_hook(meta.product_name.clone(), meta.version.clone(), data_dir.clone());
    log::info!(
        "data {} (under {}, {}), cache {}",
        data_dir.display(),
        dirs.data_root.display(),
        if dirs.internal_fallback { "internal: no external storage" } else { "external app folder" },
        dirs.cache.display()
    );
    if let Err(e) = &java {
        log::error!("{e}: file dialogs, Back, the files provider and HTTP are off");
    }

    let activity = app.activity_as_ptr();
    // SAFETY: android-activity keeps the activity's JNI reference valid while the app runs.
    match unsafe { jvm::set_activity(activity) } {
        Ok(true) => {}
        Ok(false) => log::warn!("the activity isn't {ACTIVITY_CLASS}: file dialogs and Back won't work (see openrig_core::android)"),
        Err(e) => log::warn!("activity: {e}"),
    }
    // SAFETY: as above.
    if let Err(e) = unsafe { openrig_midi::android::set_activity(activity) } {
        log::warn!("Android MIDI: no activity for permission prompts: {e}");
    }
    // SAFETY: as above.
    if let Err(e) = unsafe { openrig_audio::android::set_activity(activity) } {
        log::warn!("Android audio: no activity for permission prompts: {e}");
    }
    openrig_audio::android::set_permission_handlers(
        intents::request_record_permission,
        intents::open_app_settings,
    );
    app.set_window_flags(
        winit::platform::android::activity::WindowManagerFlags::KEEP_SCREEN_ON,
        winit::platform::android::activity::WindowManagerFlags::empty(),
    );
    insets::set_app(app);
    #[cfg(feature = "files")]
    files::set_cache(&dirs.cache);

    // Off the start-up path: the first frame doesn't wait for these.
    let title = meta.product_name.clone();
    let _ = std::thread::Builder::new().name("openrig-android-start".into()).spawn(move || {
        if java.is_ok() {
            documents::configure(&data_dir, &title);
        }
        #[cfg(feature = "files")]
        {
            files::purge_old();
            files::opened_ready();
        }
    });
    meta
}
