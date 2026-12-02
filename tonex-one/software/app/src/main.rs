#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod demo_scenes;
mod di_looper;
mod flash_backup;
mod flash_ops;
mod fx_favorites;
mod intent;
mod key_map;
mod midi_surface;
mod sdp;
mod tone3000;
mod tonex;
mod tonex_artists;
mod tonex_audio;
mod tonex_bundle;
mod views;

pub use openrig_core::theme;

fn main() -> eframe::Result {
    openrig_core::run_app::<app::TonexOneRig>(demo_scenes::viewport_size_override())
}
