//! # `openrig-core`
//!
//! Hardware-agnostic desktop platform for **OpenRig** applications (**OpenRig for ToneX One**,
//! **OpenRig for POD HD Pro**, and future guitar processor editors).
//!
//! Contains **zero** hardware- or pedal-specific code. Every OpenRig desktop app simply provides:
//! 1. An [`AppMeta`] describing the product name, GitHub repo, credits, and storage paths.
//! 2. A [`RigModule`] implementing the pedal-specific DSP/MIDI/USB UI & protocol.
//! 3. An `openrig_audio::RigAudioProfile` for instant ASIO-class WASAPI Exclusive / Low-Latency
//!    Shared monitoring and USB re-amp routing.

pub mod auto_backup;
pub mod controller_display;
#[cfg(feature = "fx")]
pub mod fx_card;
pub mod icons;
pub mod key_map;
pub mod mapping;
pub mod meta;
pub mod meters;
pub mod press;
pub mod rig;
pub mod shell;
pub mod single_instance;
pub mod store;
pub mod support;
pub mod theme;
pub mod ui_prefs;
pub mod updater;
pub mod views;
pub mod widgets;
pub mod window_state;

pub use eframe;
pub use openrig_audio;
#[cfg(feature = "fx")]
pub use openrig_fx;

pub use key_map::{KeyBinding, KeyMap, KeyMapData, KeyMapping, KeyPollOutcome};
pub use press::{Press, PressTimer, Timed};
pub use meta::{AppMeta, CreditEntry, LicenseNotice, WelcomeCreditLink};
pub use shell::{run_app, CoreShell, RigModule};
pub use single_instance::SingleInstanceGuard;
pub use support::{Shoutout, Support, Wall, WallSnapshot};
pub use ui_prefs::UiPrefs;
pub use updater::{ReleaseInfo, UpdateStatus, Updater, UpdaterConfig};
pub use window_state::WindowState;
