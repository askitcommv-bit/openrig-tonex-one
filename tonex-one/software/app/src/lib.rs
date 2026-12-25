//! OpenRig for ToneX One: the app as a library. The desktop binary (`main.rs`) calls
//! [`run_desktop`]; on Android, `scripts/build-android-app.ps1` links this crate as the APK's native
//! library (`libtonex_one_software.so`) and the activity enters at [`android_main`].

mod app;
mod auto_backup;
mod controller_displays;
mod demo_scenes;
mod di_looper;
mod drafts_store;
mod file_requests;
mod flash_backup;
mod flash_ops;
mod fx_favorites;
mod intent;
mod key_map;
mod mic_permission;
mod midi_surface;
mod pedal_session;
mod sdp;
mod starter_pack;
mod tone3000;
mod tonex;
mod tonex_artists;
mod tonex_audio;
mod tonex_bundle;
mod views;
mod window_pedal;

// Core's file requests (feature "files"), as `crate::files`.
use openrig_core::files;
use openrig_core::theme;

const LEGACY_TONEX_FILES: &[&str] = &[
    "tonex_presets.json",
    "tonex_presets.json.bak",
    "tonex_fx_favorites.json",
    "key_mappings.json",
    "tonex_window_state.json",
    "tonex_window_state.ui.json",
    "tone3000-key.txt",
    "tone3000-session.bin",
    "supporters.json",
    "support_state.json",
    "tuning-lock.txt",
    "windows-sound.json",
    "sound-device-off",
];

const LEGACY_TONEX_DIRS: &[&str] = &["backups", "midi", "tone3000", "imported", "di_loops"];

/// The desktop app (Windows, macOS, Linux): moves a pre-v1.4.50 data folder into place, then runs
/// the window.
pub fn run_desktop() -> eframe::Result {
    if demo_scenes::active_scene().is_some() {
        // Screenshots show demo data only: nothing the user saved, and nothing of theirs written.
        openrig_core::store::use_empty_data_root("openrig-shot-data");
    } else {
        // One window per pedal: this one's pedal, and its data folder, before anything reads it.
        if !window_pedal::claim_window(app::PRODUCT_NAME) {
            return Ok(());
        }
        let _ = openrig_core::store::migrate_legacy_dir(
            &pod_store::legacy_data_dir(),
            &pod_store::base_data_dir(),
            LEGACY_TONEX_FILES,
            LEGACY_TONEX_DIRS,
            &["tonex_presets.json", "tonex_presets.json.bak"],
        );
    }
    openrig_core::run_app::<app::TonexOneRig>(demo_scenes::viewport_size_override())
}

/// The APK's entry point (android-activity calls it on the app's main thread). Core does the
/// rest: logging, panic hook and crash log, the data folder, screen-on, MIDI's activity, insets
/// and Back; it also logs how the app ended.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: openrig_core::android::AndroidApp) {
    let _ = openrig_core::run_app_android::<app::TonexOneRig>(app);
}

#[cfg(test)]
mod test_data;

/// Waits for a file another thread writes: how long that takes is up to the disk.
#[cfg(test)]
pub(crate) fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "never happened: {what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(test)]
mod data_dir_tests {
    use openrig_core::RigModule;

    #[test]
    fn meta_data_dir_matches_pod_store_under_openrig_tonex_one() {
        assert_eq!(crate::app::TonexOneRig::meta().data_dir(), pod_store::data_dir());
    }
}
