#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod auto_backup;
mod controller_displays;
mod demo_scenes;
mod di_looper;
mod flash_backup;
mod flash_ops;
mod fx_favorites;
mod intent;
mod key_map;
mod midi_surface;
mod pedal_session;
mod sdp;
mod tone3000;
mod tonex;
mod tonex_artists;
mod tonex_audio;
mod tonex_bundle;
mod views;

pub use openrig_core::theme;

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

fn main() -> eframe::Result {
    if demo_scenes::active_scene().is_some() {
        // Screenshots show demo data only: nothing the user saved, and nothing of theirs written.
        openrig_core::store::use_empty_data_root("openrig-shot-data");
    } else {
        let _ = openrig_core::store::migrate_legacy_dir(
            &pod_store::legacy_data_dir(),
            &pod_store::data_dir(),
            LEGACY_TONEX_FILES,
            LEGACY_TONEX_DIRS,
            &["tonex_presets.json", "tonex_presets.json.bak"],
        );
    }
    openrig_core::run_app::<app::TonexOneRig>(demo_scenes::viewport_size_override())
}

#[cfg(test)]
mod data_dir_tests {
    use openrig_core::RigModule;

    #[test]
    fn meta_data_dir_matches_pod_store_under_openrig_tonex_one() {
        assert_eq!(crate::app::TonexOneRig::meta().data_dir(), pod_store::data_dir());
    }
}
