//! Hardware-agnostic MIDI controller support for OpenRig apps: foot controllers, pad grids,
//! expression pedals.
//!
//! - [`MidiService`] opens every controller on a background thread, follows hot-plugging, and
//!   hands [`MidiEvent`]s to the UI through a channel it drains each frame. The UI thread never
//!   calls the OS MIDI API (see [`service`] for the threading design).
//! - [`Message`] parses Note On/Off, CC and Program Change, with the channel; [`mmc`] parses the
//!   MIDI Machine Control transport commands (Play, Stop…) some foot controllers send.
//! - [`DeviceId`] names a controller so its mappings are found again after a replug or a port
//!   renumbering (see [`device`]).
//! - [`MidiMap<T>`] binds controls to the app's own targets, with latching / momentary on/off,
//!   value scaling, lights, MIDI Learn and the OpenRig controller-file JSON layout (see [`map`]
//!   for the on/off rule). [`MidiMaps<T>`] keeps one per controller.
//! - [`OsBackend`] is the OS port layer under all of it (midir on Windows / macOS / Linux,
//!   Android's MIDI API on Android, see [`backend`]): an app's own device link can open its ports
//!   through it too. [`framer::MidiFramer`] turns a raw byte stream back into whole messages.
//! - [`bluetooth::Bluetooth`] scans for, connects, remembers and reconnects Bluetooth LE MIDI
//!   controllers on every OS; once connected they are ordinary ports of [`OsBackend`], so the
//!   service above opens them like USB controllers.
//!
//! A typical app:
//!
//! ```no_run
//! use openrig_midi::*;
//! # #[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)] enum Target { Bypass }
//! # impl MidiTarget for Target { fn kind(&self) -> TargetKind { TargetKind::OnOff } }
//! # fn load(_: &str) -> Option<String> { None }
//! init_os_midi(); // once, on the main thread
//! let waker: Waker = std::sync::Arc::new(|| { /* ctx.request_repaint() */ });
//! let config = MidiConfig { filter: PortFilter::default().exclude_containing("My Pedal"), ..Default::default() };
//! let mut midi = MidiService::start(config, waker);
//! let mut maps = MidiMaps::<Target>::default();
//!
//! // Each frame:
//! while let Some(ev) = midi.poll() {
//!     match ev {
//!         MidiEvent::Connected { device, .. } if !maps.contains(device.profile()) => {
//!             let map = load(device.profile()).and_then(|t| MidiMap::from_json(&t).ok()).unwrap_or_default();
//!             maps.insert(device.profile(), map);
//!         }
//!         MidiEvent::Message { device, message } => match maps.handle(device.profile(), message) {
//!             Some(MapOutcome::Action(Action::Toggle(Target::Bypass))) => { /* flip bypass */ }
//!             Some(MapOutcome::Learned { .. }) => { /* "Mapped …" notice */ }
//!             _ => {}
//!         },
//!         _ => {}
//!     }
//! }
//! for profile in maps.take_changed() { /* save maps.get(&profile) */ }
//! ```

#[cfg(target_os = "android")]
pub mod android;
pub mod backend;
pub mod bluetooth;
pub mod device;
pub mod framer;
pub mod map;
pub mod maps;
pub mod message;
pub mod mmc;
pub mod out;
pub mod service;

pub use backend::{Backend, InputConnection, InputSink, OsBackend, OutputPort};
pub use device::{known_light_hint, known_lit_value, DeviceId, PortFilter};
pub use map::{Action, Control, Light, MapOutcome, Mapping, MidiMap, MidiTarget, Mode, Range, TargetKind};
pub use maps::MidiMaps;
pub use message::{Message, PRESS_THRESHOLD};
pub use out::{MidiOut, OutState};
pub use service::{list_inputs, list_outputs, ConnectedDevice, MidiConfig, MidiEvent, MidiService, Waker, SHUTDOWN_TIMEOUT};

/// Call once from the main (UI) thread before the service starts.
///
/// macOS: CoreMIDI delivers device add/remove notices to the run loop of the thread where the
/// process's first MIDI client was created. A worker thread has no running run loop, so its port
/// list would never refresh after a hot-plug. Creating that first client here, on the main thread
/// whose run loop the window keeps running, keeps controllers appearing and disappearing live.
/// Creating a client doesn't block. Elsewhere this does nothing.
pub fn init_os_midi() {
    #[cfg(target_os = "macos")]
    thread_local! {
        static FIRST_CLIENT: Option<midir::MidiInput> = midir::MidiInput::new("openrig-device-watch").ok();
    }
    #[cfg(target_os = "macos")]
    FIRST_CLIENT.with(|_| {});
}
