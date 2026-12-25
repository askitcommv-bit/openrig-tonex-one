//! # `openrig-core`
//!
//! Hardware-agnostic platform for **OpenRig** applications (**OpenRig for ToneX One**,
//! **OpenRig for POD HD Pro**, and future guitar processor editors).
//!
//! Contains **zero** hardware- or pedal-specific code. Every OpenRig desktop app simply provides:
//! 1. An [`AppMeta`] describing the product name, GitHub repo, credits, and storage paths.
//! 2. A [`RigModule`] implementing the pedal-specific DSP/MIDI/USB UI & protocol.
//! 3. An `openrig_audio::RigAudioProfile` for instant ASIO-class WASAPI Exclusive / Low-Latency
//!    Shared monitoring and USB re-amp routing.
//!
//! The same app runs on Windows, macOS and Linux ([`run_app`]) and on Android
//! ([`run_app_android`], see [`android`] for what the APK needs).

pub mod adaptive;
#[cfg(target_os = "android")]
pub mod android;
pub mod auto_backup;
pub mod baseline;
pub mod bluetooth_panel;
pub mod controller_display;
pub mod controllers;
/// One window per device across processes (named mutex / flock).
pub mod device_claim;
#[cfg(feature = "files")]
pub mod files;
pub mod fonts;
#[cfg(feature = "fx")]
pub mod fx_card;
pub mod icons;
pub mod key_map;
pub mod layout;
pub mod mapping;
pub mod menu_guard;
pub mod meta;
pub mod meters;
pub mod midi_ports;
pub mod platform;
pub mod press;
pub mod rig;
#[cfg(feature = "device")]
pub mod rig_app;
mod safe_area;
pub mod shell;
mod shot;
pub mod single_instance;
pub mod status_widgets;
pub mod store;
pub mod support;
pub mod text_field;
pub mod theme;
pub mod ui_prefs;
pub mod updater;
pub mod views;
pub mod wake;
pub mod widgets;
pub mod window_state;

pub use eframe;
pub use openrig_audio;
#[cfg(feature = "device")]
pub use openrig_device;
#[cfg(feature = "fx")]
pub use openrig_fx;

pub use key_map::{KeyBinding, KeyMap, KeyMapData, KeyMapping, KeyPollOutcome};
pub use meta::{AppMeta, CreditEntry, LicenseNotice, WelcomeCreditLink};
pub use press::{Press, PressTimer, Timed};
#[cfg(target_os = "android")]
pub use shell::run_app_android;
pub use shell::{run_app, CoreShell, RigModule};
pub use single_instance::SingleInstanceGuard;
pub use support::{Shoutout, Support, Wall, WallSnapshot};
pub use ui_prefs::UiPrefs;
pub use updater::{ReleaseInfo, UpdateStatus, Updater, UpdaterConfig};
pub use window_state::WindowState;
