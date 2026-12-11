//! OpenRig for ToneX One on Android: proof of concept.
//!
//! The real eframe / egui app stack on Android's NativeActivity, talking to the pedal over USB
//! through Android's MIDI API (`openrig_midi::OsBackend`) with the unchanged ToneX protocol
//! (`pod_midi::tonex`). It finds and connects to the pedal, shows its presets, switches them,
//! follows footswitch changes, runs the link checks in [`checks`] and the firmware updater probe
//! in [`fw_probe`].
//!
//! Built into an APK by `scripts/build-android.ps1` (see `packaging/android/README.md`). The
//! modules build on every OS so the workspace checks them everywhere; only [`android_main`] is
//! Android's.

pub mod checks;
pub mod controller;
pub mod fw_probe;
pub mod link;
pub mod record;
pub mod ui;

/// The APK's version name (`1.4.77-android-poc.3`, set by the build script), or the workspace
/// version.
pub fn version() -> &'static str {
    option_env!("OPENRIG_ANDROID_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[cfg(target_os = "android")]
static ANDROID_APP: std::sync::OnceLock<winit::platform::android::activity::AndroidApp> = std::sync::OnceLock::new();

/// The part of the window the system bars leave free, in physical pixels: `[left, top, right,
/// bottom]` (Android's content rectangle). `None` off Android or before the activity reports it.
pub fn content_rect_px() -> Option<[i32; 4]> {
    #[cfg(target_os = "android")]
    {
        let r = ANDROID_APP.get()?.content_rect();
        (r.right > r.left && r.bottom > r.top).then_some([r.left, r.top, r.right, r.bottom])
    }
    #[cfg(not(target_os = "android"))]
    None
}

/// NativeActivity's entry point (android-activity calls it on the app's main thread).
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("OpenRig"));
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
    log::info!("OpenRig for ToneX One v{} starting", version());
    // A player watches the presets for minutes without touching the screen; a sleeping screen also
    // lets Android freeze the app (MagicUI did, 135 s, in the first test).
    app.set_window_flags(
        winit::platform::android::activity::WindowManagerFlags::KEEP_SCREEN_ON,
        winit::platform::android::activity::WindowManagerFlags::empty(),
    );
    let _ = ANDROID_APP.set(app.clone());
    // SAFETY: android-activity keeps the activity's JNI reference valid while the app runs.
    if let Err(e) = unsafe { openrig_midi::android::set_activity(app.activity_as_ptr()) } {
        log::warn!("Android MIDI: no activity for permission prompts: {e}");
    }
    // SAFETY: as above.
    if let Err(e) = unsafe { openrig_usb::android::set_activity(app.activity_as_ptr()) } {
        log::warn!("Android USB: no activity for permission prompts: {e}");
    }
    if let Some(dir) = app.external_data_path() {
        record::init(dir);
    }
    let options = eframe::NativeOptions { android_app: Some(app), renderer: eframe::Renderer::Glow, ..Default::default() };
    if let Err(e) = eframe::run_native("OpenRig for ToneX One", options, Box::new(|cc| Ok(Box::new(ui::PocApp::new(cc))))) {
        log::error!("eframe: {e}");
    }
}
